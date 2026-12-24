//! Background threads that open documents, draw pages and read text.
//!
//! The app hands [`Pool`] everything it wants, most urgent first, each time that changes. Work
//! nobody has started and nobody wants any more is thereby dropped.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use pdf_core::{
    Attachment, Bitmap, Document, Field, Link, Note, OpenError, PageText, Region, Rotation,
    SearchText, Session, Structure,
};
use rune::Waker;

use crate::access;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub page: usize,
    /// Pixels per PDF point.
    pub scale: f32,
    pub rotation: Rotation,
    /// The part of the page to draw, or all of it.
    pub region: Option<Region>,
    pub colors: Option<PageColors>,
}

/// Two colours to draw pages in, instead of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageColors {
    pub text: [u8; 3],
    pub background: [u8; 3],
}

impl PageColors {
    /// Black becomes the text colour, white the background, and everything else falls between
    /// them by how light it is. As `addHCMFilter` of pdf.js's `src/display/dom_filter_factory.js`,
    /// but without rounding to six shades, which made small text ragged.
    fn apply(self, rgba: &mut [u8]) {
        let linear: [f32; 256] = std::array::from_fn(|i| {
            let v = i as f32 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        let shades: [[u8; 3]; 256] = std::array::from_fn(|i| {
            std::array::from_fn(|c| {
                let (from, to) = (f32::from(self.text[c]), f32::from(self.background[c]));
                (from + (to - from) * i as f32 / 255.0).round() as u8
            })
        });
        for pixel in rgba.as_chunks_mut::<4>().0 {
            let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(|v| linear[usize::from(v)]);
            let light = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            pixel[..3].copy_from_slice(&shades[(light * 255.0).round() as usize]);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Job {
    Page(Shot),
    Thumbnail(Shot),
    Text(usize),
}

/// What can be read from a page without drawing it.
#[derive(Default)]
pub struct Contents {
    pub text: PageText,
    pub search: SearchText,
    pub links: Vec<Link>,
    pub notes: Vec<Note>,
    pub fields: Vec<Field>,
    /// For tagged documents.
    pub structure: Option<Structure>,
}

pub enum Message {
    Opened {
        ticket: u64,
        name: String,
        bytes: Arc<Vec<u8>>,
        result: Result<Document, OpenError>,
    },
    /// The file couldn't be read at all.
    Unreadable { ticket: u64, error: String },
    /// The attachments, now that a password was given for them.
    Unlocked {
        ticket: u64,
        /// The one the user asked for.
        index: usize,
        result: Result<Vec<Attachment>, OpenError>,
    },
    /// `None` when the page can't be drawn.
    Drawn {
        ticket: u64,
        job: Job,
        bitmap: Option<Bitmap>,
    },
    Read {
        ticket: u64,
        page: usize,
        contents: Box<Contents>,
        access: Box<access::Page>,
    },
}

#[derive(Clone)]
pub struct Pool {
    shared: Arc<Shared>,
    send: Sender<Message>,
}

struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
    waker: Mutex<Option<Waker>>,
}

#[derive(Default)]
struct Queue {
    /// Goes up with each document, so late results for the last one can be told apart.
    ticket: u64,
    doc: Option<Document>,
    wanted: Vec<Job>,
    running: Vec<(u64, Job)>,
    closed: bool,
}

/// A panic while the lock is held leaves nothing half-done, so carry on.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Pool {
    pub fn new(send: Sender<Message>) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::default(),
            changed: Condvar::new(),
            waker: Mutex::new(None),
        });
        let pool = Self { shared, send };
        // Leave cores for the interface and the rest of the system.
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        for i in 0..(cores / 2).clamp(1, 4) {
            let pool = pool.clone();
            std::thread::Builder::new()
                .name(format!("pdf-{i}"))
                .spawn(move || pool.work())
                .expect("start a worker thread");
        }
        pool
    }

    pub fn set_waker(&self, waker: Waker) {
        *lock(&self.shared.waker) = Some(waker);
    }

    pub fn set_document(&self, ticket: u64, doc: Option<Document>) {
        let mut queue = lock(&self.shared.queue);
        queue.ticket = ticket;
        queue.doc = doc;
        queue.wanted.clear();
        self.shared.changed.notify_all();
    }

    /// Replaces the list of work to do, most urgent first.
    pub fn want(&self, jobs: Vec<Job>) {
        let mut queue = lock(&self.shared.queue);
        queue.wanted = jobs;
        if !queue.wanted.is_empty() {
            self.shared.changed.notify_all();
        }
    }

    pub fn close(&self) {
        lock(&self.shared.queue).closed = true;
        self.shared.changed.notify_all();
    }

    /// Reads and parses a file off the main thread.
    pub fn open(
        &self,
        ticket: u64,
        name: String,
        password: Option<String>,
        read: impl FnOnce() -> std::io::Result<Arc<Vec<u8>>> + Send + 'static,
    ) {
        let pool = self.clone();
        std::thread::spawn(move || {
            let bytes = match read() {
                Ok(bytes) => bytes,
                Err(e) => {
                    return pool.send(Message::Unreadable {
                        ticket,
                        error: e.to_string(),
                    });
                }
            };
            let result = catch_unwind(AssertUnwindSafe(|| {
                Document::open(bytes.to_vec(), password.as_deref())
            }))
            .unwrap_or(Err(OpenError::Invalid));
            pool.send(Message::Opened {
                ticket,
                name,
                bytes,
                result,
            });
        });
    }

    /// Reads the attachments of a document in which only they are encrypted.
    pub fn unlock(&self, ticket: u64, doc: Document, index: usize, password: String) {
        let pool = self.clone();
        std::thread::spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(|| {
                let doc = Document::open(doc.bytes().to_vec(), Some(&password))?;
                if doc.attachments_locked() {
                    return Err(OpenError::PasswordNeeded);
                }
                Ok(doc.attachments())
            }))
            .unwrap_or(Err(OpenError::Invalid));
            pool.send(Message::Unlocked {
                ticket,
                index,
                result,
            });
        });
    }

    fn send(&self, message: Message) {
        // Fails only when the window has closed.
        if self.send.send(message).is_ok()
            && let Some(waker) = &*lock(&self.shared.waker)
        {
            waker();
        }
    }

    fn work(&self) {
        loop {
            let (ticket, doc) = {
                let mut queue = lock(&self.shared.queue);
                loop {
                    if queue.closed {
                        return;
                    }
                    if let Some(doc) = &queue.doc {
                        break (queue.ticket, doc.clone());
                    }
                    queue = self
                        .shared
                        .changed
                        .wait(queue)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            // A malformed file can panic the renderer. Its caches may then be in any state, so
            // start again with a new session.
            while catch_unwind(AssertUnwindSafe(|| self.serve(ticket, &doc))).is_err() {
                if let Some((ticket, job)) = CURRENT.take() {
                    lock(&self.shared.queue)
                        .running
                        .retain(|r| *r != (ticket, job));
                    self.fail(ticket, job, &doc);
                }
            }
        }
    }

    /// Does jobs until the document changes.
    fn serve(&self, ticket: u64, doc: &Document) {
        let session = Session::new(doc);
        loop {
            let job = {
                let mut queue = lock(&self.shared.queue);
                loop {
                    if queue.closed || queue.ticket != ticket {
                        return;
                    }
                    let running = &queue.running;
                    let next = queue
                        .wanted
                        .iter()
                        .position(|j| !running.contains(&(ticket, *j)));
                    if let Some(next) = next {
                        let job = queue.wanted.remove(next);
                        queue.running.push((ticket, job));
                        break job;
                    }
                    queue = self
                        .shared
                        .changed
                        .wait(queue)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            CURRENT.set(Some((ticket, job)));
            let message = match job {
                Job::Page(shot) | Job::Thumbnail(shot) => {
                    let mut bitmap =
                        session.render(shot.page, shot.scale, shot.rotation, shot.region);
                    if let (Some(bitmap), Some(colors)) = (&mut bitmap, shot.colors) {
                        colors.apply(&mut bitmap.rgba);
                    }
                    Message::Drawn {
                        ticket,
                        job,
                        bitmap,
                    }
                }
                Job::Text(page) => {
                    let text = session.text(page).unwrap_or_default();
                    read(ticket, page, contents(doc, page, text))
                }
            };
            CURRENT.set(None);
            self.send(message);
            lock(&self.shared.queue)
                .running
                .retain(|r| *r != (ticket, job));
        }
    }

    /// Reports a job that panicked, so that nothing waits for it.
    fn fail(&self, ticket: u64, job: Job, doc: &Document) {
        self.send(match job {
            Job::Page(_) | Job::Thumbnail(_) => Message::Drawn {
                ticket,
                job,
                bitmap: None,
            },
            // The rest may be fine without the text.
            Job::Text(page) => {
                let rest = || contents(doc, page, PageText::default());
                let rest = catch_unwind(AssertUnwindSafe(rest)).unwrap_or_default();
                read(ticket, page, rest)
            }
        });
    }
}

thread_local! {
    /// The job this thread is doing, to report if it panics.
    static CURRENT: std::cell::Cell<Option<(u64, Job)>> = const { std::cell::Cell::new(None) };
}

fn read(ticket: u64, page: usize, contents: Contents) -> Message {
    Message::Read {
        ticket,
        page,
        access: Box::new(access::read(&contents)),
        contents: Box::new(contents),
    }
}

fn contents(doc: &Document, page: usize, text: PageText) -> Contents {
    let mut links = doc.links(page);
    links.extend(doc.inferred_links(&text, &links));
    Contents {
        search: SearchText::new(text.text()),
        notes: doc.notes(page),
        fields: doc.fields(page),
        structure: doc.structure(page, &text),
        links,
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_colors_follow_lightness() {
        let colors = PageColors {
            text: [255, 255, 0],
            background: [0, 0, 32],
        };
        let mut rgba = [
            0, 0, 0, 255, 255, 255, 255, 255, 255, 0, 0, 255, 188, 188, 188, 255,
        ];
        colors.apply(&mut rgba);
        let red = [201, 201, 7, 255];
        let middle = [127, 127, 16, 255];
        assert_eq!(rgba[..4], [255, 255, 0, 255]);
        assert_eq!(rgba[4..8], [0, 0, 32, 255]);
        assert_eq!(rgba[8..12], red);
        assert_eq!(rgba[12..], middle);
    }
}

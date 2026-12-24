//! Background threads that open documents, draw pages and read text.
//!
//! The app hands [`Pool`] everything it wants, most urgent first, each time that changes. Work
//! nobody has started and nobody wants any more is thereby dropped.

use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use pdf_core::{
    Attachment, Bitmap, Document, Field, Info, InitialView, Layer, Link, Note, OpenError,
    OutlineItem, PageAttachment, PageText, Region, Rotation, SearchText, Session, Structure,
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
    /// Everything there is to read on a page.
    Contents(usize),
    /// Only its text, to search or copy.
    Text(usize),
}

/// The number and generation of a layer.
pub type LayerId = (u32, i32);

/// A document and what it says about itself, all of which can take a while to work out.
pub struct Loaded {
    pub doc: Document,
    /// The document to draw, which may be a copy with other layers.
    pub shown: Document,
    pub info: Info,
    pub view: InitialView,
    pub labels: Option<Vec<String>>,
    pub lang: Option<String>,
    pub outline: Vec<OutlineItem>,
    pub attachments: Vec<Attachment>,
    pub layers: Vec<Layer>,
    pub visible_layers: HashSet<LayerId>,
    pub radio_groups: Vec<Vec<LayerId>>,
    pub fingerprint: String,
}

impl Loaded {
    fn read(doc: Document) -> Self {
        let visible_layers = doc.visible_layers();
        Self {
            shown: with_layers(&doc, &visible_layers).unwrap_or_else(|| doc.clone()),
            info: doc.info(),
            view: doc.initial_view(),
            labels: doc.labels(),
            lang: doc.language(),
            outline: doc.outline(),
            attachments: doc.attachments(),
            layers: doc.layers(),
            radio_groups: doc.radio_groups(),
            fingerprint: doc.fingerprint(),
            visible_layers,
            doc,
        }
    }
}

fn with_layers(doc: &Document, visible: &HashSet<LayerId>) -> Option<Document> {
    if doc.draws_layers(visible) {
        Some(doc.clone())
    } else {
        doc.with_layers(visible)
    }
}

/// What can be read from a page without drawing it.
#[derive(Default)]
pub struct Contents {
    pub text: PageText,
    pub search: SearchText,
    pub links: Vec<Link>,
    pub notes: Vec<Note>,
    pub fields: Vec<Field>,
    pub files: Vec<PageAttachment>,
    /// For tagged documents.
    pub structure: Option<Structure>,
}

pub enum Message {
    Opened {
        ticket: u64,
        name: String,
        bytes: Arc<Vec<u8>>,
        result: Result<Box<Loaded>, OpenError>,
    },
    /// The file couldn't be read at all.
    Unreadable { ticket: u64, error: String },
    /// The attachments, now that a password was given for them.
    Unlocked {
        ticket: u64,
        /// The document, open to its last corner, and all attachments known of so far.
        result: Result<(Document, Vec<Attachment>), OpenError>,
    },
    /// The document to draw now that other layers show, if it can be done.
    Layered {
        ticket: u64,
        visible: HashSet<LayerId>,
        shown: Option<Document>,
    },
    /// `None` when the page can't be drawn.
    Drawn {
        ticket: u64,
        job: Job,
        bitmap: Option<Bitmap>,
        took: Duration,
    },
    Read {
        ticket: u64,
        page: usize,
        contents: Box<Contents>,
        access: Box<access::Page>,
    },
    /// The text of a page whose other contents nobody needs.
    Text {
        ticket: u64,
        page: usize,
        text: String,
        search: SearchText,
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
    docs: Option<Docs>,
    wanted: Vec<Job>,
    /// Jobs being done, or whose results the app has yet to take in.
    running: Vec<(u64, Job)>,
    closed: bool,
}

/// A document as opened, and what to draw.
#[derive(Clone)]
struct Docs {
    /// With links, structure and the like, which a copy with other layers may lack.
    doc: Document,
    shown: Document,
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

    /// Sets the document to work on, and what to draw for it, which may be a copy of it.
    pub fn set_document(&self, ticket: u64, doc: Document, shown: Document) {
        let mut queue = lock(&self.shared.queue);
        queue.ticket = ticket;
        queue.docs = Some(Docs { doc, shown });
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

    /// The app has the result of a job, so if it asks for the same again it means it.
    pub fn received(&self, ticket: u64, job: Job) {
        let mut queue = lock(&self.shared.queue);
        queue.running.retain(|r| *r != (ticket, job));
        if queue.ticket == ticket {
            queue.wanted.retain(|j| *j != job);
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
                let doc = Document::open(bytes.clone(), password.as_deref())?;
                Ok(Box::new(Loaded::read(doc)))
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
    /// `pages` are those that files are known to be attached to.
    pub fn unlock(&self, ticket: u64, doc: Document, pages: Vec<usize>, password: String) {
        let pool = self.clone();
        std::thread::spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(|| {
                let doc = Document::open(doc.data(), Some(&password))?;
                if doc.attachments_locked() {
                    return Err(OpenError::PasswordNeeded);
                }
                let mut files = doc.attachments();
                for page in pages {
                    add_files(&mut files, &doc.page_attachments(page));
                }
                Ok((doc, files))
            }))
            .unwrap_or(Err(OpenError::Invalid));
            pool.send(Message::Unlocked { ticket, result });
        });
    }

    /// Prepares a document to be drawn with other layers visible.
    pub fn show_layers(&self, ticket: u64, doc: Document, visible: HashSet<LayerId>) {
        let pool = self.clone();
        std::thread::spawn(move || {
            let shown = catch_unwind(AssertUnwindSafe(|| with_layers(&doc, &visible)));
            pool.send(Message::Layered {
                ticket,
                visible,
                shown: shown.unwrap_or_default(),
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
            let (ticket, docs) = {
                let mut queue = lock(&self.shared.queue);
                loop {
                    if queue.closed {
                        return;
                    }
                    if let Some(docs) = &queue.docs {
                        break (queue.ticket, docs.clone());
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
            while catch_unwind(AssertUnwindSafe(|| self.serve(ticket, &docs))).is_err() {
                if let Some((ticket, job)) = CURRENT.take() {
                    self.fail(ticket, job, &docs.doc);
                }
            }
        }
    }

    /// Does jobs until the document changes.
    fn serve(&self, ticket: u64, docs: &Docs) {
        let session = Session::new(&docs.shown);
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
            let started = Instant::now();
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
                        took: started.elapsed(),
                    }
                }
                Job::Contents(page) => {
                    let text = session.text(page).unwrap_or_default();
                    read(ticket, page, contents(&docs.doc, page, text))
                }
                Job::Text(page) => {
                    let text = session.text(page).unwrap_or_default();
                    Message::Text {
                        ticket,
                        page,
                        search: SearchText::new(text.text()),
                        text: text.text().to_owned(),
                    }
                }
            };
            CURRENT.set(None);
            self.send(message);
        }
    }

    /// Reports a job that panicked, so that nothing waits for it.
    fn fail(&self, ticket: u64, job: Job, doc: &Document) {
        self.send(match job {
            Job::Page(_) | Job::Thumbnail(_) => Message::Drawn {
                ticket,
                job,
                bitmap: None,
                took: Duration::ZERO,
            },
            // The rest may be fine without the text.
            Job::Contents(page) => {
                let rest = || contents(doc, page, PageText::default());
                let rest = catch_unwind(AssertUnwindSafe(rest)).unwrap_or_default();
                read(ticket, page, rest)
            }
            Job::Text(page) => Message::Text {
                ticket,
                page,
                text: String::new(),
                search: SearchText::default(),
            },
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
        files: doc.page_attachments(page),
        structure: doc.structure(page, &text),
        links,
        text,
    }
}

/// Adds files attached to a page to the list of attachments, which may have them already.
pub fn add_files(list: &mut Vec<Attachment>, files: &[PageAttachment]) {
    for PageAttachment { file, .. } in files {
        if !list
            .iter()
            .any(|a| a.key == file.key || a.name == file.name)
        {
            list.push(file.clone());
        }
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

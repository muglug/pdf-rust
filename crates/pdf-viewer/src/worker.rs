//! Background threads that open documents, draw pages and read text.
//!
//! The app hands [`Pool`] everything it wants, most urgent first, each time that changes. Work
//! nobody has started and nobody wants any more is thereby dropped.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use pdf_core::{
    Bitmap, Document, Link, Note, OpenError, PageText, Region, Rotation, SearchText, Session,
};
use rune::Waker;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub page: usize,
    /// Pixels per PDF point.
    pub scale: f32,
    pub rotation: Rotation,
    /// The part of the page to draw, or all of it.
    pub region: Option<Region>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Job {
    Page(Shot),
    Thumbnail(Shot),
    Text(usize),
}

/// What can be read from a page without drawing it.
pub struct Contents {
    pub text: PageText,
    pub search: SearchText,
    pub links: Vec<Link>,
    pub notes: Vec<Note>,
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
                Job::Page(shot) | Job::Thumbnail(shot) => Message::Drawn {
                    ticket,
                    job,
                    bitmap: session.render(shot.page, shot.scale, shot.rotation, shot.region),
                },
                Job::Text(page) => {
                    let text = session.text(page).unwrap_or_default();
                    Message::Read {
                        ticket,
                        page,
                        contents: Box::new(contents(doc, page, text)),
                    }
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
            Job::Text(page) => Message::Read {
                ticket,
                page,
                contents: Box::new(contents(doc, page, PageText::default())),
            },
        });
    }
}

thread_local! {
    /// The job this thread is doing, to report if it panics.
    static CURRENT: std::cell::Cell<Option<(u64, Job)>> = const { std::cell::Cell::new(None) };
}

fn contents(doc: &Document, page: usize, text: PageText) -> Contents {
    let mut links = doc.links(page);
    links.extend(doc.inferred_links(&text, &links));
    Contents {
        search: SearchText::new(text.text()),
        notes: doc.notes(page),
        links,
        text,
    }
}

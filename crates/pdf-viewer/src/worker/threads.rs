//! Background work on threads.

use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use pdf_core::{Document, OpenError, PageText, SearchText, Session};
use rune::Waker;

use super::{Contents, Job, LayerId, Loaded, Message, read, unlock};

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
                .spawn(move || pool.run())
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
            let unlock = || unlock(doc.data(), &password, &pages);
            let result = catch_unwind(AssertUnwindSafe(unlock));
            let result = result.unwrap_or(Err(OpenError::Invalid));
            pool.send(Message::Unlocked { ticket, result });
        });
    }

    /// Prepares a document to be drawn with other layers visible.
    pub fn show_layers(&self, ticket: u64, doc: Document, visible: HashSet<LayerId>) {
        let pool = self.clone();
        std::thread::spawn(move || {
            let shown = catch_unwind(AssertUnwindSafe(|| doc.showing(&visible)));
            pool.send(Message::Layered {
                ticket,
                visible,
                shown: shown.unwrap_or_default(),
            });
        });
    }

    /// Everything is done by the threads. Returns whether there's something left to do here.
    pub fn work(&self) -> bool {
        false
    }

    fn send(&self, message: Message) {
        // Fails only when the window has closed.
        if self.send.send(message).is_ok()
            && let Some(waker) = &*lock(&self.shared.waker)
        {
            waker();
        }
    }

    fn run(&self) {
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
                    let bitmap = session.draw(&shot);
                    Message::Drawn {
                        ticket,
                        job,
                        bitmap,
                        took: started.elapsed(),
                    }
                }
                Job::Contents(page) => {
                    let text = session.text(page).unwrap_or_default();
                    read(ticket, page, Contents::read(&docs.doc, page, text))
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
                let rest = || Contents::read(doc, page, PageText::default());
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

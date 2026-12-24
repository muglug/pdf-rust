//! Background work in a browser, which has no threads: a page is drawn in a Web Worker, by a copy
//! of `pdf-draw` with a document of its own.
//!
//! The app needs the document here as well. It takes little to open and read, so that is done
//! here too, a bit at a time between frames. As a panic would end the whole app, a worker tries
//! out first whatever a malformed file could make fail.

use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::Duration;

use pdf_core::{Document, OpenError, SearchText, Session};
use pdf_draw::{Reply, Request};
use rune::time::Instant;
use rune::web::{WasmWorker, WasmWorkerConfig, WasmWorkerError};
use rune::{FileHandle, Waker};

use super::{Contents, Job, LayerId, Loaded, Message, read, unlock};

/// How many workers draw a document. Each has a copy of it.
const WORKERS: usize = 2;
/// How long to keep the page waiting at a time.
const SLICE: Duration = Duration::from_millis(8);
/// The build names the module after its contents, so that no browser keeps an old one.
const MODULE: &str = match option_env!("PDF_DRAW_MODULE") {
    Some(name) => name,
    None => "pdf-draw.wasm",
};

#[derive(Clone)]
pub struct Pool(Rc<RefCell<Inner>>);

struct Inner {
    send: Sender<Message>,
    waker: Option<Waker>,
    /// Goes up with each document, so late results for the last one can be told apart.
    ticket: u64,
    docs: Option<Docs>,
    /// Those working on the document.
    crew: Option<Crew>,
    /// Those with a document that is about to be shown, if it can be opened.
    hired: Vec<Crew>,
    crews: u64,
    wanted: Vec<Job>,
    /// Jobs being done, or whose results the app has yet to take in.
    running: Vec<(u64, Job)>,
    answers: VecDeque<Answer>,
    /// What is left to do here.
    tasks: VecDeque<Task>,
}

/// A document as opened, and what to draw.
struct Docs {
    /// With links, structure and the like, which a copy with other layers may lack.
    doc: Document,
    shown: Document,
}

/// Workers that have the same document.
struct Crew {
    id: u64,
    file: Arc<Vec<u8>>,
    password: String,
    /// Draw exactly this file, and not with the layers to show at first.
    as_is: bool,
    /// The document that they draw, once known here.
    draws: Option<Arc<Vec<u8>>>,
    /// What to do here once one of them could open the document.
    then: Option<Task>,
    workers: Vec<Slot>,
}

struct Slot {
    worker: WasmWorker,
    /// Which of the workers there have been in this place it is.
    number: u64,
    state: State,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    /// Hasn't been given the document.
    New,
    Opening,
    Idle,
    Busy(u64, Job, Instant),
    /// Won't work.
    Dead,
}

struct Answer {
    crew: u64,
    slot: usize,
    number: u64,
    result: Result<Vec<u8>, WasmWorkerError>,
}

enum Task {
    Open {
        ticket: u64,
        name: String,
    },
    Unlock {
        ticket: u64,
        pages: Vec<usize>,
    },
    Contents {
        ticket: u64,
        page: usize,
    },
    Layers {
        ticket: u64,
        doc: Document,
        visible: HashSet<LayerId>,
    },
    /// Once a crew has been able to do it.
    With(Box<Task>, Arc<Vec<u8>>, String, u64),
}

fn worker() -> Result<WasmWorker, WasmWorkerError> {
    const MOST: usize = 1 << 30;
    let config = WasmWorkerConfig::default()
        .with_max_wasm_bytes(64 << 20)
        .with_max_input_bytes(MOST)
        .with_max_output_bytes(MOST)
        .with_init_deadline_ms(60_000)
        // Longer than any page should take. One that does is given up on.
        .with_request_deadline_ms(120_000);
    WasmWorker::from_url(MODULE, config)
}

impl Slot {
    fn new(number: u64) -> Option<Self> {
        Some(Self {
            worker: worker().ok()?,
            number,
            state: State::New,
        })
    }

    /// Starts again after a worker crashed.
    fn replace(&mut self) {
        match Self::new(self.number + 1) {
            Some(new) => *self = new,
            None => self.state = State::Dead,
        }
    }
}

impl Pool {
    pub fn new(send: Sender<Message>) -> Self {
        Self(Rc::new(RefCell::new(Inner {
            send,
            waker: None,
            ticket: 0,
            docs: None,
            crew: None,
            hired: Vec::new(),
            crews: 0,
            wanted: Vec::new(),
            running: Vec::new(),
            answers: VecDeque::new(),
            tasks: VecDeque::new(),
        })))
    }

    pub fn set_waker(&self, waker: Waker) {
        self.0.borrow_mut().waker = Some(waker);
    }

    /// Sets the document to work on, and what to draw for it, which may be a copy of it.
    pub fn set_document(&self, ticket: u64, doc: Document, shown: Document) {
        let mut inner = self.0.borrow_mut();
        let file = shown.data();
        let has_it = |c: &Crew| c.draws.as_ref().is_some_and(|d| Arc::ptr_eq(d, &file));
        let crew = match inner.hired.iter().position(has_it) {
            Some(i) => inner.hired.swap_remove(i),
            None => inner.hire(file.clone(), shown.password().to_owned(), true),
        };
        inner.crew = Some(crew);
        inner.ticket = ticket;
        inner.docs = Some(Docs { doc, shown });
        inner.wanted.clear();
        inner.tasks.retain(|t| !matches!(t, Task::Contents { .. }));
    }

    /// Replaces the list of work to do, most urgent first.
    pub fn want(&self, jobs: Vec<Job>) {
        let mut inner = self.0.borrow_mut();
        inner.wanted = jobs;
        inner.hand_out(&self.0);
    }

    /// The app has the result of a job, so if it asks for the same again it means it.
    pub fn received(&self, ticket: u64, job: Job) {
        let mut inner = self.0.borrow_mut();
        inner.running.retain(|r| *r != (ticket, job));
        if inner.ticket == ticket {
            inner.wanted.retain(|j| *j != job);
        }
    }

    pub fn close(&self) {
        let mut inner = self.0.borrow_mut();
        inner.crew = None;
        inner.hired.clear();
        inner.docs = None;
        inner.tasks.clear();
    }

    pub fn open(
        &self,
        ticket: u64,
        name: String,
        password: Option<String>,
        read: impl FnOnce() -> std::io::Result<Arc<Vec<u8>>>,
    ) {
        match read() {
            Ok(file) => {
                let task = Task::Open { ticket, name };
                self.first(file, password.unwrap_or_default(), task);
            }
            Err(e) => self.send(Message::Unreadable {
                ticket,
                error: e.to_string(),
            }),
        }
    }

    /// Opens what is yet to arrive.
    pub fn open_later(
        &self,
        ticket: u64,
        name: String,
        file: impl Future<Output = Result<Vec<u8>, String>> + 'static,
    ) {
        let pool = self.clone();
        js_sys::futures::spawn_local(async move {
            match file.await {
                Ok(file) => {
                    let task = Task::Open { ticket, name };
                    pool.first(Arc::new(file), String::new(), task);
                }
                Err(error) => pool.send(Message::Unreadable { ticket, error }),
            }
        });
    }

    /// Writes a file that the user has chosen to save.
    pub fn save(&self, to: FileHandle, bytes: Arc<Vec<u8>>) {
        let pool = self.clone();
        js_sys::futures::spawn_local(async move {
            if let Err(e) = to.write(bytes.as_slice()).await {
                pool.send(Message::NotSaved {
                    name: to.name().to_owned(),
                    error: e.to_string(),
                });
            }
        });
    }

    /// Reads the attachments of a document in which only they are encrypted.
    /// `pages` are those that files are known to be attached to.
    pub fn unlock(&self, ticket: u64, doc: Document, pages: Vec<usize>, password: String) {
        self.first(doc.data(), password, Task::Unlock { ticket, pages });
    }

    /// Prepares a document to be drawn with other layers visible.
    pub fn show_layers(&self, ticket: u64, doc: Document, visible: HashSet<LayerId>) {
        let mut inner = self.0.borrow_mut();
        inner.tasks.push_back(Task::Layers {
            ticket,
            doc,
            visible,
        });
        inner.wake();
    }

    /// Has workers open a file, and then does the task with it here.
    fn first(&self, file: Arc<Vec<u8>>, password: String, task: Task) {
        let mut inner = self.0.borrow_mut();
        // Of several openings only the last matters.
        inner.hired.clear();
        let mut crew = inner.hire(file, password, false);
        crew.then = Some(task);
        // The other gets the document once this one has shown that it's fine.
        crew.give_document(0, &self.0);
        inner.hired.push(crew);
    }

    fn send(&self, message: Message) {
        self.0.borrow().send(message);
    }

    /// Does some of the work there is to do here. Returns whether there's more.
    pub fn work(&self) -> bool {
        let mut inner = self.0.borrow_mut();
        while let Some(answer) = inner.answers.pop_front() {
            inner.receive(answer);
        }
        let started = Instant::now();
        while started.elapsed() < SLICE {
            let Some(task) = inner.tasks.pop_front() else {
                break;
            };
            inner.perform(task);
        }
        inner.hand_out(&self.0);
        !inner.tasks.is_empty()
    }
}

impl Crew {
    fn ask(&mut self, slot: usize, request: &Request<'_>, state: State, pool: &Rc<RefCell<Inner>>) {
        let to = &mut self.workers[slot];
        to.state = state;
        let (crew, number, back) = (self.id, to.number, Rc::downgrade(pool));
        let answer = move |result| {
            let answer = Answer {
                crew,
                slot,
                number,
                result,
            };
            deliver(&back, answer);
        };
        if to.worker.request(request.write(), answer).is_err() {
            to.state = State::Dead;
        }
    }

    fn give_document(&mut self, slot: usize, pool: &Rc<RefCell<Inner>>) {
        let (file, password) = (self.file.clone(), self.password.clone());
        let request = Request::Open {
            file: &file,
            password: &password,
            as_is: self.as_is,
        };
        self.ask(slot, &request, State::Opening, pool);
    }
}

/// Notes an answer, which may arrive in the middle of something else.
fn deliver(pool: &Weak<RefCell<Inner>>, answer: Answer) {
    let Some(pool) = pool.upgrade() else { return };
    if let Ok(mut inner) = pool.try_borrow_mut() {
        inner.answers.push_back(answer);
        inner.wake();
        return;
    }
    js_sys::futures::spawn_local(async move {
        let mut inner = pool.borrow_mut();
        inner.answers.push_back(answer);
        inner.wake();
    });
}

impl Inner {
    fn wake(&self) {
        if let Some(waker) = &self.waker {
            waker();
        }
    }

    fn send(&self, message: Message) {
        // Fails only when the app has ended.
        if self.send.send(message).is_ok() {
            self.wake();
        }
    }

    fn hire(&mut self, file: Arc<Vec<u8>>, password: String, as_is: bool) -> Crew {
        self.crews += 1;
        Crew {
            id: self.crews,
            draws: as_is.then(|| file.clone()),
            file,
            password,
            as_is,
            then: None,
            workers: (0..WORKERS).filter_map(|_| Slot::new(0)).collect(),
        }
    }

    /// Gives every worker with nothing to do the next thing.
    fn hand_out(&mut self, pool: &Rc<RefCell<Self>>) {
        let ticket = self.ticket;
        let Some(crew) = &mut self.crew else { return };
        for i in 0..crew.workers.len() {
            let next = self
                .wanted
                .iter()
                .position(|j| !self.running.contains(&(ticket, *j)));
            let Some(next) = next else { return };
            match crew.workers[i].state {
                State::New => crew.give_document(i, pool),
                State::Idle => {
                    let job = self.wanted.remove(next);
                    self.running.push((ticket, job));
                    let request = match job {
                        Job::Page(shot) | Job::Thumbnail(shot) => Request::Draw(shot),
                        Job::Contents(page) => Request::Try(page),
                        Job::Text(page) => Request::Text(page),
                    };
                    let state = State::Busy(ticket, job, Instant::now());
                    crew.ask(i, &request, state, pool);
                }
                State::Opening | State::Busy(..) | State::Dead => {}
            }
        }
    }

    fn receive(&mut self, answer: Answer) {
        let crews = self.crew.iter_mut().chain(&mut self.hired);
        let mut crews = crews.filter(|c| c.id == answer.crew);
        let Some(crew) = crews.next() else { return };
        let slot = &mut crew.workers[answer.slot];
        if slot.number != answer.number {
            return;
        }
        let was = std::mem::replace(&mut slot.state, State::Idle);
        let reply = answer.result.map(Reply::read);
        if reply.is_err() {
            slot.replace();
        }
        if let State::Busy(ticket, job, since) = was {
            return self.done(ticket, job, since, reply.ok().flatten());
        }
        let opened = match reply {
            Ok(Some(Reply::Done)) => Ok(()),
            Ok(Some(Reply::NotOpened(e))) => Err(Ok(e)),
            // Nothing is wrong with the file.
            Err(e)
                if !matches!(
                    e,
                    WasmWorkerError::WorkerCrashed
                        | WasmWorkerError::GuestFailed
                        | WasmWorkerError::RequestTimedOut
                ) =>
            {
                Err(Err(e.to_string()))
            }
            _ => Err(Ok(OpenError::Invalid)),
        };
        if opened.is_err() {
            crew.workers[answer.slot].state = State::Dead;
        }
        let Some(task) = crew.then.take() else {
            // Another opened it, or nobody is left to draw.
            if crew.workers.iter().all(|w| w.state == State::Dead) {
                self.give_up();
            }
            return;
        };
        let (file, password, id) = (crew.file.clone(), crew.password.clone(), crew.id);
        let error = match opened {
            Ok(()) => {
                let task = Task::With(Box::new(task), file, password, id);
                return self.tasks.push_back(task);
            }
            Err(error) => error,
        };
        self.hired.retain(|c| c.id != id);
        match (task, error) {
            (Task::Open { ticket, .. }, Err(e)) => {
                let error = format!("the part that draws pages didn’t load ({e})");
                self.send(Message::Unreadable { ticket, error });
            }
            (Task::Open { ticket, name }, Ok(e)) => self.send(Message::Opened {
                ticket,
                name,
                bytes: file,
                result: Err(e),
            }),
            (Task::Unlock { ticket, .. }, e) => self.send(Message::Unlocked {
                ticket,
                result: Err(e.unwrap_or(OpenError::Invalid)),
            }),
            _ => {}
        }
    }

    /// A worker is done with a job. Without a reply it didn't survive it.
    fn done(&mut self, ticket: u64, job: Job, since: Instant, reply: Option<Reply>) {
        self.send(match (job, reply) {
            (Job::Page(_) | Job::Thumbnail(_), reply) => Message::Drawn {
                ticket,
                job,
                bitmap: match reply {
                    Some(Reply::Drawn(bitmap)) => bitmap,
                    _ => None,
                },
                took: since.elapsed(),
            },
            (Job::Contents(page), Some(Reply::Done)) => {
                return self.tasks.push_back(Task::Contents { ticket, page });
            }
            (Job::Contents(page), _) => read(ticket, page, Contents::default()),
            (Job::Text(page), reply) => {
                let text = match reply {
                    Some(Reply::Text(text)) => text,
                    _ => String::new(),
                };
                Message::Text {
                    ticket,
                    page,
                    search: SearchText::new(&text),
                    text,
                }
            }
        });
    }

    /// Reports everything that is wanted as failed.
    fn give_up(&mut self) {
        for job in std::mem::take(&mut self.wanted) {
            if !self.running.contains(&(self.ticket, job)) {
                self.running.push((self.ticket, job));
                self.done(self.ticket, job, Instant::now(), None);
            }
        }
    }

    fn perform(&mut self, task: Task) {
        let message = match task {
            Task::With(task, file, password, crew) => match *task {
                Task::Open { ticket, name } => {
                    let doc = Document::open(file.clone(), Some(&password));
                    let result = doc.map(|doc| Box::new(Loaded::read(doc)));
                    if let Ok(loaded) = &result {
                        self.draws(crew, &loaded.shown);
                    }
                    Message::Opened {
                        ticket,
                        name,
                        bytes: file,
                        result,
                    }
                }
                Task::Unlock { ticket, pages } => Message::Unlocked {
                    ticket,
                    result: unlock(file, &password, &pages),
                },
                _ => return,
            },
            Task::Contents { ticket, page } => {
                let docs = self.docs.as_ref().filter(|_| ticket == self.ticket);
                let Some(docs) = docs else { return };
                let text = Session::new(&docs.shown).text(page).unwrap_or_default();
                read(ticket, page, Contents::read(&docs.doc, page, text))
            }
            Task::Layers {
                ticket,
                doc,
                visible,
            } => Message::Layered {
                ticket,
                shown: doc.showing(&visible),
                visible,
            },
            Task::Open { .. } | Task::Unlock { .. } => return,
        };
        self.send(message);
    }

    fn draws(&mut self, crew: u64, shown: &Document) {
        for crew in self.hired.iter_mut().filter(|c| c.id == crew) {
            crew.draws = Some(shown.data());
        }
    }
}

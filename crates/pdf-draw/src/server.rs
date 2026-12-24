use pdf_core::{Contents, Document, Loaded, Session};

use crate::{Reply, Request};

/// The worker's side: one document, for as long as the worker lives.
#[derive(Default)]
pub struct Server(Option<Open>);

struct Open {
    doc: &'static Document,
    session: Session<'static>,
}

impl Server {
    /// Answers a request.
    pub fn answer(&mut self, request: &[u8]) -> Vec<u8> {
        let reply = match Request::read(request) {
            Some(Request::Open {
                file,
                password,
                as_is,
            }) => self.open(file, password, as_is),
            Some(request) => self.0.as_ref().map(|open| open.answer(&request)),
            None => None,
        };
        reply.unwrap_or(Reply::Refused).write()
    }

    fn open(&mut self, file: &[u8], password: &str, as_is: bool) -> Option<Reply> {
        if self.0.is_some() {
            return None;
        }
        let doc = match Document::open(file.to_vec(), Some(password)) {
            Ok(doc) => doc,
            Err(e) => return Some(Reply::NotOpened(e)),
        };
        // It's needed until the end.
        let doc: &Document = Box::leak(Box::new(doc));
        let shown = if as_is {
            doc
        } else {
            Box::leak(Box::new(Loaded::read(doc.clone()).shown))
        };
        self.0 = Some(Open {
            doc,
            session: Session::new(shown),
        });
        Some(Reply::Done)
    }
}

impl Open {
    fn answer(&self, request: &Request<'_>) -> Reply {
        let text = |page| self.session.text(page).unwrap_or_default();
        match request {
            Request::Open { .. } => Reply::Refused,
            Request::Draw(shot) => Reply::Drawn(self.session.draw(shot)),
            Request::Try(page) => {
                Contents::read(self.doc, *page, text(*page));
                Reply::Done
            }
            Request::Text(page) => Reply::Text(text(*page).text().to_owned()),
        }
    }
}

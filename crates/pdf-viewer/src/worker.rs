//! What is done in the background: opening documents, drawing pages and reading text.
//!
//! The app hands [`Pool`] everything it wants, most urgent first, each time that changes. Work
//! nobody has started and nobody wants any more is thereby dropped.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use pdf_core::{Attachment, Bitmap, Document, OpenError, PageAttachment, SearchText};
pub use pdf_core::{Contents, LayerId, Loaded, PageColors, Shot};

use crate::access;

#[cfg(not(target_arch = "wasm32"))]
mod threads;
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(not(target_arch = "wasm32"))]
pub use threads::Pool;
#[cfg(target_arch = "wasm32")]
pub use web::Pool;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Job {
    Page(Shot),
    Thumbnail(Shot),
    /// Everything there is to read on a page.
    Contents(usize),
    /// Only its text, to search or copy.
    Text(usize),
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
    /// The browser couldn't write a file.
    #[cfg(target_arch = "wasm32")]
    NotSaved { name: String, error: String },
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

/// Reads the attachments of a document in which only they are encrypted. `pages` are those that
/// files are known to be attached to.
fn unlock(
    file: Arc<Vec<u8>>,
    password: &str,
    pages: &[usize],
) -> Result<(Document, Vec<Attachment>), OpenError> {
    let doc = Document::open(file, Some(password))?;
    if doc.attachments_locked() {
        return Err(OpenError::PasswordNeeded);
    }
    let mut files = doc.attachments();
    for page in pages {
        add_files(&mut files, &doc.page_attachments(*page));
    }
    Ok((doc, files))
}

fn read(ticket: u64, page: usize, contents: Contents) -> Message {
    Message::Read {
        ticket,
        page,
        access: Box::new(access::read(&contents)),
        contents: Box::new(contents),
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

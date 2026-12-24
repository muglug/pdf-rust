//! Opening a document and reading what applies to all of it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_syntax::metadata::Metadata;
use hayro::hayro_syntax::object::{DateTime, Dict, FromObject, Name, Object, ObjectIdentifier};
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf, PdfVersion};
use hayro::kurbo::Point;

use crate::attachments::{self, Attachment};
use crate::dest::{self, Destination};
use crate::fields::{self, Field};
use crate::layers::{self, Layer};
use crate::links::{self, Link, Note};
use crate::outline::{self, OutlineItem};
use crate::structure::{self, Structure};
use crate::text::PageText;
use crate::{appearance, decrypted, encryption, labels, strings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenError {
    /// The document needs a password and none was given.
    PasswordNeeded,
    WrongPassword,
    /// The encryption is damaged or not supported.
    Encryption,
    Invalid,
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::PasswordNeeded => "the document needs a password",
            Self::WrongPassword => "wrong password",
            Self::Encryption => "the document's encryption is damaged or not supported",
            Self::Invalid => "invalid or corrupted PDF file",
        })
    }
}

impl std::error::Error for OpenError {}

/// A page's size in points, with its own `/Rotate` applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageInfo {
    pub width: f32,
    pub height: f32,
}

/// The document's own description of itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    pub created: Option<String>,
    pub modified: Option<String>,
    pub version: &'static str,
    /// Optimised for loading over a network ("Fast Web View").
    pub linearized: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageLayout {
    #[default]
    SinglePage,
    OneColumn,
    TwoColumnLeft,
    TwoColumnRight,
    TwoPageLeft,
    TwoPageRight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarMode {
    #[default]
    Closed,
    Outline,
    Thumbnails,
    Attachments,
    Layers,
}

/// How the document asks to be shown when opened.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InitialView {
    pub layout: Option<PageLayout>,
    pub sidebar: SidebarMode,
    pub destination: Option<Destination>,
}

/// An open document. Cheap to clone, and safe to share between threads.
#[derive(Clone)]
pub struct Document {
    pdf: Arc<Pdf>,
    page_ids: Arc<HashMap<ObjectIdentifier, usize>>,
    password: Arc<str>,
    /// The file as given, when `pdf` was read from a changed copy because only the attachments
    /// are encrypted.
    locked: Option<Arc<Vec<u8>>>,
    /// Made-up appearances to draw over each page, made when first needed.
    overlays: Arc<[OnceLock<Option<Box<Document>>>]>,
}

impl Document {
    pub fn open(bytes: Vec<u8>, password: Option<&str>) -> Result<Self, OpenError> {
        let given = password.unwrap_or_default();
        let bytes = Arc::new(bytes);
        let mut result = load(bytes.clone(), given);
        if let Err(OpenError::WrongPassword) = result {
            let prepared = encryption::prepare(given);
            if prepared != given {
                result = load(bytes.clone(), &prepared);
            }
        }
        let mut locked = None;
        if let Err(OpenError::PasswordNeeded) = result
            && let Some(pdf) = encryption::without_attachments(&bytes)
        {
            result = Ok(pdf);
            locked = Some(bytes);
        }
        let pdf = result?;
        if pdf.pages().is_empty() {
            return Err(OpenError::Invalid);
        }
        let page_ids = pdf
            .pages()
            .iter()
            .enumerate()
            .filter_map(|(i, page)| Some((page.raw().obj_id()?, i)))
            .collect();
        let overlays = pdf.pages().iter().map(|_| OnceLock::new()).collect();
        Ok(Self {
            overlays,
            pdf: Arc::new(pdf),
            page_ids: Arc::new(page_ids),
            password: given.into(),
            locked,
        })
    }

    /// Whether the document can be read but its attachments need a password. If so, open
    /// [`Self::bytes`] again with the password to read them.
    pub fn attachments_locked(&self) -> bool {
        self.locked.is_some()
    }

    /// Whether the file is encrypted, even if it opens without a password.
    pub fn is_encrypted(&self) -> bool {
        encryption::is_encrypted(self.bytes())
    }

    /// The file exactly as it was opened.
    pub fn bytes(&self) -> &[u8] {
        match &self.locked {
            Some(original) => original,
            None => self.pdf.data().as_ref(),
        }
    }

    /// The file as other programs can print it: without its encryption, if it has any.
    pub fn printable(&self) -> Vec<u8> {
        if self.is_encrypted() {
            decrypted::copy(self)
        } else {
            self.bytes().to_vec()
        }
    }

    pub fn page_count(&self) -> usize {
        self.pdf.pages().len()
    }

    pub fn page(&self, index: usize) -> Option<PageInfo> {
        let (width, height) = self.raw_page(index)?.render_dimensions();
        Some(PageInfo { width, height })
    }

    pub fn labels(&self) -> Option<Vec<String>> {
        labels::read(&self.catalog()?, self.page_count())
    }

    pub fn outline(&self) -> Vec<OutlineItem> {
        outline::read(self)
    }

    pub fn attachments(&self) -> Vec<Attachment> {
        attachments::read(self)
    }

    pub fn layers(&self) -> Vec<Layer> {
        layers::read(self)
    }

    /// The same document drawn with only the given layers visible. Use it for rendering only:
    /// it has no outline, labels or named destinations.
    pub fn with_layers(&self, visible: &HashSet<(u32, i32)>) -> Option<Self> {
        let bytes = layers::with_visibility(self, visible)?;
        let changed = Self::open(bytes, Some(&self.password)).ok()?;
        (changed.page_count() == self.page_count()).then_some(changed)
    }

    /// The links the document defines on a page.
    pub fn links(&self, page: usize) -> Vec<Link> {
        links::read_links(self, page)
    }

    /// Web and email addresses in a page's text that aren't links already.
    pub fn inferred_links(&self, text: &PageText, existing: &[Link]) -> Vec<Link> {
        links::infer_links(text, existing)
    }

    pub fn notes(&self, page: usize) -> Vec<Note> {
        links::read_notes(self, page)
    }

    /// The form fields on a page.
    pub fn fields(&self, page: usize) -> Vec<Field> {
        fields::read(self, page)
    }

    /// The structure of a page, if the document is tagged. `text` is that of the page.
    pub fn structure(&self, page: usize, text: &PageText) -> Option<Structure> {
        structure::read(self, page, text)
    }

    /// The language the document says it's in, as a tag such as `en-US`.
    pub fn language(&self) -> Option<String> {
        structure::language(self)
    }

    pub fn info(&self) -> Info {
        let Metadata {
            creation_date,
            modification_date,
            title,
            author,
            subject,
            keywords,
            creator,
            producer,
        } = self.pdf.metadata();
        let text = |bytes: Option<Box<[u8]>>| {
            bytes
                .map(|b| strings::decode(&b).trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let head = &self.bytes()[..self.bytes().len().min(1024)];
        Info {
            title: text(title),
            author: text(author),
            subject: text(subject),
            keywords: text(keywords),
            creator: text(creator),
            producer: text(producer),
            created: creation_date.map(format_date),
            modified: modification_date.map(format_date),
            version: version_name(self.pdf.version()),
            linearized: head.windows(11).any(|w| w == b"/Linearized"),
        }
    }

    pub fn initial_view(&self) -> InitialView {
        let Some(catalog) = self.catalog() else {
            return InitialView::default();
        };
        let name = |key: &str| catalog.get::<Name<'_>>(key);
        let layout = name("PageLayout").and_then(|n| {
            Some(match n.as_ref() {
                b"SinglePage" => PageLayout::SinglePage,
                b"OneColumn" => PageLayout::OneColumn,
                b"TwoColumnLeft" => PageLayout::TwoColumnLeft,
                b"TwoColumnRight" => PageLayout::TwoColumnRight,
                b"TwoPageLeft" => PageLayout::TwoPageLeft,
                b"TwoPageRight" => PageLayout::TwoPageRight,
                _ => return None,
            })
        });
        let sidebar = match name("PageMode").as_ref().map(AsRef::as_ref) {
            Some(b"UseOutlines") => SidebarMode::Outline,
            Some(b"UseThumbs") => SidebarMode::Thumbnails,
            Some(b"UseAttachments") => SidebarMode::Attachments,
            Some(b"UseOC") => SidebarMode::Layers,
            _ => SidebarMode::Closed,
        };
        let destination = match catalog.get::<Object<'_>>("OpenAction") {
            // Only a jump: opening a document must not follow a link or print.
            Some(Object::Dict(action)) => action
                .get::<Name<'_>>("S")
                .filter(|s| s.as_ref() == b"GoTo")
                .and_then(|_| dest::read_dest(self, &action.get::<Object<'_>>("D")?)),
            Some(other) => dest::read_dest(self, &other),
            None => None,
        };
        InitialView {
            layout,
            sidebar,
            destination,
        }
    }

    pub(crate) fn pdf(&self) -> &Pdf {
        &self.pdf
    }

    pub(crate) fn raw_page(&self, index: usize) -> Option<&Page<'_>> {
        self.pdf.pages().get(index)
    }

    /// A one-page document to draw over a page: see [`appearance`].
    pub(crate) fn overlay(&self, page: usize) -> Option<&Document> {
        self.overlays
            .get(page)?
            .get_or_init(|| {
                let bytes = appearance::overlay(self, page)?;
                Some(Box::new(Document::open(bytes, None).ok()?))
            })
            .as_deref()
    }

    pub(crate) fn page_dict(&self, index: usize) -> Option<&Dict<'_>> {
        self.raw_page(index).map(Page::raw)
    }

    pub(crate) fn page_index(&self, id: ObjectIdentifier) -> Option<usize> {
        self.page_ids.get(&id).copied()
    }

    pub(crate) fn object<'a, T: FromObject<'a>>(&'a self, id: ObjectIdentifier) -> Option<T> {
        self.pdf.xref().get(id)
    }

    pub(crate) fn catalog(&self) -> Option<Dict<'_>> {
        self.object(self.root_id())
    }

    pub(crate) fn root_id(&self) -> ObjectIdentifier {
        self.pdf.xref().root_id()
    }

    pub(crate) fn object_count(&self) -> usize {
        self.pdf.len()
    }

    /// Converts a point from PDF user space to view space. A missing coordinate stays missing,
    /// but on a sideways page the axes swap, so it is the *other* view coordinate that is lost.
    pub(crate) fn to_view(
        &self,
        page: usize,
        x: Option<f32>,
        y: Option<f32>,
    ) -> (Option<f32>, Option<f32>) {
        let Some(page) = self.raw_page(page) else {
            return (None, None);
        };
        let transform = page.initial_transform(true).to_kurbo();
        let at = transform
            * Point::new(
                f64::from(x.unwrap_or_default()),
                f64::from(y.unwrap_or_default()),
            );
        let sideways = transform.as_coeffs()[0].abs() < 0.5;
        let (has_x, has_y) = if sideways {
            (y.is_some(), x.is_some())
        } else {
            (x.is_some(), y.is_some())
        };
        (has_x.then_some(at.x as f32), has_y.then_some(at.y as f32))
    }
}

fn load(bytes: Arc<Vec<u8>>, password: &str) -> Result<Pdf, OpenError> {
    Pdf::new_with_password(bytes, password).map_err(|e| match e {
        LoadPdfError::Decryption(DecryptionError::PasswordProtected) if password.is_empty() => {
            OpenError::PasswordNeeded
        }
        LoadPdfError::Decryption(DecryptionError::PasswordProtected) => OpenError::WrongPassword,
        LoadPdfError::Decryption(_) => OpenError::Encryption,
        LoadPdfError::Invalid => OpenError::Invalid,
    })
}

fn version_name(version: PdfVersion) -> &'static str {
    match version {
        PdfVersion::Pdf10 => "1.0",
        PdfVersion::Pdf11 => "1.1",
        PdfVersion::Pdf12 => "1.2",
        PdfVersion::Pdf13 => "1.3",
        PdfVersion::Pdf14 => "1.4",
        PdfVersion::Pdf15 => "1.5",
        PdfVersion::Pdf16 => "1.6",
        PdfVersion::Pdf17 => "1.7",
        PdfVersion::Pdf20 => "2.0",
    }
}

fn format_date(d: DateTime) -> String {
    let zone = match (d.utc_offset_hour, d.utc_offset_minute) {
        (0, 0) => "UTC".to_owned(),
        (h, m) => {
            let sign = if h < 0 || m < 0 { '-' } else { '+' };
            format!("UTC{sign}{:02}:{:02}", h.unsigned_abs(), m.unsigned_abs())
        }
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {zone}",
        d.year, d.month, d.day, d.hour, d.minute, d.second
    )
}

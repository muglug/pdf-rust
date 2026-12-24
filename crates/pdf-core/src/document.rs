//! Opening a document and reading what applies to all of it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_syntax::object::{DateTime, Dict, FromObject, Name, Object, ObjectIdentifier};
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf, PdfVersion};
use hayro::kurbo::Point;

use crate::attachments::{self, Attachment, PageAttachment};
use crate::dest::{self, Destination};
use crate::fields::{self, Field};
use crate::layers::{self, Layer, Purpose};
use crate::links::{self, Link, Note};
use crate::metadata::{self, Metadata};
use crate::outline::{self, OutlineItem};
use crate::structure::{self, Id, Structure};
use crate::text::PageText;
use crate::{appearance, decrypted, encryption, labels, repairs, strings, tree};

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
    /// In seconds since 1970.
    pub created: Option<i64>,
    pub modified: Option<i64>,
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
    /// The document wants to be printed as soon as it's open.
    pub print: bool,
}

/// An open document. Cheap to clone, and safe to share between threads.
#[derive(Clone)]
pub struct Document {
    pdf: Arc<Pdf>,
    page_ids: Arc<HashMap<ObjectIdentifier, usize>>,
    password: Arc<str>,
    /// The file as given.
    file: Arc<Vec<u8>>,
    /// `pdf` was read from a changed copy, because the attachments, and only they, are encrypted.
    locked: bool,
    /// Made-up appearances to draw over each page, made when first needed.
    overlays: Arc<[OnceLock<Option<Box<Document>>>]>,
    /// The named destinations, read when first needed.
    destinations: Arc<OnceLock<HashMap<String, Destination>>>,
}

impl Document {
    pub fn open(bytes: impl Into<Arc<Vec<u8>>>, password: Option<&str>) -> Result<Self, OpenError> {
        let given = password.unwrap_or_default();
        let bytes = bytes.into();
        let mut result = load(bytes.clone(), given);
        if let Err(OpenError::WrongPassword) = result {
            let prepared = encryption::prepare(given);
            if prepared != given {
                result = load(bytes.clone(), &prepared);
            }
        }
        let mut locked = false;
        if let Err(OpenError::PasswordNeeded) = result
            && let Some(pdf) = encryption::without_attachments(&bytes)
        {
            result = Ok(pdf);
            locked = true;
        }
        let mut pdf = result?;
        if !locked
            && !encryption::is_encrypted(&bytes)
            && let Some(repaired) = repairs::chinese_fonts(&pdf, &bytes)
            && let Ok(repaired) = load(repaired, given)
            && repaired.pages().len() == pdf.pages().len()
        {
            pdf = repaired;
        }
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
            destinations: Arc::default(),
            pdf: Arc::new(pdf),
            page_ids: Arc::new(page_ids),
            password: given.into(),
            file: bytes,
            locked,
        })
    }

    /// Whether the document can be read but its attachments need a password. If so, open
    /// [`Self::bytes`] again with the password to read them.
    pub fn attachments_locked(&self) -> bool {
        self.locked
    }

    /// Whether the file is encrypted, even if it opens without a password.
    pub fn is_encrypted(&self) -> bool {
        encryption::is_encrypted(self.bytes())
    }

    /// The file exactly as it was opened, without copying it.
    pub fn data(&self) -> Arc<Vec<u8>> {
        self.file.clone()
    }

    /// The file exactly as it was opened.
    pub fn bytes(&self) -> &[u8] {
        &self.file
    }

    /// The file as other programs can print it: without its encryption, if it has any, and with
    /// the layers in `layers` showing.
    pub fn printable(&self, layers: &HashSet<Id>) -> Vec<u8> {
        let file = if self.is_encrypted() {
            decrypted::copy(self)
        } else {
            self.bytes().to_vec()
        };
        if *layers == layers::drawn_by_default(self) {
            return file;
        }
        let changed = Self::open(file.clone(), None)
            .ok()
            .and_then(|doc| layers::with_visibility(&doc, layers));
        changed.unwrap_or(file)
    }

    /// Something to know the document by when it's opened again: what it says itself, or else a
    /// number made from its beginning.
    pub fn fingerprint(&self) -> String {
        let id = encryption::id(self.bytes()).filter(|id| id.iter().any(|b| *b != 0));
        id.unwrap_or_else(|| {
            let head = &self.bytes()[..self.bytes().len().min(1024)];
            // FNV-1a.
            let mix =
                |hash: u64, byte: &u8| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
            let hash = head.iter().fold(0xcbf2_9ce4_8422_2325, mix);
            [hash, self.bytes().len() as u64]
                .iter()
                .flat_map(|n| n.to_be_bytes())
                .collect()
        })
        .iter()
        .fold(String::new(), |out, b| out + &format!("{b:02x}"))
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

    /// The files attached to spots on a page.
    pub fn page_attachments(&self, page: usize) -> Vec<PageAttachment> {
        attachments::read_page(self, page)
    }

    pub fn layers(&self) -> Vec<Layer> {
        layers::read(self)
    }

    /// The layers to show at first, listed by [`Self::layers`] or not.
    pub fn visible_layers(&self) -> HashSet<Id> {
        layers::visible(self, Purpose::Display)
    }

    /// The layers to print, given those showing and those that the user has switched.
    pub fn printed_layers(&self, showing: &HashSet<Id>, switched: &HashSet<Id>) -> HashSet<Id> {
        let mut layers = layers::visible(self, Purpose::Print);
        layers.retain(|l| !switched.contains(l));
        layers.extend(showing.intersection(switched));
        layers
    }

    /// Whether the document is drawn with these layers visible as it is, without
    /// [`Self::with_layers`].
    pub fn draws_layers(&self, visible: &HashSet<Id>) -> bool {
        *visible == layers::drawn_by_default(self)
    }

    /// Sets of layers of which showing one should hide the others.
    pub fn radio_groups(&self) -> Vec<Vec<Id>> {
        layers::radio_groups(self)
    }

    /// The same document drawn with only the given layers visible. Use it for drawing and for the
    /// text of pages only, as it may lack much of the rest.
    pub fn with_layers(&self, visible: &HashSet<Id>) -> Option<Self> {
        let bytes = layers::with_visibility(self, visible)?;
        let changed = Self::open(bytes, Some(&self.password)).ok()?;
        (changed.page_count() == self.page_count()).then_some(changed)
    }

    /// The document to draw with these layers visible: this one, or a copy if need be.
    pub fn showing(&self, visible: &HashSet<Id>) -> Option<Self> {
        if self.draws_layers(visible) {
            Some(self.clone())
        } else {
            self.with_layers(visible)
        }
    }

    /// The password it was opened with, or an empty one.
    pub fn password(&self) -> &str {
        &self.password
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
        let (info, xmp) = (self.pdf.metadata(), Metadata::read(self));
        let text = |bytes: Option<Box<[u8]>>| {
            bytes
                .map(|b| strings::decode(&b).trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let head = &self.bytes()[..self.bytes().len().min(1024)];
        let date = |xmp: Option<String>, info: Option<DateTime>| {
            xmp.and_then(|d| metadata::seconds(&d))
                .or_else(|| info.and_then(unix_time))
        };
        Info {
            title: xmp.title().or_else(|| text(info.title)),
            author: xmp.get("dc:creator").or_else(|| text(info.author)),
            subject: xmp.get("dc:subject").or_else(|| text(info.subject)),
            keywords: xmp.get("pdf:keywords").or_else(|| text(info.keywords)),
            creator: xmp.get("xmp:creatortool").or_else(|| text(info.creator)),
            producer: xmp.get("pdf:producer").or_else(|| text(info.producer)),
            created: date(xmp.get("xmp:createdate"), info.creation_date),
            modified: date(xmp.get("xmp:modifydate"), info.modification_date),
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
            // Only a jump: opening a document must not follow a link.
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
            print: self.wants_printing(&catalog),
        }
    }

    /// Whether the document asks to be printed when opened, with a print action or a script that
    /// calls `print()`. As in pdf.js without scripting, the rest of the script is ignored.
    fn wants_printing(&self, catalog: &Dict<'_>) -> bool {
        let prints = |action: &Dict<'_>| match action.get::<Name<'_>>("S").as_deref() {
            Some(b"Named") => action
                .get::<Name<'_>>("N")
                .is_some_and(|n| n.as_ref() == b"Print"),
            Some(b"JavaScript") => dest::script(action).is_some_and(|s| calls_print(&s)),
            _ => false,
        };
        let mut found = catalog
            .get::<Dict<'_>>("OpenAction")
            .is_some_and(|a| prints(&a));
        let scripts = catalog
            .get::<Dict<'_>>("Names")
            .and_then(|n| n.get::<Dict<'_>>("JavaScript"));
        if let Some(scripts) = scripts {
            tree::walk_names(&scripts, |_, action| {
                found |= action.cast::<Dict<'_>>().is_some_and(|a| prints(&a));
            });
        }
        found
    }

    pub(crate) fn destinations(&self) -> &HashMap<String, Destination> {
        self.destinations.get_or_init(|| dest::read_all(self))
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

fn unix_time(d: DateTime) -> Option<i64> {
    let zone = i64::from(d.utc_offset_hour) * 60 + i64::from(d.utc_offset_minute);
    let date = [
        i64::from(d.year),
        i64::from(d.month),
        i64::from(d.day),
        i64::from(d.hour),
        i64::from(d.minute),
        i64::from(d.second),
    ];
    metadata::unix_time(date, zone)
}

/// As `AutoPrintRegExp` of pdf.js's `web/ui_utils.js`.
fn calls_print(script: &str) -> bool {
    script.match_indices("print").any(|(at, word)| {
        let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        !script[..at].ends_with(is_word) && script[at + word.len()..].trim_start().starts_with('(')
    })
}

#[cfg(test)]
mod tests {
    use super::calls_print;

    #[test]
    fn spots_scripts_that_print() {
        assert!(calls_print("this.print(true);") && calls_print("print ()"));
        assert!(!calls_print("blueprint(1)") && !calls_print("footprint; print"));
    }
}

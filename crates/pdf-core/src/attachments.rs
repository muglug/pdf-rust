//! Embedded files.

use std::sync::Arc;

use hayro::hayro_syntax::object::{Dict, Name, Rect as PdfRect, Stream, String as PdfString};

use crate::dest::file_name;
use crate::document::Document;
use crate::geom::Rect;
use crate::structure::Id;
use crate::{encryption, links, strings, tree};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    /// What the document knows it by.
    pub key: String,
    /// The file name with any directories removed, safe to offer in a save dialog.
    pub name: String,
    pub description: String,
    /// `None` when it can't be decrypted, or not without a password.
    pub data: Option<Arc<Vec<u8>>>,
}

/// A file attached to a spot on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct PageAttachment {
    pub id: Option<Id>,
    /// In view space.
    pub rect: Rect,
    pub file: Attachment,
}

pub(crate) fn read(doc: &Document) -> Vec<Attachment> {
    let mut out = Vec::new();
    let Some(root) = doc
        .catalog()
        .and_then(|c| c.get::<Dict<'_>>("Names"))
        .and_then(|n| n.get::<Dict<'_>>("EmbeddedFiles"))
    else {
        return out;
    };
    let own_filter = encryption::attachments_have_own_filter(doc);
    tree::walk_names(&root, |key, value| {
        if let Some(spec) = value.cast::<Dict<'_>>() {
            let key = strings::decode(key.as_bytes());
            out.extend(from_spec(doc, &spec, key, own_filter));
        }
    });
    out
}

pub(crate) fn read_page(doc: &Document, page: usize) -> Vec<PageAttachment> {
    let annotations = links::annotations(doc, page).into_iter().filter(|a| {
        a.get::<Name<'_>>("Subtype")
            .is_some_and(|s| s.as_ref() == b"FileAttachment")
    });
    let mut own_filter = None;
    annotations
        .filter_map(|annot| {
            let own_filter =
                *own_filter.get_or_insert_with(|| encryption::attachments_have_own_filter(doc));
            let spec = annot.get::<Dict<'_>>("FS")?;
            let mut file = from_spec(doc, &spec, String::new(), own_filter)?;
            file.key.clone_from(&file.name);
            if file.description.is_empty() {
                file.description = annot
                    .get::<PdfString<'_>>("Contents")
                    .map(|c| strings::decode(c.as_bytes()))
                    .unwrap_or_default();
            }
            Some(PageAttachment {
                id: links::id_of(&annot),
                rect: links::view_rect(doc, page, annot.get::<PdfRect>("Rect")?)?,
                file,
            })
        })
        .collect()
}

/// `own_filter` says that attachments are encrypted in a way of their own.
fn from_spec(doc: &Document, spec: &Dict<'_>, key: String, own_filter: bool) -> Option<Attachment> {
    let files = spec.get::<Dict<'_>>("EF")?;
    let stream = ["UF", "F", "Unix", "Mac", "DOS"]
        .iter()
        .find_map(|k| files.get::<Stream<'_>>(k))?;
    // The parser decrypts attachments as it does other streams, unless they name a filter.
    let readable =
        !doc.attachments_locked() && (!own_filter || encryption::names_filter(stream.dict()));
    let data = readable
        .then(|| stream.decoded().ok().map(|d| Arc::new(d.into_owned())))
        .flatten();
    let name = file_name(spec).unwrap_or_else(|| key.clone());
    Some(Attachment {
        key,
        name: base_name(&name),
        description: spec
            .get::<PdfString<'_>>("Desc")
            .map(|d| strings::decode(d.as_bytes()))
            .unwrap_or_default(),
        data,
    })
}

fn base_name(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    match name.as_str() {
        "" | "." | ".." => "unnamed".to_owned(),
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::base_name;

    #[test]
    fn directories_are_dropped() {
        assert_eq!(base_name("../../etc/passwd"), "passwd");
        assert_eq!(base_name("C:\\dir\\a.txt"), "a.txt");
        assert_eq!(base_name(".."), "unnamed");
        assert_eq!(base_name("a.txt"), "a.txt");
    }
}

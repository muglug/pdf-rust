//! The document outline (bookmarks).

use std::collections::HashSet;

use hayro::hayro_syntax::object::{Array, Dict, ObjectIdentifier, String as PdfString};

use crate::dest::{Action, read_action};
use crate::document::Document;
use crate::strings;

const MAX_DEPTH: usize = 64;
const MAX_ITEMS: usize = 100_000;

#[derive(Clone, Debug, PartialEq)]
pub struct OutlineItem {
    pub title: String,
    pub action: Option<Action>,
    pub bold: bool,
    pub italic: bool,
    /// sRGB, when the document sets a colour other than black.
    pub color: Option<[f32; 3]>,
    /// Whether the document asks for the children to be shown at first.
    pub open: bool,
    pub children: Vec<OutlineItem>,
}

pub(crate) fn read(doc: &Document) -> Vec<OutlineItem> {
    let Some(root) = doc.catalog().and_then(|c| c.get::<Dict<'_>>("Outlines")) else {
        return Vec::new();
    };
    siblings(doc, &root, 0, &mut HashSet::new())
}

fn siblings(
    doc: &Document,
    parent: &Dict<'_>,
    depth: usize,
    seen: &mut HashSet<ObjectIdentifier>,
) -> Vec<OutlineItem> {
    let mut items = Vec::new();
    let mut key = "First";
    let mut from = parent.clone();
    // `seen` spans the whole tree, which stops both cycles and shared subtrees.
    while let Some(id) = from.get_ref(key).map(ObjectIdentifier::from) {
        if depth > MAX_DEPTH || seen.len() > MAX_ITEMS || !seen.insert(id) {
            break;
        }
        let Some(dict) = from.get::<Dict<'_>>(key) else {
            break;
        };
        let flags = dict.get::<i32>("F").unwrap_or(0);
        let color = dict.get::<Array<'_>>("C").and_then(|c| {
            let mut rgb = c.iter::<f32>();
            Some([rgb.next()?, rgb.next()?, rgb.next()?])
        });
        items.push(OutlineItem {
            title: dict
                .get::<PdfString<'_>>("Title")
                .map(|t| strings::decode(t.as_bytes()))
                .unwrap_or_default(),
            action: read_action(doc, &dict),
            italic: flags & 1 != 0,
            bold: flags & 2 != 0,
            color: color.filter(|c| *c != [0.0; 3]),
            open: dict.get::<i32>("Count").is_some_and(|c| c > 0),
            children: siblings(doc, &dict, depth + 1, seen),
        });
        from = dict;
        key = "Next";
    }
    items
}

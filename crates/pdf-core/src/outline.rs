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
    count: i32,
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
        let count = dict.get::<i32>("Count").unwrap_or(0);
        let children = siblings(doc, &dict, depth + 1, seen);
        items.push(OutlineItem {
            title: title(&dict),
            action: read_action(doc, &dict),
            italic: flags & 1 != 0,
            bold: flags & 2 != 0,
            color: color.filter(|c| *c != [0.0; 3]),
            open: is_open(count, &children),
            children,
            count,
        });
        from = dict;
        key = "Next";
    }
    items
}

fn title(dict: &Dict<'_>) -> String {
    let title = dict.get::<PdfString<'_>>("Title");
    let title: String = title
        .map(|t| strings::decode(t.as_bytes()))
        .unwrap_or_default()
        .chars()
        .filter(|c| *c != '\0')
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if title.trim().is_empty() {
        "–".to_owned()
    } else {
        title
    }
}

/// Whether to show an item's children at first. A negative count means not to, if it is the number
/// of items that would appear. Many documents get it wrong, and mean nothing by it
/// (`_addToggleButton` of pdf.js's `web/pdf_outline_viewer.js`).
fn is_open(count: i32, children: &[OutlineItem]) -> bool {
    fn shown(items: &[OutlineItem]) -> usize {
        let nested = items.iter().filter(|i| i.count > 0);
        items.len() + nested.map(|i| shown(&i.children)).sum::<usize>()
    }
    count >= 0 || count.unsigned_abs() as usize != shown(children)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(count: i32, children: Vec<OutlineItem>) -> OutlineItem {
        OutlineItem {
            title: String::new(),
            action: None,
            bold: false,
            italic: false,
            color: None,
            open: true,
            children,
            count,
        }
    }

    #[test]
    fn only_a_right_negative_count_closes_an_item() {
        let children = [
            item(2, vec![item(0, vec![]), item(0, vec![])]),
            item(-1, vec![item(0, vec![])]),
        ];
        assert!(!is_open(-4, &children));
        assert!(is_open(-2, &children));
        assert!(is_open(0, &children) && is_open(4, &children));
    }
}

//! Optional-content layers.
//!
//! The renderer takes layer visibility from the document and has no switch for it. To change it,
//! [`with_visibility`] appends an incremental update to a copy of the file, holding a new catalog
//! whose default configuration lists the layers to show and hide.

use std::collections::HashSet;
use std::fmt::Write as _;

use hayro::hayro_syntax::object::{
    Array, Dict, MaybeRef, Name, ObjRef, Object, ObjectIdentifier, String as PdfString,
};

use crate::document::Document;
use crate::strings;

/// A layer, or a heading that groups the layers below it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub name: String,
    /// `None` for a heading.
    pub id: Option<(u32, i32)>,
    pub depth: usize,
    /// Whether the document shows the layer at first.
    pub visible: bool,
}

pub(crate) fn read(doc: &Document) -> Vec<Layer> {
    let Some(properties) = doc
        .catalog()
        .and_then(|c| c.get::<Dict<'_>>("OCProperties"))
    else {
        return Vec::new();
    };
    let config = properties.get::<Dict<'_>>("D").unwrap_or_default();
    let refs = |dict: &Dict<'_>, key: &str| -> Vec<ObjRef> {
        dict.get::<Array<'_>>(key)
            .map(|a| a.raw_iter().filter_map(|i| i.as_obj_ref()).collect())
            .unwrap_or_default()
    };
    let all = refs(&properties, "OCGs");
    let base_on = config
        .get::<Name<'_>>("BaseState")
        .is_none_or(|s| s.as_ref() != b"OFF");
    let (on, off) = (refs(&config, "ON"), refs(&config, "OFF"));
    let mut reader = Reader {
        doc,
        known: all.iter().copied().collect(),
        visible: Box::new(move |r| !off.contains(&r) && (base_on || on.contains(&r))),
        listed: HashSet::new(),
        out: Vec::new(),
    };
    match config.get::<Array<'_>>("Order") {
        Some(order) => reader.order(&order, 0),
        // Without an order, list everything.
        None => all.iter().for_each(|r| reader.layer(*r, 0)),
    }
    reader.out
}

struct Reader<'a> {
    doc: &'a Document,
    known: HashSet<ObjRef>,
    visible: Box<dyn Fn(ObjRef) -> bool>,
    listed: HashSet<ObjRef>,
    out: Vec<Layer>,
}

impl Reader<'_> {
    fn layer(&mut self, r: ObjRef, depth: usize) {
        if !self.known.contains(&r) || !self.listed.insert(r) {
            return;
        }
        let name = self
            .doc
            .object::<Dict<'_>>(ObjectIdentifier::from(r))
            .and_then(|d| d.get::<PdfString<'_>>("Name"))
            .map(|n| strings::decode(n.as_bytes()))
            .unwrap_or_default();
        self.out.push(Layer {
            name,
            id: Some((r.obj_number, r.gen_number)),
            depth,
            visible: (self.visible)(r),
        });
    }

    fn order(&mut self, order: &Array<'_>, depth: usize) {
        if depth > 16 {
            return;
        }
        for item in order.raw_iter() {
            match item {
                MaybeRef::Ref(r) if self.known.contains(&r) => self.layer(r, depth),
                MaybeRef::Ref(r) => {
                    if let Some(nested) = self.doc.object::<Array<'_>>(ObjectIdentifier::from(r)) {
                        self.nested(&nested, depth);
                    }
                }
                MaybeRef::NotRef(Object::Array(nested)) => self.nested(&nested, depth),
                MaybeRef::NotRef(_) => {}
            }
        }
    }

    /// A nested array is a group: named by its first string, or else belonging to the layer
    /// just before it.
    fn nested(&mut self, items: &Array<'_>, depth: usize) {
        if let Some(MaybeRef::NotRef(Object::String(name))) = items.raw_iter().next() {
            self.out.push(Layer {
                name: strings::decode(name.as_bytes()),
                id: None,
                depth,
                visible: true,
            });
        }
        self.order(items, depth + 1);
    }
}

/// A copy of the file in which exactly `visible` layers are shown.
pub(crate) fn with_visibility(doc: &Document, visible: &HashSet<(u32, i32)>) -> Option<Vec<u8>> {
    let catalog = doc.catalog()?;
    let pages = catalog.get_ref("Pages")?;
    let groups: Vec<ObjRef> = catalog
        .get::<Dict<'_>>("OCProperties")?
        .get::<Array<'_>>("OCGs")?
        .raw_iter()
        .filter_map(|i| i.as_obj_ref())
        .collect();
    let list = |shown: bool| {
        groups
            .iter()
            .filter(|r| visible.contains(&(r.obj_number, r.gen_number)) == shown)
            .fold(String::new(), |mut out, r| {
                let _ = write!(out, "{} {} R ", r.obj_number, r.gen_number);
                out
            })
    };
    let (on, off) = (list(true), list(false));

    let mut file = doc.bytes().to_vec();
    let previous = last_startxref(&file)?;
    file.push(b'\n');
    let root = doc.root_id();
    let object_at = file.len();
    // Holds no strings, so it stays valid in an encrypted file.
    let object = format!(
        "{} {} obj\n<< /Type /Catalog /Pages {} {} R /OCProperties << /OCGs [ {on}{off}] \
         /D << /BaseState /ON /ON [ {on}] /OFF [ {off}] >> >> >>\nendobj\n",
        root.obj_number, root.gen_number, pages.obj_number, pages.gen_number
    );
    file.extend_from_slice(object.as_bytes());
    let xref_at = file.len();
    let trailer = trailer_extras(doc.bytes());
    let update = format!(
        "xref\n{} 1\n{object_at:010} {:05} n \ntrailer\n<< /Size {} /Root {} {} R /Prev {previous} {trailer}>>\n\
         startxref\n{xref_at}\n%%EOF\n",
        root.obj_number,
        root.gen_number,
        doc.object_count().max(root.obj_number as usize) + 1,
        root.obj_number,
        root.gen_number,
    );
    file.extend_from_slice(update.as_bytes());
    Some(file)
}

fn last_startxref(file: &[u8]) -> Option<usize> {
    let key = b"startxref";
    let at = file.windows(key.len()).rposition(|w| w == key)?;
    let digits: String = file[at + key.len()..]
        .iter()
        .skip_while(|b| b.is_ascii_whitespace())
        .take_while(|b| b.is_ascii_digit())
        .map(|b| char::from(*b))
        .collect();
    digits.parse().ok()
}

/// `/Encrypt` and `/ID` must be repeated in the newest trailer for decryption to keep working.
fn trailer_extras(file: &[u8]) -> String {
    let mut out = String::new();
    if let Some(at) = file.windows(8).rposition(|w| w == b"/Encrypt") {
        let reference: String = file[at + 8..]
            .iter()
            .take(32)
            .map(|b| char::from(*b))
            .collect();
        let mut words = reference.split_whitespace();
        if let (Some(number), Some(generation), Some(r)) =
            (words.next(), words.next(), words.next())
            && number.parse::<u32>().is_ok()
            && generation.parse::<u32>().is_ok()
            && r.starts_with('R')
        {
            let _ = write!(out, "/Encrypt {number} {generation} R ");
        }
    }
    out
}

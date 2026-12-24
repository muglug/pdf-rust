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
use crate::structure::Id;
use crate::{decrypted, strings, update};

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
    let Some(properties) = properties(doc) else {
        return Vec::new();
    };
    let all = refs(&properties, "OCGs");
    let mut reader = Reader {
        doc,
        known: all.iter().copied().collect(),
        visible: visible(doc, Purpose::Display),
        listed: HashSet::new(),
        out: Vec::new(),
    };
    let config = properties.get::<Dict<'_>>("D").unwrap_or_default();
    match config.get::<Array<'_>>("Order") {
        Some(order) => reader.order(&order, 0),
        // Without an order, list everything.
        None => all.iter().for_each(|r| reader.layer(*r, 0)),
    }
    reader.out
}

fn properties(doc: &Document) -> Option<Dict<'_>> {
    doc.catalog()?.get("OCProperties")
}

fn refs(dict: &Dict<'_>, key: &str) -> Vec<ObjRef> {
    dict.get::<Array<'_>>(key)
        .map(|a| a.raw_iter().filter_map(|i| i.as_obj_ref()).collect())
        .unwrap_or_default()
}

fn id(r: ObjRef) -> Id {
    (r.obj_number, r.gen_number)
}

/// What a page is drawn for. Layers can differ between the two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
    Display,
    Print,
}

/// The layers the renderer shows if not told otherwise, which goes by the default configuration.
pub(crate) fn drawn_by_default(doc: &Document) -> HashSet<Id> {
    let Some(properties) = properties(doc) else {
        return HashSet::new();
    };
    let config = properties.get::<Dict<'_>>("D").unwrap_or_default();
    let base_on = config
        .get::<Name<'_>>("BaseState")
        .is_none_or(|s| s.as_ref() != b"OFF");
    let set = |key: &str| refs(&config, key).into_iter().collect::<HashSet<_>>();
    let (on, off) = (set("ON"), set("OFF"));
    refs(&properties, "OCGs")
        .into_iter()
        .filter(|r| !off.contains(r) && (base_on || on.contains(r)))
        .map(id)
        .collect()
}

/// The layers the document means to show at first. Some say themselves that they are only for the
/// screen or for paper.
pub(crate) fn visible(doc: &Document, purpose: Purpose) -> HashSet<Id> {
    let (usage, state) = match purpose {
        Purpose::Display => ("View", "ViewState"),
        Purpose::Print => ("Print", "PrintState"),
    };
    let is_off = |(number, generation): Id| {
        let state = doc
            .object::<Dict<'_>>(ObjectIdentifier::new(number, generation))
            .and_then(|d| d.get::<Dict<'_>>("Usage"))
            .and_then(|d| d.get::<Dict<'_>>(usage))
            .and_then(|d| d.get::<Name<'_>>(state));
        state.is_some_and(|s| s.as_ref() == b"OFF")
    };
    let mut layers = drawn_by_default(doc);
    layers.retain(|layer| !is_off(*layer));
    layers
}

/// Sets of layers of which only one is to be shown at a time.
pub(crate) fn radio_groups(doc: &Document) -> Vec<Vec<Id>> {
    let groups = properties(doc)
        .and_then(|p| p.get::<Dict<'_>>("D"))
        .and_then(|d| d.get::<Array<'_>>("RBGroups"));
    let Some(groups) = groups else {
        return Vec::new();
    };
    groups
        .filter_iter::<Array<'_>>()
        .map(|g| {
            let layers = g.raw_iter().filter_map(|r| r.as_obj_ref());
            layers.map(id).collect()
        })
        .collect()
}

struct Reader<'a> {
    doc: &'a Document,
    known: HashSet<ObjRef>,
    visible: HashSet<Id>,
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
            visible: self.visible.contains(&id(r)),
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
pub(crate) fn with_visibility(doc: &Document, visible: &HashSet<Id>) -> Option<Vec<u8>> {
    let catalog = doc.catalog()?;
    let groups = refs(&catalog.get("OCProperties")?, "OCGs");
    let list = |shown: bool| {
        groups
            .iter()
            .filter(|r| visible.contains(&id(**r)) == shown)
            .fold(String::new(), |mut out, r| {
                let _ = write!(out, "{} {} R ", r.obj_number, r.gen_number);
                out
            })
    };
    let (on, off) = (list(true), list(false));

    let mut catalog_now = b"<< ".to_vec();
    if doc.is_encrypted() {
        // The other entries may hold strings, which would have to be encrypted. Drawing pages
        // takes none of them.
        let pages = catalog.get_ref("Pages")?;
        let pages = format!(
            "/Type /Catalog /Pages {} {} R",
            pages.obj_number, pages.gen_number
        );
        catalog_now.extend_from_slice(pages.as_bytes());
    } else {
        decrypted::write_entries(&mut catalog_now, &catalog, &[b"OCProperties"]);
    }
    let properties = format!(
        " /OCProperties << /OCGs [ {on}{off}] /D << /BaseState /ON /ON [ {on}] /OFF [ {off}] >> >> >>"
    );
    catalog_now.extend_from_slice(properties.as_bytes());
    update::append(doc.pdf(), doc.bytes(), &[(doc.root_id(), catalog_now)])
}

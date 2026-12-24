//! What form fields are called and hold, for assistive technology.

use hayro::hayro_syntax::object::{
    Array, Dict, Name, Object, Rect as PdfRect, String as PdfString,
};

use crate::appearance::{COMBO, MULTILINE, PASSWORD, PUSH_BUTTON, RADIO, choices, inherited};
use crate::document::Document;
use crate::geom::Rect;
use crate::links;
use crate::strings;
use crate::structure::Id;

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub id: Option<Id>,
    pub rect: Rect,
    /// What the field is for, or else its technical name.
    pub name: String,
    pub kind: FieldKind,
    /// What it holds. Empty for passwords and for check boxes.
    pub value: String,
    pub read_only: bool,
    pub required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Text { multiline: bool, password: bool },
    CheckBox { on: bool },
    Radio { on: bool },
    ComboBox,
    ListBox,
    Button,
    Signature { signed: bool },
}

const READ_ONLY: u32 = 1 << 0;
const REQUIRED: u32 = 1 << 1;

pub(crate) fn read(doc: &Document, page: usize) -> Vec<Field> {
    links::annotations(doc, page)
        .iter()
        .filter(|a| {
            a.get::<Name<'_>>("Subtype")
                .is_some_and(|s| s.as_ref() == b"Widget")
        })
        .filter_map(|a| field(doc, page, a))
        .collect()
}

fn field(doc: &Document, page: usize, annot: &Dict<'_>) -> Option<Field> {
    let flags = inherited(annot, |d| d.get::<u32>("Ff")).unwrap_or(0);
    let has = |flag: u32| flags & flag != 0;
    let value = inherited(annot, |d| d.get::<Object<'_>>("V"));
    let is_on = || {
        annot
            .get::<Name<'_>>("AS")
            .is_some_and(|n| n.as_ref() != b"Off")
    };
    let kind = inherited(annot, |d| d.get::<Name<'_>>("FT"))?;
    let kind = match kind.as_ref() {
        b"Btn" if has(PUSH_BUTTON) => FieldKind::Button,
        b"Btn" if has(RADIO) => FieldKind::Radio { on: is_on() },
        b"Btn" => FieldKind::CheckBox { on: is_on() },
        b"Ch" if has(COMBO) => FieldKind::ComboBox,
        b"Ch" => FieldKind::ListBox,
        b"Tx" => FieldKind::Text {
            multiline: has(MULTILINE),
            password: has(PASSWORD),
        },
        b"Sig" => FieldKind::Signature {
            signed: value.is_some(),
        },
        _ => return None,
    };

    let text = |d: &Dict<'_>, key: &str| {
        let text = strings::decode(d.get::<PdfString<'_>>(key)?.as_bytes());
        Some(text.trim().to_owned()).filter(|t| !t.is_empty())
    };
    let caption = || text(&annot.get::<Dict<'_>>("MK")?, "CA");
    let name = inherited(annot, |d| text(d, "TU"))
        .or_else(|| (kind == FieldKind::Button).then(caption).flatten())
        .or_else(|| inherited(annot, |d| text(d, "T")))
        .unwrap_or_default();
    let value = match (kind, value) {
        (FieldKind::Radio { .. }, _) => own_state(annot).unwrap_or_default(),
        (
            FieldKind::Text {
                password: false, ..
            },
            Some(Object::String(s)),
        ) => strings::decode(s.as_bytes()).replace('\r', "\n"),
        (FieldKind::ComboBox | FieldKind::ListBox, Some(value)) => {
            let chosen: Vec<String> = match value {
                Object::String(s) => vec![strings::decode(s.as_bytes())],
                Object::Array(a) => a
                    .iter::<PdfString<'_>>()
                    .map(|s| strings::decode(s.as_bytes()))
                    .collect(),
                _ => Vec::new(),
            };
            let options = choices(annot);
            let label = |export: String| {
                let option = options.iter().find(|(e, _)| *e == export);
                option.map_or(export, |(_, label)| label.clone())
            };
            chosen.into_iter().map(label).collect::<Vec<_>>().join(", ")
        }
        _ => String::new(),
    };
    Some(Field {
        id: annot.obj_id().map(|id| (id.obj_number, id.gen_number)),
        rect: links::view_rect(doc, page, annot.get::<PdfRect>("Rect")?)?,
        name,
        kind,
        value,
        read_only: has(READ_ONLY),
        required: has(REQUIRED),
    })
}

/// Which of a group's choices a radio button stands for.
fn own_state(annot: &Dict<'_>) -> Option<String> {
    let states = annot.get::<Dict<'_>>("AP")?.get::<Dict<'_>>("N")?;
    let state = states.keys().find(|k| k.as_ref() != b"Off")?;
    // Options may be listed by number, with their names in the field.
    let named = || {
        let options = inherited(annot, |d| d.get::<Array<'_>>("Opt"))?;
        let index: usize = state.as_str().parse().ok()?;
        let name = options.iter::<PdfString<'_>>().nth(index)?;
        Some(strings::decode(name.as_bytes()))
    };
    named().or_else(|| Some(String::from_utf8_lossy(state.as_ref()).into_owned()))
}

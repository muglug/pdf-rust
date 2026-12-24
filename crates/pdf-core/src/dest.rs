//! Destinations and actions, ported from `Catalog.parseDestDictionary` in pdf.js's
//! `src/core/catalog.js`.

use std::collections::{HashMap, HashSet, VecDeque};

use hayro::hayro_syntax::object::{
    Array, Dict, MaybeRef, Name, ObjRef, Object, ObjectIdentifier, Rect as PdfRect, Stream,
    String as PdfString,
};

use crate::document::Document;
use crate::{strings, tree};

/// Where a destination points, in view space (points from the page's top-left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Destination {
    /// Zero-based page index.
    pub page: usize,
    pub kind: DestKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DestKind {
    /// Scroll to a point, optionally changing the zoom. `None` keeps the current value.
    Point {
        x: Option<f32>,
        y: Option<f32>,
        zoom: Option<f32>,
    },
    /// Fit the whole page.
    Page,
    /// Fit the page's width, with `y` at the top.
    Width { y: Option<f32> },
    /// Fit the page's width, as far down the page as now.
    WidthHere,
    /// Fit the page's height, with `x` at the left.
    Height { x: Option<f32> },
    /// Fit a rectangle.
    Area(crate::Rect),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    GoTo(Destination),
    /// Always `http`, `https`, `ftp`, `mailto` or `tel`.
    Uri(String),
    /// Another file, as the document names it. The viewer shouldn't open it without asking.
    RemoteFile(String),
    /// A file attached to this document, by its [`Attachment::key`](crate::Attachment::key).
    Attachment(String),
    SetLayers(SetLayers),
    Named(NamedAction),
}

/// Shows and hides layers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetLayers {
    /// What to do to which layers, in order.
    pub changes: Vec<(LayerChange, (u32, i32))>,
    /// Whether showing a layer hides the others of its [radio groups](crate::Document::radio_groups).
    pub keep_radio_groups: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerChange {
    Show,
    Hide,
    Toggle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamedAction {
    NextPage,
    PreviousPage,
    FirstPage,
    LastPage,
    Back,
    Forward,
    Find,
    Print,
    SaveAs,
}

/// Reads the action or destination of an annotation or outline item.
pub(crate) fn read_action(doc: &Document, dict: &Dict<'_>) -> Option<Action> {
    let action = match (dict.get::<Dict<'_>>("A"), dict.get::<Object<'_>>("Dest")) {
        (Some(action), _) => run(doc, &action),
        // Some documents put an action here.
        (None, Some(Object::Dict(action))) if action.contains_key("S") => run(doc, &action),
        (None, Some(dest)) => read_dest(doc, &dest).map(Action::GoTo),
        // Additional actions: mouse down, else mouse up.
        (None, None) => dict.get::<Dict<'_>>("AA").and_then(|extra| {
            let action = extra.get::<Dict<'_>>("D").or_else(|| extra.get("U"))?;
            run(doc, &action)
        }),
    };
    action.or_else(|| {
        let element = dict.get_ref("SE")?;
        element_dest(doc, element).map(Action::GoTo)
    })
}

fn run(doc: &Document, action: &Dict<'_>) -> Option<Action> {
    match action.get::<Name<'_>>("S")?.as_ref() {
        b"GoTo" => read_dest(doc, &action.get::<Object<'_>>("D")?).map(Action::GoTo),
        b"URI" => {
            let uri = match action.get::<Object<'_>>("URI")? {
                Object::String(s) => decode_uri(s.as_bytes()),
                Object::Name(n) => decode_uri(n.as_ref()),
                _ => return None,
            };
            safe_url(&uri).map(Action::Uri)
        }
        b"GoToR" | b"Launch" => {
            let file = match action.get::<Object<'_>>("F")? {
                Object::String(s) => strings::decode(s.as_bytes()),
                Object::Dict(spec) => file_name(&spec)?,
                _ => return None,
            };
            Some(match safe_url(&file) {
                Some(url) => Action::Uri(match remote_dest(action) {
                    Some(place) => {
                        format!("{}#{place}", url.split('#').next().unwrap_or_default())
                    }
                    None => url,
                }),
                None => Action::RemoteFile(file),
            })
        }
        b"GoToE" => {
            let target = action.get::<Dict<'_>>("T")?;
            let is_child = target.get::<Name<'_>>("R")?.as_ref() == b"C";
            let name = target.get::<PdfString<'_>>("N").filter(|_| is_child)?;
            Some(Action::Attachment(strings::decode(name.as_bytes())))
        }
        b"SetOCGState" => read_layer_changes(action).map(Action::SetLayers),
        b"Named" => read_named(action.get::<Name<'_>>("N")?.as_ref()).map(Action::Named),
        b"JavaScript" => url_from_script(&script(action)?).map(Action::Uri),
        _ => None,
    }
}

/// The script of a `JavaScript` action.
pub(crate) fn script(action: &Dict<'_>) -> Option<String> {
    match action.get::<Object<'_>>("JS")? {
        Object::String(s) => Some(strings::decode(s.as_bytes())),
        Object::Stream(s) => stream_text(&s),
        _ => None,
    }
}

/// The part of a web address that says where to go in the document it leads to.
fn remote_dest(action: &Dict<'_>) -> Option<String> {
    let escape = |name: &[u8]| {
        let name = strings::decode(name);
        name.replace('%', "%25").replace(' ', "%20")
    };
    match action.get::<Object<'_>>("D")? {
        Object::Name(name) => Some(escape(name.as_ref())),
        Object::String(name) => Some(escape(name.as_bytes())),
        Object::Array(array) => match array.raw_iter().next()? {
            MaybeRef::NotRef(Object::Number(page)) => Some(format!("page={}", page.as_i64() + 1)),
            _ => None,
        },
        _ => None,
    }
}

fn read_layer_changes(action: &Dict<'_>) -> Option<SetLayers> {
    let mut change = None;
    let mut changes = Vec::new();
    for item in action.get::<Array<'_>>("State")?.raw_iter() {
        match item {
            MaybeRef::NotRef(Object::Name(name)) => {
                change = Some(match name.as_ref() {
                    b"ON" => LayerChange::Show,
                    b"OFF" => LayerChange::Hide,
                    b"Toggle" => LayerChange::Toggle,
                    _ => return None,
                });
            }
            MaybeRef::Ref(r) => {
                if let Some(change) = change {
                    changes.push((change, (r.obj_number, r.gen_number)));
                }
            }
            MaybeRef::NotRef(_) => return None,
        }
    }
    (!changes.is_empty()).then_some(SetLayers {
        changes,
        keep_radio_groups: action.get::<bool>("PreserveRB") != Some(false),
    })
}

/// Where an element of the document's structure is (`#getDestFromStructElement`).
fn element_dest(doc: &Document, element: ObjRef) -> Option<Destination> {
    const MAX_VISITED: usize = 10_000;
    let page_of = |dict: &Dict<'_>| doc.page_index(dict.get_ref("Pg")?.into());
    let id = ObjectIdentifier::from(element);
    let element = doc.object::<Dict<'_>>(id)?;

    let below = || {
        let mut seen = HashSet::from([id]);
        let mut queue = VecDeque::from([element.clone()]);
        while let Some(node) = queue.pop_front() {
            if let Some(page) = page_of(&node) {
                return Some(page);
            }
            let kids = match node.get::<Object<'_>>("K") {
                Some(Object::Array(kids)) => kids.filter_iter::<Dict<'_>>().collect(),
                Some(Object::Dict(kid)) => vec![kid],
                _ => Vec::new(),
            };
            queue.extend(
                kids.into_iter()
                    .filter(|k| k.obj_id().is_none_or(|id| seen.insert(id))),
            );
            if seen.len() > MAX_VISITED {
                return None;
            }
        }
        None
    };
    let above = || {
        let mut node = element.clone();
        for _ in 0..40 {
            node = node.get::<Dict<'_>>("P")?;
            if let Some(page) = page_of(&node) {
                return Some(page);
            }
        }
        None
    };
    let page = below().or_else(above)?;
    let area = element
        .get::<Dict<'_>>("A")
        .and_then(|a| a.get::<PdfRect>("BBox"));
    let (x, y) = area.map_or((None, None), |r| {
        doc.to_view(page, Some(r.x0 as f32), Some(r.y1 as f32))
    });
    let zoom = None;
    Some(Destination {
        page,
        kind: DestKind::Point { x, y, zoom },
    })
}

fn stream_text(stream: &Stream<'_>) -> Option<String> {
    Some(strings::decode(&stream.decoded().ok()?))
}

/// The name in a file specification.
pub(crate) fn file_name(spec: &Dict<'_>) -> Option<String> {
    ["UF", "F", "Unix", "Mac", "DOS"]
        .iter()
        .find_map(|key| spec.get::<PdfString<'_>>(key))
        .map(|s| strings::decode(s.as_bytes()))
        .filter(|s| !s.is_empty())
}

fn read_named(name: &[u8]) -> Option<NamedAction> {
    Some(match name {
        b"NextPage" => NamedAction::NextPage,
        b"PrevPage" => NamedAction::PreviousPage,
        b"FirstPage" => NamedAction::FirstPage,
        b"LastPage" => NamedAction::LastPage,
        b"GoBack" => NamedAction::Back,
        b"GoForward" => NamedAction::Forward,
        b"Find" => NamedAction::Find,
        b"Print" => NamedAction::Print,
        b"SaveAs" => NamedAction::SaveAs,
        _ => return None,
    })
}

pub(crate) fn read_dest(doc: &Document, object: &Object<'_>) -> Option<Destination> {
    match object {
        Object::Array(array) => read_explicit(doc, array),
        Object::Dict(dict) => read_explicit(doc, &dict.get::<Array<'_>>("D")?),
        Object::Name(name) => read_named_dest(doc, name.as_ref()),
        Object::String(name) => read_named_dest(doc, name.as_bytes()),
        _ => None,
    }
}

fn read_named_dest(doc: &Document, name: &[u8]) -> Option<Destination> {
    doc.destinations().get(&strings::decode(name)).copied()
}

/// Every named destination. The names are compared once decoded, as some documents spell them
/// differently in different places.
pub(crate) fn read_all(doc: &Document) -> HashMap<String, Destination> {
    let mut out = HashMap::new();
    let Some(catalog) = doc.catalog() else {
        return out;
    };
    let mut add = |name: &[u8], value: &Object<'_>| {
        let dest = match value {
            Object::Array(array) => read_explicit(doc, array),
            Object::Dict(dict) => dict
                .get::<Array<'_>>("D")
                .and_then(|array| read_explicit(doc, &array)),
            // A name that leads to another name could loop.
            _ => None,
        };
        if let Some(dest) = dest {
            out.entry(strings::decode(name)).or_insert(dest);
        }
    };
    if let Some(dests) = catalog
        .get::<Dict<'_>>("Names")
        .and_then(|names| names.get::<Dict<'_>>("Dests"))
    {
        tree::walk_names(&dests, |name, value| add(name.as_bytes(), &value));
    }
    if let Some(dests) = catalog.get::<Dict<'_>>("Dests") {
        for name in dests.keys() {
            if let Some(value) = dests.get::<Object<'_>>(name.as_ref()) {
                add(name.as_ref(), &value);
            }
        }
    }
    out
}

fn read_explicit(doc: &Document, array: &Array<'_>) -> Option<Destination> {
    let page = match array.raw_iter().next()? {
        MaybeRef::Ref(r) => doc.page_index(r.into())?,
        MaybeRef::NotRef(Object::Number(n)) => usize::try_from(n.as_i64())
            .ok()
            .filter(|p| *p < doc.page_count())?,
        MaybeRef::NotRef(_) => return None,
    };
    let items: Vec<Object<'_>> = array.iter::<Object<'_>>().skip(1).collect();
    let number = |i: usize| match items.get(i) {
        Some(Object::Number(n)) => Some(n.as_f64() as f32),
        _ => None,
    };
    let to_view = |x: Option<f32>, y: Option<f32>| doc.to_view(page, x, y);

    let kind = match items.first() {
        Some(Object::Name(name)) => match name.as_ref() {
            b"XYZ" => {
                let (x, y) = to_view(number(1), number(2));
                let zoom = number(3).filter(|z| *z > 0.0);
                DestKind::Point { x, y, zoom }
            }
            b"Fit" | b"FitB" => DestKind::Page,
            b"FitH" | b"FitBH" => match items.get(1) {
                Some(Object::Null(_)) => DestKind::WidthHere,
                _ => DestKind::Width {
                    y: to_view(None, number(1).filter(|y| *y >= 0.0)).1,
                },
            },
            b"FitV" | b"FitBV" => DestKind::Height {
                x: to_view(number(1), None).0,
            },
            b"FitR" => {
                let corner = |x, y| {
                    let (x, y) = to_view(number(x), number(y));
                    Some((f64::from(x?), f64::from(y?)))
                };
                DestKind::Area(crate::Rect::around(&[corner(1, 2)?, corner(3, 4)?]))
            }
            _ => return None,
        },
        _ => DestKind::Page,
    };
    Some(Destination { page, kind })
}

fn decode_uri(bytes: &[u8]) -> String {
    // URIs are meant to be ASCII, but some producers write UTF-8.
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => strings::decode(bytes),
    }
}

/// Accepts only the protocols pdf.js does (`isValidProtocol`). A document must not be able to
/// make the viewer open a `file:` or custom-scheme URL.
pub(crate) fn safe_url(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() || url.chars().any(char::is_control) {
        return None;
    }
    if url.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("www.")) {
        return Some(format!("http://{url}"));
    }
    let (scheme, rest) = url.split_once(':')?;
    let scheme = scheme.to_ascii_lowercase();
    let valid = match scheme.as_str() {
        "http" | "https" | "ftp" => rest.starts_with("//") && rest.len() > 2,
        "mailto" | "tel" => !rest.is_empty(),
        _ => false,
    };
    valid.then(|| format!("{scheme}:{}", rest.replace(' ', "%20")))
}

/// Recovers the URL from the few one-line scripts that only open one (`recoverJsURL`).
fn url_from_script(script: &str) -> Option<String> {
    let script = script.trim_start();
    let rest = ["app.launchURL", "window.open", "xfa.host.gotoURL"]
        .iter()
        .find_map(|method| {
            let head = script.get(..method.len())?;
            head.eq_ignore_ascii_case(method)
                .then(|| &script[method.len()..])
        })?;
    let quoted = rest.strip_prefix(['('])?.strip_prefix(['\'', '"'])?;
    let end = quoted.find(['\'', '"'])?;
    safe_url(&quoted[..end])
}

#[cfg(test)]
mod tests {
    use super::{safe_url, url_from_script};

    #[test]
    fn only_web_protocols_pass() {
        assert_eq!(
            safe_url("HTTPS://a.b/c d").as_deref(),
            Some("https://a.b/c%20d")
        );
        assert_eq!(safe_url("www.a.b").as_deref(), Some("http://www.a.b"));
        assert_eq!(safe_url("mailto:a@b.c").as_deref(), Some("mailto:a@b.c"));
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "smb://x",
            "",
            "a.pdf",
            "http://",
        ] {
            assert_eq!(safe_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn recovers_urls_from_scripts() {
        assert_eq!(
            url_from_script(" app.launchURL('http://a.b', true)").as_deref(),
            Some("http://a.b")
        );
        assert_eq!(url_from_script("app.alert('http://a.b')"), None);
        assert_eq!(url_from_script("window.open('file:///x')"), None);
    }
}

//! Destinations and actions, ported from `Catalog.parseDestDictionary` in pdf.js's
//! `src/core/catalog.js`.

use hayro::hayro_syntax::object::{
    Array, Dict, MaybeRef, Name, Object, Stream, String as PdfString,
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
    Named(NamedAction),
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
    let action = dict.get::<Dict<'_>>("A").or_else(|| {
        // Additional actions: mouse down, else mouse up.
        let extra = dict.get::<Dict<'_>>("AA")?;
        extra.get("D").or_else(|| extra.get("U"))
    });
    let Some(action) = action else {
        return read_dest(doc, &dict.get::<Object<'_>>("Dest")?).map(Action::GoTo);
    };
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
                Some(url) => Action::Uri(url),
                None => Action::RemoteFile(file),
            })
        }
        b"Named" => read_named(action.get::<Name<'_>>("N")?.as_ref()).map(Action::Named),
        b"JavaScript" => {
            let script = match action.get::<Object<'_>>("JS")? {
                Object::String(s) => strings::decode(s.as_bytes()),
                Object::Stream(s) => stream_text(&s)?,
                _ => return None,
            };
            url_from_script(&script).map(Action::Uri)
        }
        _ => None,
    }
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
    let catalog = doc.catalog()?;
    let mut found = None;
    if let Some(dests) = catalog
        .get::<Dict<'_>>("Names")
        .and_then(|names| names.get::<Dict<'_>>("Dests"))
    {
        tree::walk_names(&dests, |key, value| {
            if found.is_none() && key.as_bytes() == name {
                found = Some(value);
            }
        });
    }
    let found = found.or_else(|| catalog.get::<Dict<'_>>("Dests")?.get::<Object<'_>>(name))?;
    match &found {
        Object::Array(array) => read_explicit(doc, array),
        Object::Dict(dict) => read_explicit(doc, &dict.get::<Array<'_>>("D")?),
        // A name that leads to another name could loop.
        _ => None,
    }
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
            b"FitH" | b"FitBH" => DestKind::Width {
                y: to_view(None, number(1)).1,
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

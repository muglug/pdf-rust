//! Links and note annotations on a page, plus links inferred from the text as in pdf.js's
//! `web/autolinker.js`.

use hayro::hayro_syntax::object::{Array, Dict, Name, Rect as PdfRect, String as PdfString};

use crate::dest::{Action, read_action, safe_url};
use crate::document::Document;
use crate::geom::Rect;
use crate::search::SearchText;
use crate::strings;
use crate::structure::Id;
use crate::text::PageText;

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// The annotation it comes from, unless it was found in the text.
    pub id: Option<Id>,
    /// The clickable areas in view space: one per line of a wrapped link.
    pub rects: Vec<Rect>,
    pub action: Action,
}

/// An annotation with text to show when hovered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub id: Option<Id>,
    pub author: String,
    pub text: String,
    /// In view space, rounded out to whole points.
    pub rect: [i32; 4],
}

const INVISIBLE: u32 = 1 << 0;
const HIDDEN: u32 = 1 << 1;
const NO_VIEW: u32 = 1 << 5;

/// The annotations a page shows.
pub(crate) fn annotations<'a>(doc: &'a Document, page: usize) -> Vec<Dict<'a>> {
    let Some(annots) = doc
        .page_dict(page)
        .and_then(|p| p.get::<Array<'a>>("Annots"))
    else {
        return Vec::new();
    };
    annots
        .filter_iter::<Dict<'a>>()
        .filter(|a| a.get::<u32>("F").unwrap_or(0) & (INVISIBLE | HIDDEN | NO_VIEW) == 0)
        .collect()
}

pub(crate) fn id_of(annot: &Dict<'_>) -> Option<Id> {
    annot.obj_id().map(|id| (id.obj_number, id.gen_number))
}

pub(crate) fn read_links(doc: &Document, page: usize) -> Vec<Link> {
    let mut links = Vec::new();
    for annot in annotations(doc, page) {
        if annot
            .get::<Name<'_>>("Subtype")
            .is_none_or(|s| s.as_ref() != b"Link")
        {
            continue;
        }
        let Some(action) = read_action(doc, &annot) else {
            continue;
        };
        let rects = quad_rects(doc, page, &annot)
            .or_else(|| Some(vec![view_rect(doc, page, annot.get::<PdfRect>("Rect")?)?]));
        if let Some(rects) = rects {
            links.push(Link {
                id: id_of(&annot),
                rects,
                action,
            });
        }
    }
    links
}

pub(crate) fn view_rect(doc: &Document, page: usize, r: PdfRect) -> Option<Rect> {
    let a = doc.to_view(page, Some(r.x0 as f32), Some(r.y0 as f32));
    let b = doc.to_view(page, Some(r.x1 as f32), Some(r.y1 as f32));
    let rect = Rect::around(&[
        (f64::from(a.0?), f64::from(a.1?)),
        (f64::from(b.0?), f64::from(b.1?)),
    ]);
    (!rect.is_empty()).then_some(rect)
}

/// The areas from `/QuadPoints`, unless they stray outside `/Rect`, which the specification says
/// makes them invalid.
fn quad_rects(doc: &Document, page: usize, annot: &Dict<'_>) -> Option<Vec<Rect>> {
    let bounds = annot.get::<PdfRect>("Rect")?;
    let values: Vec<f64> = annot
        .get::<Array<'_>>("QuadPoints")?
        .iter::<f32>()
        .map(f64::from)
        .collect();
    if values.len() < 8 {
        return None;
    }
    let slack = 1.0;
    let mut rects = Vec::new();
    for quad in values.as_chunks::<8>().0 {
        let xs = || quad.iter().step_by(2).copied();
        let ys = || quad.iter().skip(1).step_by(2).copied();
        let rect = PdfRect::new(
            xs().fold(f64::MAX, f64::min),
            ys().fold(f64::MAX, f64::min),
            xs().fold(f64::MIN, f64::max),
            ys().fold(f64::MIN, f64::max),
        );
        if rect.x0 < bounds.x0 - slack
            || rect.x1 > bounds.x1 + slack
            || rect.y0 < bounds.y0 - slack
            || rect.y1 > bounds.y1 + slack
        {
            return None;
        }
        rects.extend(view_rect(doc, page, rect));
    }
    (!rects.is_empty()).then_some(rects)
}

pub(crate) fn read_notes(doc: &Document, page: usize) -> Vec<Note> {
    let string = |annot: &Dict<'_>, key: &str| {
        annot
            .get::<PdfString<'_>>(key)
            .map(|s| strings::decode(s.as_bytes()).replace('\r', "\n"))
            .unwrap_or_default()
    };
    annotations(doc, page)
        .into_iter()
        .filter_map(|annot| {
            let subtype = annot.get::<Name<'_>>("Subtype")?;
            // These show their contents on the page already, or are not notes at all.
            if matches!(
                subtype.as_ref(),
                b"Link" | b"Widget" | b"Popup" | b"FreeText"
            ) {
                return None;
            }
            let text = string(&annot, "Contents");
            if text.trim().is_empty() {
                return None;
            }
            let r = view_rect(doc, page, annot.get::<PdfRect>("Rect")?)?;
            Some(Note {
                id: id_of(&annot),
                author: string(&annot, "T"),
                text,
                rect: [
                    r.x.floor() as i32,
                    r.y.floor() as i32,
                    r.w.ceil() as i32,
                    r.h.ceil() as i32,
                ],
            })
        })
        .collect()
}

/// Finds addresses in the page's text that the document didn't make clickable itself.
pub(crate) fn infer_links(text: &PageText, existing: &[Link]) -> Vec<Link> {
    let search = SearchText::keeping_hyphens(text.text());
    let normalized: Vec<char> = search.normalized().chars().collect();
    let mut links = Vec::new();
    for (range, url) in find_addresses(&normalized) {
        let rects = text.range_rects(search.source_range(range));
        let overlaps = |r: &Rect| {
            let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            existing
                .iter()
                .flat_map(|l| &l.rects)
                .any(|e| e.contains(x, y))
        };
        if !rects.is_empty() && !rects.iter().any(overlaps) {
            links.push(Link {
                id: None,
                rects,
                action: Action::Uri(url),
            });
        }
    }
    links
}

fn find_addresses(text: &[char]) -> Vec<(std::ops::Range<usize>, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        if text[i].is_whitespace() {
            i += 1;
            continue;
        }
        let end = (i..text.len())
            .find(|&j| text[j].is_whitespace())
            .unwrap_or(text.len());
        out.extend(address_in(&text[i..end]).map(|(r, url)| (r.start + i..r.end + i, url)));
        i = end;
    }
    out
}

/// Finds an address inside one whitespace-free word.
fn address_in(word: &[char]) -> Option<(std::ops::Range<usize>, String)> {
    let starts_with = |at: usize, prefix: &str| {
        word.len() - at >= prefix.len()
            && prefix
                .chars()
                .zip(&word[at..])
                .all(|(p, c)| p == c.to_ascii_lowercase())
    };
    let boundary = |at: usize| at == 0 || !word[at - 1].is_alphanumeric();
    let start = (0..word.len()).find(|&i| {
        boundary(i)
            && ["http://", "https://", "mailto:", "www."]
                .iter()
                .any(|p| starts_with(i, p))
    });
    if let Some(start) = start {
        let mut end = (start..word.len())
            .find(|&i| matches!(word[i], '<' | '>' | '"'))
            .unwrap_or(word.len());
        // Punctuation ending a sentence, or a bracket opened before the address, isn't part of it.
        while end > start {
            let c = word[end - 1];
            let closes_own = c == ')' && word[start..end].contains(&'(');
            if c == '/' || closes_own || !is_trailing_punctuation(c) {
                break;
            }
            end -= 1;
        }
        let url: String = word[start..end].iter().collect();
        return Some((start..end, safe_url(&url)?));
    }
    email_in(word)
}

fn is_trailing_punctuation(c: char) -> bool {
    c.is_ascii_punctuation() && !matches!(c, '=' | '+' | '$' | '~' | '|')
        || matches!(c, '“' | '”' | '‘' | '’' | '»' | '。' | '、' | '…')
}

fn email_in(word: &[char]) -> Option<(std::ops::Range<usize>, String)> {
    let at = word.iter().position(|c| *c == '@')?;
    let is_local = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-' | '\'');
    let start = (0..at).rev().take_while(|&i| is_local(word[i])).last()?;
    let start = (start..at).find(|&i| word[i].is_alphabetic())?;
    let mut end = (at + 1..word.len())
        .take_while(|&i| word[i].is_alphanumeric() || matches!(word[i], '.' | '-'))
        .last()?
        + 1;
    while end > at && matches!(word[end - 1], '.' | '-') {
        end -= 1;
    }
    let domain: String = word[at + 1..end].iter().collect();
    let labels: Vec<&str> = domain.split('.').collect();
    let valid = at - start <= 64
        && labels.len() >= 2
        && labels.iter().all(|l| (1..=63).contains(&l.len()))
        && !labels.last()?.chars().all(|c| c.is_ascii_digit());
    let email: String = word[start..end].iter().collect();
    valid.then(|| (start..end, format!("mailto:{email}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(text: &str) -> Vec<String> {
        infer_links(&PageText::for_test(text), &[])
            .into_iter()
            .map(|l| match l.action {
                Action::Uri(url) => url,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn finds_addresses_in_text() {
        assert_eq!(
            urls("See http://a.org/x. Or (www.b.com), mail me@c.net!"),
            ["http://a.org/x", "http://www.b.com", "mailto:me@c.net"]
        );
        assert_eq!(
            urls("https://en.wikipedia.org/wiki/A_(b)"),
            ["https://en.wikipedia.org/wiki/A_(b)"]
        );
        assert!(urls("a@b 1@2.3 foo.bar x@y.12").is_empty());
    }

    #[test]
    fn a_url_broken_after_a_hyphen_is_joined() {
        assert_eq!(urls("http://a.org/foo-\nbar"), ["http://a.org/foo-bar"]);
    }

    #[test]
    fn existing_links_win() {
        let page = PageText::for_test("http://a.org");
        let existing = Link {
            id: None,
            rects: page.range_rects(0..12),
            action: Action::Uri("http://real.org".into()),
        };
        assert!(infer_links(&page, &[existing]).is_empty());
    }
}

//! XMP metadata, ported from pdf.js's `src/core/metadata_parser.js`.

use std::collections::HashMap;

use hayro::hayro_syntax::object::Stream;
use roxmltree::Node;

use crate::document::Document;

/// The document's XMP properties, by their usual names in lower case, such as `dc:title`.
#[derive(Debug, Default)]
pub(crate) struct Metadata(HashMap<String, String>);

impl Metadata {
    pub(crate) fn read(doc: &Document) -> Self {
        let stream = doc.catalog().and_then(|c| c.get::<Stream<'_>>("Metadata"));
        let data = stream.and_then(|s| Some(s.decoded().ok()?.into_owned()));
        data.map_or_else(Self::default, |data| {
            Self::parse(&String::from_utf8_lossy(&data))
        })
    }

    fn parse(xml: &str) -> Self {
        // Some files have junk before the first tag.
        let xml = xml.find('<').map_or("", |at| &xml[at..]);
        let Ok(tree) = roxmltree::Document::parse(xml) else {
            return Self::default();
        };
        let mut out = HashMap::new();
        let descriptions = tree
            .descendants()
            .filter(|n| n.has_tag_name((RDF, "Description")))
            .filter(|n| n.parent().is_some_and(|p| p.has_tag_name((RDF, "RDF"))));
        for description in descriptions {
            for entry in description.children().filter(Node::is_element) {
                out.insert(name(&entry), text(&entry));
            }
            // The short form, which pdf.js doesn't read.
            for attribute in description.attributes() {
                if let Some(prefix) = attribute.namespace().and_then(prefix) {
                    let name = format!("{prefix}:{}", attribute.name().to_ascii_lowercase());
                    out.entry(name)
                        .or_insert_with(|| attribute.value().trim().to_owned());
                }
            }
        }
        Self(out)
    }

    pub(crate) fn get(&self, name: &str) -> Option<String> {
        self.0.get(name).filter(|v| !v.is_empty()).cloned()
    }

    /// The title, unless it's one that Ghostscript made up or garbled.
    pub(crate) fn title(&self) -> Option<String> {
        self.get("dc:title")
            .filter(|t| t != "Untitled" && !t.contains(|c| ('\u{fff0}'..='\u{ffff}').contains(&c)))
    }
}

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

/// Documents can choose their own prefixes, so go by what those stand for.
fn prefix(namespace: &str) -> Option<&'static str> {
    Some(match namespace {
        "http://purl.org/dc/elements/1.1/" => "dc",
        "http://ns.adobe.com/xap/1.0/" => "xmp",
        "http://ns.adobe.com/pdf/1.3/" => "pdf",
        _ => return None,
    })
}

fn name(node: &Node<'_, '_>) -> String {
    let tag = node.tag_name();
    let prefix = tag.namespace().and_then(prefix).unwrap_or_default();
    format!("{prefix}:{}", tag.name().to_ascii_lowercase())
}

fn text(node: &Node<'_, '_>) -> String {
    let all = |node: &Node<'_, '_>| {
        let texts = node.descendants().filter(Node::is_text);
        let text: String = texts.filter_map(|t| t.text()).collect();
        text.trim().to_owned()
    };
    let items: Vec<Node<'_, '_>> = node
        .descendants()
        .filter(|n| n.has_tag_name((RDF, "li")))
        .collect();
    // Several authors or subjects, or one text in several languages.
    let is_list = items
        .first()
        .and_then(Node::parent)
        .is_some_and(|p| !p.has_tag_name((RDF, "Alt")));
    match items.first() {
        None => all(node),
        Some(first) if !is_list => all(first),
        Some(_) => items.iter().map(all).collect::<Vec<_>>().join("\n"),
    }
}

/// Seconds since 1970 of a date such as `2020-05-14T12:30:00+02:00`, or part of one.
pub(crate) fn seconds(date: &str) -> Option<i64> {
    let number = |from: usize, to: usize| date.get(from..to)?.parse::<i64>().ok();
    let part = |mark: u8, at: usize, default: i64| match date.as_bytes().get(at) {
        Some(c) if *c == mark => number(at + 1, at + 3),
        _ => Some(default),
    };
    let year = number(0, 4)?;
    let (month, day) = (part(b'-', 4, 1)?, part(b'-', 7, 1)?);
    let (hour, minute) = (part(b'T', 10, 0)?, part(b':', 13, 0)?);
    let second = part(b':', 16, 0)?;
    let zone = date.get(11..).and_then(|time| {
        let at = time.find(['+', '-'])?;
        let sign = if time[at..].starts_with('-') { -1 } else { 1 };
        let digits: String = time[at + 1..].chars().filter(|c| *c != ':').collect();
        let hours: i64 = digits.get(..2)?.parse().ok()?;
        let minutes: i64 = digits.get(2..4).map_or(Some(0), |m| m.parse().ok())?;
        Some(sign * (hours * 60 + minutes))
    });
    unix_time([year, month, day, hour, minute, second], zone.unwrap_or(0))
}

/// Seconds since 1970 of a year, month, day, hour, minute and second, `zone` minutes east of
/// Greenwich.
pub(crate) fn unix_time(date: [i64; 6], zone: i64) -> Option<i64> {
    let [year, month, day, hour, minute, second] = date;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Count from March, so that the odd day comes at the end of a year.
    let (y, m) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days =
        365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (153 * m + 2) / 5 + day
            - 1
            - 719_468;
    Some(((days * 24 + hour) * 60 + minute - zone) * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_titles_lists_and_attributes() {
        let xml = r#"junk<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF
            xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description
            xmlns:d="http://purl.org/dc/elements/1.1/" xmlns:xap="http://ns.adobe.com/xap/1.0/"
            xap:CreatorTool="Tool">
            <d:title><rdf:Alt><rdf:li>One</rdf:li><rdf:li>Eins</rdf:li></rdf:Alt></d:title>
            <d:creator><rdf:Seq><rdf:li>A</rdf:li><rdf:li>B</rdf:li></rdf:Seq></d:creator>
            </rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let data = Metadata::parse(xml);
        assert_eq!(data.title().as_deref(), Some("One"));
        assert_eq!(data.get("dc:creator").as_deref(), Some("A\nB"));
        assert_eq!(data.get("xmp:creatortool").as_deref(), Some("Tool"));
        assert_eq!(Metadata::parse("<a").title(), None);
    }

    #[test]
    fn dates_become_seconds() {
        assert_eq!(seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds("2000-03-01"), Some(951_868_800));
        assert_eq!(seconds("2020-05-14T12:30:15+02:00"), Some(1_589_452_215));
        assert_eq!(seconds("2020-05-14T12:30:15.25-0330"), Some(1_589_472_015));
        assert_eq!(seconds("yesterday"), None);
        assert_eq!(seconds("2020-13-01"), None);
    }
}

//! Embedded files.

use hayro::hayro_syntax::object::{Dict, Stream, String as PdfString};

use crate::dest::file_name;
use crate::document::Document;
use crate::{strings, tree};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    /// The file name with any directories removed, safe to offer in a save dialog.
    pub name: String,
    pub description: String,
    pub data: Vec<u8>,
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
    tree::walk_names(&root, |key, value| {
        let Some(spec) = value.cast::<Dict<'_>>() else {
            return;
        };
        let stream = spec.get::<Dict<'_>>("EF").and_then(|ef| {
            ["UF", "F", "Unix", "Mac", "DOS"]
                .iter()
                .find_map(|k| ef.get::<Stream<'_>>(k))
        });
        let Some(data) = stream.and_then(|s| s.decoded().ok().map(|d| d.into_owned())) else {
            return;
        };
        let name = file_name(&spec).unwrap_or_else(|| strings::decode(key.as_bytes()));
        out.push(Attachment {
            name: base_name(&name),
            description: spec
                .get::<PdfString<'_>>("Desc")
                .map(|d| strings::decode(d.as_bytes()))
                .unwrap_or_default(),
            data,
        });
    });
    out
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

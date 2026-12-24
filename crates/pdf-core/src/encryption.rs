//! What the parser leaves to us about encrypted files: preparing passwords, and files that
//! encrypt only their attachments.

use std::sync::Arc;

use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::{
    Array, Dict, FromBytes, Name, ObjectIdentifier, String as PdfString,
};
use unicode_normalization::UnicodeNormalization;

use crate::document::Document;

/// Normalises a password as the newest encryption asks (SASLprep), like `sasl_prep.js`.
pub(crate) fn prepare(password: &str) -> String {
    password
        .chars()
        .filter_map(|c| match c {
            '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200b}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}' => Some(' '),
            '\u{ad}'
            | '\u{34f}'
            | '\u{1806}'
            | '\u{180b}'..='\u{180d}'
            | '\u{200c}'
            | '\u{200d}'
            | '\u{2060}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}' => None,
            c => Some(c),
        })
        .nfkc()
        .collect()
}

const KEY: &[u8] = b"/Encrypt";

/// Where the file says `/Encrypt`, but not `/EncryptMetadata`.
fn keys(file: &[u8]) -> impl DoubleEndedIterator<Item = usize> {
    find_all(file, KEY).filter(|at| value(&file[at + KEY.len()..]).is_some())
}

pub(crate) fn find_all<'a>(
    file: &'a [u8],
    needle: &'a [u8],
) -> impl DoubleEndedIterator<Item = usize> + 'a {
    (0..file.len().saturating_sub(needle.len() - 1)).filter(|at| file[*at..].starts_with(needle))
}

pub(crate) fn is_encrypted(file: &[u8]) -> bool {
    keys(file).next_back().is_some()
}

/// The dictionary, array or reference at the start of some bytes, as written.
fn value(bytes: &[u8]) -> Option<&[u8]> {
    let bytes = bytes.trim_ascii_start();
    if bytes.first()?.is_ascii_digit() {
        let end = bytes.iter().take(24).position(|b| *b == b'R')? + 1;
        let is_reference = bytes[..end - 1]
            .iter()
            .all(|b| b.is_ascii_digit() || b.is_ascii_whitespace());
        return is_reference.then_some(&bytes[..end]);
    }
    if !bytes.starts_with(b"[") && !bytes.starts_with(b"<<") {
        return None;
    }
    let (mut depth, mut in_string, mut at) = (0_usize, 0_usize, 0);
    while at < bytes.len() {
        let two = bytes.get(at..at + 2).unwrap_or_default();
        match bytes[at] {
            b'\\' if in_string > 0 => at += 1,
            b'(' => in_string += 1,
            b')' if in_string > 0 => in_string -= 1,
            _ if in_string > 0 => {}
            b'[' => depth += 1,
            b'<' if two == b"<<" => {
                depth += 1;
                at += 1;
            }
            b'>' if two == b">>" => {
                depth = depth.checked_sub(1)?;
                at += 1;
            }
            b']' => depth = depth.checked_sub(1)?,
            // The end of a hexadecimal string, which may touch the end of a dictionary.
            b'<' => at += bytes[at..].iter().position(|b| *b == b'>')?,
            _ => {}
        }
        at += 1;
        if depth == 0 {
            return bytes.get(..at);
        }
    }
    None
}

/// The trailer entries to repeat in an incremental update so that decryption keeps working.
pub(crate) fn trailer_entries(file: &[u8]) -> Vec<u8> {
    let Some(at) = keys(file).next_back() else {
        return Vec::new();
    };
    let mut out = [
        KEY,
        b" ",
        value(&file[at + KEY.len()..]).unwrap_or_default(),
    ]
    .concat();
    if let Some(id) = id_entry(file) {
        out.extend_from_slice(b" /ID ");
        out.extend_from_slice(id);
    }
    out
}

/// The array of identifiers in the trailer, as written.
fn id_entry(file: &[u8]) -> Option<&[u8]> {
    find_all(file, b"/ID")
        .rev()
        .filter_map(|at| value(&file[at + 3..]))
        .find(|v| v.starts_with(b"["))
}

/// The document's identifier, if it has one of the usual length.
pub(crate) fn id(file: &[u8]) -> Option<Vec<u8>> {
    let first = Array::from_bytes(id_entry(file)?)?
        .iter::<PdfString<'_>>()
        .next()?;
    let id = first.as_bytes().to_vec();
    (id.len() == 16).then_some(id)
}

/// The object `/Encrypt` refers to.
fn reference(file: &[u8]) -> Option<ObjectIdentifier> {
    let at = keys(file).next_back()?;
    let text = std::str::from_utf8(value(&file[at + KEY.len()..])?).ok()?;
    let mut words = text.split_ascii_whitespace();
    Some(ObjectIdentifier::new(
        words.next()?.parse().ok()?,
        words.next()?.trim_end_matches('R').parse().ok()?,
    ))
}

/// Opens a file whose encryption covers only its attachments (`/EFOpen`), which can be read
/// without a password.
pub(crate) fn without_attachments(file: &[u8]) -> Option<Pdf> {
    let id = reference(file)?;
    // The parser asks for the password as soon as it sees the key, so read a copy without it.
    let mut copy = file.to_vec();
    for at in keys(file) {
        copy[at..at + KEY.len()].copy_from_slice(b"/Ignored");
    }
    let pdf = Pdf::new(Arc::new(copy)).ok()?;
    let encrypt = pdf.xref().get::<Dict<'_>>(id)?;
    let plain = [&b"StmF"[..], b"StrF"].iter().all(|key| {
        encrypt
            .get::<Name<'_>>(*key)
            .is_none_or(|name| name.as_ref() == b"Identity")
    });
    let filters = encrypt.get::<Dict<'_>>("CF")?;
    let on_demand = filters.keys().any(|name| {
        filters
            .get::<Dict<'_>>(name.as_ref())
            .and_then(|f| f.get::<Name<'_>>("AuthEvent"))
            .is_some_and(|event| event.as_ref() == b"EFOpen")
    });
    (plain && on_demand).then_some(pdf)
}

/// Whether attachments use another filter than the rest of the file.
pub(crate) fn attachments_have_own_filter(doc: &Document) -> bool {
    let Some(encrypt) = reference(doc.bytes()).and_then(|id| doc.object::<Dict<'_>>(id)) else {
        return false;
    };
    let filter = |key: &str| encrypt.get::<Name<'_>>(key).map(|n| n.as_ref().to_vec());
    filter("EFF").is_some_and(|own| Some(own) != filter("StmF"))
}

/// Whether a stream says itself how it's encrypted.
pub(crate) fn names_filter(stream: &Dict<'_>) -> bool {
    let is_crypt = |name: Name<'_>| name.as_ref() == b"Crypt";
    match stream.get::<Array<'_>>("Filter") {
        Some(filters) => filters.iter::<Name<'_>>().any(is_crypt),
        None => stream.get::<Name<'_>>("Filter").is_some_and(is_crypt),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_normalised() {
        assert_eq!(prepare("SªSL\u{ad}prep"), "SaSLprep");
        assert_eq!(prepare("a\u{a0}b"), "a b");
        assert_eq!(prepare("pässwört"), "pässwört");
    }

    #[test]
    fn an_update_repeats_what_decryption_needs() {
        let entries = |file: &[u8]| String::from_utf8(trailer_entries(file)).unwrap();
        assert_eq!(
            entries(b"/EncryptMetadata true << /Encrypt 12 0 R/ID [ (a\\)]) <00>] >>"),
            "/Encrypt 12 0 R /ID [ (a\\)]) <00>]"
        );
        assert_eq!(
            entries(b"<</ID[<4a><4b>]/Encrypt<</O(>>)/CF<</U <aa>>>>>/Size 3>>"),
            "/Encrypt <</O(>>)/CF<</U <aa>>>>> /ID [<4a><4b>]"
        );
        assert_eq!(entries(b"/ID [<4a>]"), "");
    }
}

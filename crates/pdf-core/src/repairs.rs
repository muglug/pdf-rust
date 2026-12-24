//! Repairs to files that say the wrong thing, made in a copy as they are opened.

use std::sync::Arc;

use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::{Dict, Name, ObjectIdentifier};

use crate::update;

/// Chinese fonts by name in GBK, with their usual names. As in `extractDataStructures` of pdf.js's
/// `src/core/evaluator.js`.
const CHINESE_FONTS: [(&[u8], &str); 10] = [
    (b"\xCB\xCE\xCC\xE5", "SimSun"),
    (b"\xBA\xDA\xCC\xE5", "SimHei"),
    (b"\xBF\xAC\xCC\xE5", "SimKai"),
    (b"\xB7\xC2\xCB\xCE", "SimFang"),
    (b"\xBF\xAC\xCC\xE5-GB2312", "SimKai"),
    (b"\xB7\xC2\xCB\xCE-GB2312", "SimFang"),
    (b"\xC1\xA5\xCA\xE9", "SimLi"),
    (b"\xD0\xC2\xCB\xCE", "SimSun"),
    (b"\xB7\xC2\xCB\xCE\xCC\xE5", "SimFang"),
    (b"\xD0\xA1\xB1\xEA\xCB\xCE", "SimSun"),
];

/// Some old programs say that Chinese fonts hold Latin letters. Their text is really in GBK, two
/// bytes to a character. Returns a copy of the file that says so, if there are any such fonts.
pub(crate) fn chinese_fonts(pdf: &Pdf, file: &[u8]) -> Option<Arc<Vec<u8>>> {
    const KEY: &[u8] = b"/BaseFont";
    let mut fonts = Vec::new();
    for at in crate::encryption::find_all(file, KEY) {
        let name = file[at + KEY.len()..].trim_ascii_start();
        // Their names all start with a byte above 127, written as it is or as "#CB".
        let is_candidate = match name {
            [b'/', b'#', b'8'..=b'9' | b'a'..=b'f' | b'A'..=b'F', ..] => true,
            [b'/', first, ..] => *first >= 0x80,
            _ => false,
        };
        if is_candidate
            && let Some(id) = object_around(file, at)
            && let Some(name) = mislabelled(pdf, id)
        {
            fonts.push((id, composite(name)));
        }
    }
    if fonts.is_empty() {
        return None;
    }
    update::append(pdf, file, &fonts).map(Arc::new)
}

/// The object that a position in the file is in.
fn object_around(file: &[u8], at: usize) -> Option<ObjectIdentifier> {
    const NEAR: usize = 8192;
    let before = &file[at.saturating_sub(NEAR)..at];
    let head = before
        .windows(5)
        .rposition(|w| w == b" obj\n" || w == b" obj\r")?;
    let mut words = before[..head]
        .rsplit(|b| b.is_ascii_whitespace())
        .map(|w| std::str::from_utf8(w).ok()?.parse::<u32>().ok());
    let generation = words.next()??;
    let number = words.next()??;
    Some(ObjectIdentifier::new(
        number,
        i32::try_from(generation).ok()?,
    ))
}

/// The usual name of a Chinese font that claims to be a Latin one and isn't in the file.
fn mislabelled(pdf: &Pdf, id: ObjectIdentifier) -> Option<&'static str> {
    let font = pdf.xref().get::<Dict<'_>>(id)?;
    let is = |key: &str, value: &[u8]| {
        font.get::<Name<'_>>(key)
            .is_some_and(|n| n.as_ref() == value)
    };
    let descriptor = font.get::<Dict<'_>>("FontDescriptor").unwrap_or_default();
    let is_embedded = ["FontFile", "FontFile2", "FontFile3"]
        .iter()
        .any(|k| descriptor.contains_key(k));
    if !is("Subtype", b"TrueType") || !is("Encoding", b"WinAnsiEncoding") || is_embedded {
        return None;
    }
    let name = font.get::<Name<'_>>("BaseFont")?;
    let name: Vec<u8> = name
        .iter()
        .filter(|b| **b != b' ')
        .map(|b| if matches!(b, b',' | b'_') { b'-' } else { *b })
        .collect();
    let known = CHINESE_FONTS.iter().find(|(n, _)| *n == name)?;
    Some(known.1)
}

/// A font whose text is in GBK. Latin letters are half as wide as Chinese characters.
fn composite(name: &str) -> Vec<u8> {
    format!(
        "<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding /GBK-EUC-H /DescendantFonts [ \
         << /Type /Font /Subtype /CIDFontType2 /BaseFont /{name} \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (GB1) /Supplement 0 >> \
         /DW 1000 /W [ 1 95 500 814 939 500 7712 7716 500 ] \
         /FontDescriptor << /Type /FontDescriptor /FontName /{name} /Flags 4 \
         /FontBBox [0 -200 1000 1000] /ItalicAngle 0 /Ascent 880 /Descent -120 /CapHeight 880 \
         /StemV 100 >> >> ] >>"
    )
    .into_bytes()
}

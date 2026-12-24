//! PDF text strings, ported from `stringToPDFString` in pdf.js's `src/shared/util.js`.

/// Decodes a PDF text string: UTF-16 or UTF-8 with a byte-order mark, else `PDFDocEncoding`.
pub(crate) fn decode(bytes: &[u8]) -> String {
    let text = match bytes {
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => bytes.iter().map(|&b| pdf_doc_char(b)).collect(),
    };
    strip_language_escapes(&text)
}

fn utf16(bytes: &[u8], read: fn([u8; 2]) -> u16) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| read([pair[0], pair[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Drops `ESC lang ESC` sequences, which mark the language of the text that follows.
fn strip_language_escapes(text: &str) -> String {
    if !text.contains('\u{1b}') {
        return text.to_owned();
    }
    text.split('\u{1b}').step_by(2).collect()
}

fn pdf_doc_char(byte: u8) -> char {
    const LOW: [char; 8] = ['˘', 'ˇ', 'ˆ', '˙', '˝', '˛', '˚', '˜'];
    const HIGH: [char; 31] = [
        '•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“', '”', '‘', '’', '‚',
        '™', 'ﬁ', 'ﬂ', 'Ł', 'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł', 'œ', 'š', 'ž',
    ];
    match byte {
        // Officially '˙', but pdf.js and real files treat it as the language escape.
        0x1B => '\u{1b}',
        0x18..=0x1F => LOW[usize::from(byte - 0x18)],
        0x80..=0x9E => HIGH[usize::from(byte - 0x80)],
        0xA0 => '€',
        _ => char::from(byte),
    }
}

/// Windows code page 1252 from 0x80 to 0x9F, with NUL for the unused codes.
#[rustfmt::skip]
pub(crate) const WINDOWS_1252: [char; 32] = [
    '€', '\0', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\0', 'Ž', '\0',
    '\0', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\0', 'ž', 'Ÿ',
];

/// The code of a character in Windows code page 1252 (`WinAnsiEncoding`).
pub(crate) fn windows_1252(c: char) -> Option<u8> {
    match u32::from(c) {
        code @ (0x20..=0x7E | 0xA0..=0xFF) => u8::try_from(code).ok(),
        0 => None,
        _ => Some(0x80 + WINDOWS_1252.iter().position(|w| *w == c)? as u8),
    }
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn decodes_each_encoding() {
        assert_eq!(decode(b"plain"), "plain");
        assert_eq!(decode(b"\x8Dquoted\x8E \xA0"), "“quoted” €");
        assert_eq!(decode(b"\xFE\xFF\x00H\x00i"), "Hi");
        assert_eq!(decode(b"\xFF\xFEH\x00i\x00"), "Hi");
        assert_eq!(decode("\u{feff}é".as_bytes()), "é");
    }

    #[test]
    fn drops_language_escapes() {
        assert_eq!(decode(b"\x1Ben\x1BHello"), "Hello");
    }
}

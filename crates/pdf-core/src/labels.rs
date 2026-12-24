//! Page labels, ported from `Catalog.#readPageLabels` in pdf.js's `src/core/catalog.js`.

use std::collections::BTreeMap;

use hayro::hayro_syntax::object::{Dict, Name, String as PdfString};

use crate::{strings, tree};

struct Range {
    style: Option<u8>,
    prefix: String,
    start: u32,
}

/// The label of every page, or `None` when the document has none or they are malformed.
pub(crate) fn read(catalog: &Dict<'_>, pages: usize) -> Option<Vec<String>> {
    let root = catalog.get::<Dict<'_>>("PageLabels")?;
    let mut ranges = BTreeMap::new();
    let mut valid = true;
    tree::walk_numbers(&root, |index, value| {
        let range = value.cast::<Dict<'_>>().map(|dict| Range {
            style: dict
                .get::<Name<'_>>("S")
                .and_then(|s| s.as_ref().first().copied()),
            prefix: dict
                .get::<PdfString<'_>>("P")
                .map(|p| strings::decode(p.as_bytes()))
                .unwrap_or_default(),
            start: dict.get::<u32>("St").unwrap_or(1).max(1),
        });
        match (usize::try_from(index), range) {
            (Ok(index), Some(range)) => {
                ranges.insert(index, range);
            }
            _ => valid = false,
        }
    });
    if !valid || ranges.is_empty() {
        return None;
    }

    let labels = (0..pages)
        .map(|page| match ranges.range(..=page).next_back() {
            Some((first, range)) => {
                let number = range.start.saturating_add((page - first) as u32);
                format!("{}{}", range.prefix, format_number(range.style, number))
            }
            None => String::new(),
        })
        .collect();
    Some(labels)
}

fn format_number(style: Option<u8>, number: u32) -> String {
    match style {
        Some(b'D') => number.to_string(),
        Some(b'R') => roman(number),
        Some(b'r') => roman(number).to_lowercase(),
        Some(base @ (b'A' | b'a')) => {
            let index = number - 1;
            let letter = char::from(base + (index % 26) as u8);
            // Capped: a hostile `/St` would otherwise ask for gigabytes of letters.
            let count = (index / 26 + 1).min(64) as usize;
            std::iter::repeat_n(letter, count).collect()
        }
        _ => String::new(),
    }
}

fn roman(mut number: u32) -> String {
    const DIGITS: [(u32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    if number > 100_000 {
        return number.to_string();
    }
    let mut out = String::new();
    for (value, digit) in DIGITS {
        while number >= value {
            out.push_str(digit);
            number -= value;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::format_number;

    #[test]
    fn formats_every_style() {
        assert_eq!(format_number(Some(b'D'), 12), "12");
        assert_eq!(format_number(Some(b'R'), 1994), "MCMXCIV");
        assert_eq!(format_number(Some(b'r'), 4), "iv");
        assert_eq!(format_number(Some(b'A'), 26), "Z");
        assert_eq!(format_number(Some(b'a'), 28), "bb");
        assert_eq!(format_number(None, 3), "");
    }
}

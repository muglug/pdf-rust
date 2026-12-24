//! Incremental updates: changes to a file appended to it, leaving what is there as it was.

use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::ObjectIdentifier;

use crate::encryption;

/// A copy of a file in which some objects are replaced.
pub(crate) fn append(
    pdf: &Pdf,
    file: &[u8],
    objects: &[(ObjectIdentifier, Vec<u8>)],
) -> Option<Vec<u8>> {
    let previous = last_startxref(file)?;
    let mut out = file.to_vec();
    out.push(b'\n');
    let mut table = String::from("xref\n");
    let mut size = pdf.len();
    for (id, object) in objects {
        let (number, generation) = (id.obj_number, id.gen_number);
        table += &format!("{number} 1\n{:010} {generation:05} n \n", out.len());
        size = size.max(number as usize);
        out.extend_from_slice(format!("{number} {generation} obj\n").as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    let root = pdf.xref().root_id();
    table += &format!(
        "trailer\n<< /Size {} /Root {} {} R /Prev {previous} ",
        size + 1,
        root.obj_number,
        root.gen_number,
    );
    out.extend_from_slice(table.as_bytes());
    out.extend_from_slice(&encryption::trailer_entries(file));
    out.extend_from_slice(format!(">>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    Some(out)
}

fn last_startxref(file: &[u8]) -> Option<usize> {
    let key = b"startxref";
    let at = file.windows(key.len()).rposition(|w| w == key)?;
    let digits: String = file[at + key.len()..]
        .iter()
        .skip_while(|b| b.is_ascii_whitespace())
        .take_while(|b| b.is_ascii_digit())
        .map(|b| char::from(*b))
        .collect();
    digits.parse().ok()
}

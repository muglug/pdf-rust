//! Counts matches on each page, to compare with pdf.js: `find FILE PHRASE...`. Prints a line for
//! each phrase and combination of options (c: match case, d: match diacritics, w: whole words).

use pdf_core::{Document, SearchOptions, SearchText, Session};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let bytes = std::fs::read(args.next().ok_or("which file?")?)?;
    let doc = Document::open(bytes, None)?;
    let session = Session::new(&doc);
    let pages: Vec<SearchText> = (0..doc.page_count())
        .map(|p| SearchText::new(session.text(p).as_ref().map_or("", |t| t.text())))
        .collect();
    for phrase in args {
        for bits in 0..8 {
            let options = SearchOptions {
                match_case: bits & 1 != 0,
                match_diacritics: bits & 2 != 0,
                entire_word: bits & 4 != 0,
            };
            let counts: Vec<_> = pages
                .iter()
                .map(|p| p.find(&phrase, options).len().to_string())
                .collect();
            println!("{phrase}\t{bits}\t{}", counts.join(","));
        }
    }
    Ok(())
}

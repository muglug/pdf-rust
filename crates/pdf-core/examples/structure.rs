//! Prints the structure of the first pages of tagged PDFs, one element or run of text per line.
//!
//! `cargo run --release -p pdf-core --example structure -- [--out DIR] FILE.pdf...`
//!
//! With `--out`, writes `DIR/<name>.structure` for each file instead.

use std::fmt::Write as _;
use std::path::Path;

use pdf_core::{Child, Document, PageText, Session};

const PAGES: usize = 5;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut out_dir = None;
    if args.first().is_some_and(|a| a == "--out") {
        out_dir = Some(args.remove(1));
        args.remove(0);
    }
    for file in args {
        let bytes = std::fs::read(&file).expect("read the file");
        let doc = match Document::open(bytes, None) {
            Ok(doc) => doc,
            Err(e) => {
                eprintln!("{file}: {e}");
                continue;
            }
        };
        let session = Session::new(&doc);
        let mut out = String::new();
        for page in 0..doc.page_count().min(PAGES) {
            let _ = writeln!(out, "page {}", page + 1);
            let text = session.text(page).unwrap_or_default();
            if let Some(structure) = doc.structure(page, &text) {
                show(&structure.children, &text, 1, &mut out);
            }
        }
        match &out_dir {
            Some(dir) => {
                let name = Path::new(&file).file_name().expect("a file name");
                let name = format!("{}.structure", name.to_string_lossy());
                std::fs::write(Path::new(dir).join(name), out).expect("write the result");
            }
            None => print!("{file}\n{out}"),
        }
    }
}

fn show(children: &[Child], text: &PageText, depth: usize, out: &mut String) {
    let indent = "  ".repeat(depth);
    for child in children {
        match child {
            Child::Text(ranges) => {
                let _ = writeln!(out, "{indent}{:?}", text.prose(ranges));
            }
            Child::Annotation((number, _)) => {
                let _ = writeln!(out, "{indent}annotation {number}");
            }
            Child::Element(element) => {
                let _ = write!(out, "{indent}{}", element.role);
                if let Some(lang) = &element.lang {
                    let _ = write!(out, " lang={lang}");
                }
                if let Some(alt) = &element.alt {
                    let _ = write!(out, " alt={alt:?}");
                }
                let table = &element.table;
                if table.row_span > 1 || table.column_span > 1 {
                    let _ = write!(out, " span={}x{}", table.row_span, table.column_span);
                }
                if !table.headers.is_empty() {
                    let _ = write!(out, " headers={:?}", table.headers);
                }
                out.push('\n');
                show(&element.children, text, depth + 1, out);
            }
        }
    }
}

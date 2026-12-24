//! Reads the structure of tagged documents from pdf.js's tests.

use pdf_core::{Child, Document, PageText, Session};

/// The structure of a page on one line, as `Role(children)`.
fn structure(name: &str, page: usize) -> String {
    let path = format!("{}/../../test/pdfs/{name}", env!("CARGO_MANIFEST_DIR"));
    let doc = Document::open(std::fs::read(path).unwrap(), None).unwrap();
    let text = Session::new(&doc).text(page).unwrap();
    let structure = doc.structure(page, &text).expect("a tagged page");
    show(&structure.children, &text)
}

fn show(children: &[Child], text: &PageText) -> String {
    let children = children.iter().map(|child| match child {
        Child::Text(ranges) => format!("{:?}", text.prose(ranges)),
        Child::Annotation((number, _)) => format!("#{number}"),
        Child::Element(e) => {
            let alt = e.alt.as_ref().map(|alt| format!("[{alt}]"));
            let inside = show(&e.children, text);
            format!("{}{}({inside})", e.role, alt.unwrap_or_default())
        }
    });
    children.collect::<Vec<_>>().join(" ")
}

#[test]
fn text_in_nested_content_streams_keeps_its_place() {
    let name = "structure_form_xobject_mcid.pdf";
    assert_eq!(structure(name, 0), r#"Document(P("Hello") H1("World"))"#);
    assert_eq!(structure(name, 1), r#"Document(H1[Page two]("Page two"))"#);
}

#[test]
fn works_without_a_parent_tree() {
    let name = "structure_no_parent_tree.pdf";
    assert_eq!(
        structure(name, 0),
        r#"Document(P("Hello") Table(TR(TD("Cell") TD())) P("Continued"))"#
    );
    assert_eq!(
        structure(name, 1),
        r#"Document(P("here") H1("Title") Link(#20 "Link"))"#
    );
}

#[test]
fn formulas_get_a_description() {
    let page = structure("bug2025674.pdf", 0);
    assert!(
        page.contains("Formula[a squared + b squared = c squared]"),
        "{page}"
    );
}

/// Tens of thousands of links, each to be found in the parent tree.
#[test]
fn a_page_full_of_links_is_quick_to_read() {
    let started = std::time::Instant::now();
    let path = "../../test/pdfs/bug1978317.pdf";
    let doc = Document::open(std::fs::read(path).unwrap(), None).unwrap();
    doc.structure(0, &PageText::default());
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
}

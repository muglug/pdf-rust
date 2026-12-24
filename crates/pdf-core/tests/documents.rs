//! What applies to a whole document: destinations, the outline, layers, attachments and metadata.
//! Uses pdf.js's test files, and made-up ones where it has none.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use pdf_core::{
    Action, DestKind, Destination, Document, LayerChange, OutlineItem, PageLayout, Rotation,
    Session, SetLayers,
};

fn open(name: &str) -> Document {
    let path = format!("{}/../../test/pdfs/{name}", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{name}: {e}"));
    Document::open(bytes, None).unwrap()
}

/// A document of two pages. Object 1 is the catalog, 2 the pages, 3 and 4 the two pages, 5 the
/// contents of both, and the rest start at 10.
fn made(catalog: &str, page: &str, contents: &str, objects: &[&str]) -> Document {
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    let mut add = |number: usize, object: &str| {
        offsets.push((number, out.len()));
        let _ = write!(out, "{number} 0 obj\n{object}\nendobj\n");
    };
    add(1, &format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"));
    add(2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>");
    let one =
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 5 0 R {page} >>");
    add(3, &one);
    add(4, &one);
    add(
        5,
        &format!(
            "<< /Length {} >>\nstream\n{contents}\nendstream",
            contents.len()
        ),
    );
    for (i, object) in objects.iter().enumerate() {
        add(10 + i, object);
    }
    let xref = out.len();
    out += "xref\n0 1\n0000000000 65535 f \n";
    for (number, offset) in offsets {
        let _ = write!(out, "{number} 1\n{offset:010} 00000 n \n");
    }
    let _ = write!(
        out,
        "trailer\n<< /Size 100000 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    );
    Document::open(out.into_bytes(), None).unwrap()
}

/// The actions of links with these entries, all on the first page.
fn actions(catalog: &str, links: &[&str], objects: &[&str]) -> Vec<Option<Action>> {
    let annotation =
        |entries: &&str| format!("<< /Type /Annot /Subtype /Link /Rect [0 0 10 10] {entries} >>");
    links
        .iter()
        .map(|link| {
            let page = format!("/Annots [{}]", annotation(link));
            let doc = made(catalog, &page, "", objects);
            doc.links(0).pop().map(|l| l.action)
        })
        .collect()
}

fn point(page: usize, x: f32, y: f32) -> Option<Action> {
    let (x, y, zoom) = (Some(x), Some(y), None);
    let kind = DestKind::Point { x, y, zoom };
    Some(Action::GoTo(Destination { page, kind }))
}

#[test]
fn links_lead_where_they_say() {
    let names = "/Names << /Dests << /Names [(\\215a) [4 0 R /XYZ 5 290 null]] >> >>
        /Dests << /old [3 0 R /XYZ 1 299 null] >>";
    let got = actions(
        names,
        &[
            // The same name in PDFDocEncoding and in UTF-16.
            "/Dest (\\215a)",
            "/Dest <FEFF201C0061>",
            "/A << /S /GoTo /D /old >>",
            "/Dest << /S /URI /URI (http://a.org) >>",
            // Additional actions count only when there is nothing else.
            "/Dest /old /AA << /D << /S /URI /URI (http://a.org) >> >>",
            "/AA << /U << /S /URI /URI (http://a.org) >> >>",
            "/A << /S /GoToR /F (http://a.org/b.pdf#x) /D (Chapter 2) >>",
            "/A << /S /GoToR /F (http://a.org/b.pdf) /D [4 /Fit] >>",
            "/A << /S /GoToE /T << /R /C /N (one.txt) >> >>",
        ],
        &[],
    );
    let uri = |url: &str| Some(Action::Uri(url.into()));
    assert_eq!(
        got,
        [
            point(1, 5.0, 10.0),
            point(1, 5.0, 10.0),
            point(0, 1.0, 1.0),
            uri("http://a.org"),
            point(0, 1.0, 1.0),
            uri("http://a.org"),
            uri("http://a.org/b.pdf#Chapter%202"),
            uri("http://a.org/b.pdf#page=5"),
            Some(Action::Attachment("one.txt".into())),
        ]
    );
}

#[test]
fn a_link_to_a_width_can_keep_the_height() {
    let kind = |dest: &str| match actions("", &[dest], &[]).pop().flatten() {
        Some(Action::GoTo(to)) => to.kind,
        other => panic!("{other:?}"),
    };
    assert_eq!(kind("/Dest [3 0 R /FitH null]"), DestKind::WidthHere);
    assert_eq!(kind("/Dest [3 0 R /FitH]"), DestKind::Width { y: None });
    assert_eq!(kind("/Dest [3 0 R /FitH -5]"), DestKind::Width { y: None });
    assert_eq!(
        kind("/Dest [3 0 R /FitH 200]"),
        DestKind::Width { y: Some(100.0) }
    );
}

#[test]
fn links_can_switch_layers() {
    let state = |entries: &str| {
        actions("", &[&format!("/A << /S /SetOCGState {entries} >>")], &[])
            .pop()
            .flatten()
    };
    let changes = vec![
        (LayerChange::Hide, (10, 0)),
        (LayerChange::Hide, (11, 0)),
        (LayerChange::Toggle, (12, 0)),
    ];
    assert_eq!(
        state("/State [/OFF 10 0 R 11 0 R /Toggle 12 0 R] /PreserveRB false"),
        Some(Action::SetLayers(SetLayers {
            changes,
            keep_radio_groups: false
        }))
    );
    assert_eq!(state("/State [/Maybe 10 0 R]"), None);
}

#[test]
fn an_element_of_the_structure_can_be_a_destination() {
    let objects = [
        "<< /S /Sect /P 11 0 R /K [12 0 R] >>",
        "<< /S /Document /K [10 0 R] >>",
        "<< /S /P /P 10 0 R /Pg 4 0 R /K 0 /A << /O /Layout /BBox [20 100 90 250] >> >>",
    ];
    let whole_page = DestKind::Point {
        x: None,
        y: None,
        zoom: None,
    };
    let section = Action::GoTo(Destination {
        page: 1,
        kind: whole_page,
    });
    assert_eq!(
        actions("", &["/SE 10 0 R", "/SE 12 0 R"], &objects),
        [Some(section), point(1, 20.0, 50.0)]
    );
    // One of pdf.js's own, for good measure.
    let outline = open("outlines_se.pdf").outline();
    let pages: Vec<_> = outline[0].children.iter().map(|i| &i.action).collect();
    assert!(
        matches!(pages[..], [Some(Action::GoTo(a)), Some(Action::GoTo(b))] if (a.page, b.page) == (0, 1)),
        "{pages:?}"
    );
}

/// Looking each name up by going through all of them took 13 seconds for this many.
#[test]
fn many_named_destinations_are_quick_to_find() {
    const COUNT: usize = 10_000;
    let mut names = String::new();
    let mut objects = vec![format!("<< /First 11 0 R /Last {} 0 R >>", 10 + COUNT)];
    for i in 0..COUNT {
        let _ = write!(names, "(n{i:05}) [4 0 R /XYZ 0 {} null] ", i % 300);
        let next = if i + 1 < COUNT {
            format!("/Next {} 0 R", 12 + i)
        } else {
            String::new()
        };
        objects.push(format!("<< /Title (Item {i}) /Dest (n{i:05}) {next} >>"));
    }
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    let catalog = format!("/Outlines 10 0 R /Names << /Dests << /Names [{names}] >> >>");
    let doc = made(&catalog, "", "", &objects);
    let started = Instant::now();
    let outline = doc.outline();
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(outline.len(), COUNT);
    assert_eq!(outline[299].action, point(1, 0.0, 1.0));
}

#[test]
fn outline_items_without_a_title_can_still_be_seen() {
    let doc = made(
        "/Outlines << /First 10 0 R >>",
        "",
        "",
        &["<< /Next 11 0 R >>", "<< /Title (a\\tb) >>"],
    );
    let titles =
        |items: &[OutlineItem]| -> Vec<String> { items.iter().map(|i| i.title.clone()).collect() };
    assert_eq!(titles(&doc.outline()), ["–", "a b"]);
}

const LAYERS: &str = "/OCProperties << /OCGs [10 0 R 11 0 R 12 0 R 13 0 R]
    /D << /Order [10 0 R 11 0 R 12 0 R] /RBGroups [[10 0 R 11 0 R]] /OFF [11 0 R] >> >>";

fn layered() -> Document {
    // Each layer draws a black square of its own.
    let square = |i: usize| format!("/OC /L{i} BDC {} 0 10 10 re f EMC ", i * 20);
    let contents: String = (0..4).map(square).collect();
    let resources =
        "/Resources << /Properties << /L0 10 0 R /L1 11 0 R /L2 12 0 R /L3 13 0 R >> >>";
    made(
        LAYERS,
        resources,
        &contents,
        &[
            "<< /Type /OCG /Name (On) >>",
            "<< /Type /OCG /Name (Off) >>",
            "<< /Type /OCG /Name (Paper) /Usage << /View << /ViewState /OFF >> >> >>",
            "<< /Type /OCG /Name (Screen) /Usage << /Print << /PrintState /OFF >> >> >>",
        ],
    )
}

/// Which layers' squares show on the first page.
fn squares(doc: &Document) -> Vec<usize> {
    let image = Session::new(doc)
        .render(0, 1.0, Rotation::None, None)
        .unwrap();
    let dark = |x: usize| image.rgba[(295 * 200 + x) * 4] < 128;
    (0..4).filter(|i| dark(i * 20 + 5)).collect()
}

#[test]
fn layers_say_where_they_show() {
    let doc = layered();
    let shown: Vec<bool> = doc.layers().iter().map(|l| l.visible).collect();
    assert_eq!(shown, [true, false, false]);
    assert_eq!(doc.visible_layers(), HashSet::from([(10, 0), (13, 0)]));
    assert_eq!(doc.radio_groups(), [[(10, 0), (11, 0)]]);
    // The renderer doesn't know of layers that aren't for the screen.
    let visible = doc.visible_layers();
    assert!(!doc.draws_layers(&visible));
    let drawn = doc.with_layers(&visible).unwrap();
    assert!(drawn.draws_layers(&visible));
    assert_eq!(squares(&drawn), [0, 3]);
}

#[test]
fn printing_follows_the_layers_that_were_switched() {
    let doc = layered();
    let mut showing = doc.visible_layers();
    let printed = |showing: &HashSet<_>, switched: &[(u32, i32)]| {
        let switched = switched.iter().copied().collect();
        let layers = doc.printed_layers(showing, &switched);
        let copy = Document::open(doc.printable(&layers), None).unwrap();
        assert_eq!(copy.page_count(), 2);
        squares(&copy)
    };
    assert_eq!(printed(&showing, &[]), [0, 2]);
    showing.remove(&(10, 0));
    showing.insert((11, 0));
    assert_eq!(printed(&showing, &[(10, 0), (11, 0), (13, 0)]), [1, 2, 3]);
}

#[test]
fn a_file_can_be_attached_to_a_spot_on_a_page() {
    let doc = open("annotation-fileattachment.pdf");
    assert!(doc.attachments().is_empty());
    let files = doc.page_attachments(0);
    assert_eq!(files[0].file.name, "Test.txt");
    assert_eq!(
        files[0].file.data.as_ref().unwrap().as_slice(),
        b"Test attachment"
    );
    assert!(!files[0].rect.is_empty());
}

#[test]
fn text_off_the_page_is_left_out() {
    let font =
        "/Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >>";
    let contents = "BT /F 10 Tf 20 100 Td (seen) Tj 0 500 Td (above) Tj ET
        BT /F 10 Tf -90 50 Td (left) Tj 285 0 Td (edge) Tj ET";
    let doc = made("", font, contents, &[]);
    let text = Session::new(&doc).text(0).unwrap();
    // The last word starts on the page and runs off it.
    assert_eq!(text.text(), "seen\ne");
    let text = Session::new(&open("issue16316.pdf")).text(0).unwrap();
    assert!(text.text().chars().count() < 30, "{:?}", text.text());
}

#[test]
fn chinese_fonts_that_claim_to_be_latin_are_read_as_chinese() {
    let text = |name: &str| Session::new(&open(name)).text(0).unwrap().text().to_owned();
    // Here each character is followed by a space that the next one covers.
    assert!(text("XiaoBiaoSong.pdf").contains("关于红军作战的原则"));
    assert!(text("SimFang-variant.pdf").contains("联"));
}

#[test]
fn describes_itself_with_its_metadata() {
    let info = open("bug1997343.pdf").info();
    assert_eq!(info.title.as_deref(), Some("A Two Column Example"));
    let info = open("tracemonkey.pdf").info();
    assert_eq!((info.title, info.created.is_some()), (None, true));
}

#[test]
fn only_some_documents_ask_to_be_printed() {
    assert!(open("autoprint.pdf").initial_view().print);
    assert!(open("autoprint_will_print.pdf").initial_view().print);
    assert!(!open("tracemonkey.pdf").initial_view().print);
}

#[test]
fn a_document_is_known_again() {
    let print = |name: &str| open(name).fingerprint();
    assert_eq!(print("tracemonkey.pdf"), print("tracemonkey.pdf"));
    assert_ne!(print("tracemonkey.pdf"), print("basicapi.pdf"));
    assert_eq!(print("tracemonkey.pdf").len(), 32);
    let layout = open("TAMReview.pdf").initial_view().layout;
    assert_eq!(layout, Some(PageLayout::SinglePage));
}

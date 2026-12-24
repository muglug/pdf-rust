//! Opens every password-protected document among pdf.js's test files.

use std::collections::HashSet;

use pdf_core::{Document, OpenError, Rotation, Session};

fn read(name: &str) -> Vec<u8> {
    let path = format!("{}/../../test/pdfs/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(path).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn error(name: &str, password: Option<&str>) -> Option<OpenError> {
    Document::open(read(name), password).err()
}

#[test]
fn asks_for_a_password_and_takes_the_right_one() {
    for (name, password) in [
        ("issue15893_reduced.pdf", "test"),
        ("issue3371.pdf", "ELXRTQWS"),
        ("issue6010_1.pdf", "abc"),
        ("issue6010_2.pdf", "æøå"),
        ("bug1782186.pdf", "Hello"),
        ("issue21579.pdf", "pässwört"),
        // The owner's password works too, and this one has to be normalised first.
        ("saslprep-r6.pdf", "SªSL\u{ad}prep"),
        ("pr6531_1.pdf", "asdfasdf"),
        ("encrypted-attachment.pdf", "000000"),
        ("print_protection.pdf", "1234"),
    ] {
        assert_eq!(error(name, None), Some(OpenError::PasswordNeeded), "{name}");
        assert_eq!(
            error(name, Some("wrong")),
            Some(OpenError::WrongPassword),
            "{name}"
        );
        let doc =
            Document::open(read(name), Some(password)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(doc.is_encrypted() && !doc.attachments_locked(), "{name}");
        let drawn = Session::new(&doc)
            .render(0, 1.0, Rotation::None, None)
            .unwrap();
        assert!(drawn.rgba.iter().any(|v| *v != 255), "{name} is blank");
        // What is sent to the printer looks the same, and needs no password.
        let layers = doc.printed_layers(&doc.visible_layers(), &HashSet::new());
        let plain = Document::open(doc.printable(&layers), None).unwrap();
        let printed = Session::new(&plain)
            .render(0, 1.0, Rotation::None, None)
            .unwrap();
        assert!(
            !plain.is_encrypted() && printed.rgba == drawn.rgba,
            "{name}"
        );
    }
}

#[test]
fn attachments_are_decrypted() {
    let doc = Document::open(read("encrypted-attachment.pdf"), Some("000000")).unwrap();
    let files = doc.attachments();
    let data = files[0].data.clone().unwrap();
    assert_eq!(files[0].name, "attachment.pdf");
    assert_eq!(Document::open(data, None).unwrap().page_count(), 1);
}

/// Only the attachment is encrypted, so only it should need the password.
#[test]
fn a_document_with_only_its_attachments_encrypted_opens_without_a_password() {
    let bytes = read("auth-event-ef-open.pdf");
    let doc = Document::open(bytes.clone(), None).unwrap();
    assert!(doc.attachments_locked() && doc.is_encrypted());
    assert_eq!(doc.bytes(), bytes);
    assert!(!Session::new(&doc).text(0).unwrap().is_empty());
    let files = doc.attachments();
    assert_eq!(
        (files[0].name.as_str(), &files[0].data),
        ("attachment.pdf", &None)
    );

    let wrong = Document::open(bytes.clone(), Some("incorrect-password"));
    assert_eq!(wrong.err(), Some(OpenError::WrongPassword));
    let doc = Document::open(bytes, Some("000000")).unwrap();
    let data = doc.attachments()[0].data.clone().unwrap();
    assert_eq!(Document::open(data, None).unwrap().page_count(), 1);
}

#[test]
fn layers_can_be_switched_in_encrypted_documents() {
    for (name, password) in [
        ("bug1782186.pdf", Some("Hello")),
        ("issue17069.pdf", None),
        ("issue19484_1.pdf", None),
        ("issue19484_2.pdf", None),
    ] {
        let doc = Document::open(read(name), password).unwrap();
        let changed = doc
            .with_layers(&doc.visible_layers())
            .unwrap_or_else(|| panic!("{name}"));
        let text = |doc: &Document| Session::new(doc).text(0).unwrap();
        assert_eq!(text(&changed).is_empty(), text(&doc).is_empty(), "{name}");
    }
}

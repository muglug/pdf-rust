use pdf_core::{Document, OpenError, PageColors, Region, Rotation, Session, Shot};

use crate::{Reply, Request, Server};

fn pdf(name: &str) -> Vec<u8> {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../test/pdfs/");
    std::fs::read(format!("{folder}{name}")).unwrap()
}

fn ask(server: &mut Server, request: &Request<'_>) -> Reply {
    Reply::read(server.answer(&request.write())).unwrap()
}

fn open<'a>(file: &'a [u8], password: &'a str) -> Request<'a> {
    Request::Open {
        file,
        password,
        as_is: false,
    }
}

const SHOT: Shot = Shot {
    page: 1,
    scale: 0.5,
    rotation: Rotation::Quarter,
    region: None,
    colors: None,
};

#[test]
fn requests_come_out_as_they_went_in() {
    let shot = Shot {
        region: Some(Region {
            x: 70_000,
            y: 5,
            width: 300,
            height: 2,
        }),
        colors: Some(PageColors {
            text: [1, 2, 3],
            background: [4, 5, 6],
        }),
        ..SHOT
    };
    for request in [
        open(b"%PDF", "geheim\u{e9}"),
        open(b"", ""),
        Request::Draw(SHOT),
        Request::Draw(shot),
        Request::Try(3),
        Request::Text(70_000),
    ] {
        let bytes = request.write();
        assert_eq!(Request::read(&bytes).as_ref(), Some(&request));
        if !matches!(request, Request::Open { .. }) {
            assert_eq!(Request::read(&bytes[..bytes.len() - 1]), None);
        }
    }
    assert_eq!(Request::read(&[]), None);
}

#[test]
fn draws_and_reads_as_the_engine_does() {
    let file = pdf("tracemonkey.pdf");
    let doc = Document::open(file.clone(), None).unwrap();
    let session = Session::new(&doc);
    let mut server = Server::default();
    assert!(matches!(
        ask(&mut server, &Request::Draw(SHOT)),
        Reply::Refused
    ));
    assert!(matches!(ask(&mut server, &open(&file, "")), Reply::Done));
    let Reply::Drawn(Some(drawn)) = ask(&mut server, &Request::Draw(SHOT)) else {
        panic!("not drawn");
    };
    let expected = session.draw(&SHOT).unwrap();
    assert_eq!(
        (drawn.width, drawn.height),
        (expected.width, expected.height)
    );
    assert!(drawn.rgba == expected.rgba);
    let Reply::Text(text) = ask(&mut server, &Request::Text(1)) else {
        panic!("not read");
    };
    assert_eq!(text, session.text(1).unwrap().text());
    assert!(matches!(ask(&mut server, &Request::Try(1)), Reply::Done));
    let beyond = Shot { page: 99, ..SHOT };
    assert!(matches!(
        ask(&mut server, &Request::Draw(beyond)),
        Reply::Drawn(None)
    ));
}

#[test]
fn says_why_a_file_cannot_be_opened() {
    let mut server = Server::default();
    let locked = pdf("issue6010_1.pdf");
    assert!(matches!(
        ask(&mut server, &open(&locked, "")),
        Reply::NotOpened(OpenError::PasswordNeeded)
    ));
    assert!(matches!(
        ask(&mut server, &open(&locked, "no")),
        Reply::NotOpened(OpenError::WrongPassword)
    ));
    assert!(matches!(
        ask(&mut server, &open(&locked, "abc")),
        Reply::Done
    ));
    let mut server = Server::default();
    assert!(matches!(
        ask(&mut server, &open(b"nonsense", "")),
        Reply::NotOpened(OpenError::Invalid)
    ));
}

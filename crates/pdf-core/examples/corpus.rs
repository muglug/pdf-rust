//! Runs every PDF in a directory through the engine and reports what fails.
//!
//! `cargo run --release -p pdf-core --example corpus -- test/pdfs [--out OUT_DIR]`
//!
//! With `--out`, writes the text of each file's first pages to `OUT_DIR/<name>.txt` and an image
//! of its first page to `OUT_DIR/<name>.pdf.ppm`, to compare with another renderer's.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use pdf_core::{Document, OpenError, Rotation, SearchOptions, SearchText, Session};

const PAGES: usize = 3;
const SLOW: Duration = Duration::from_secs(5);
/// Files still running after this long are reported as stuck.
const DEADLINE: Duration = Duration::from_secs(50);

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("a directory of PDFs");
    let out_dir = (args.next().as_deref() == Some("--out"))
        .then(|| PathBuf::from(args.next().expect("an output directory")));
    if let Some(dir) = &out_dir {
        std::fs::create_dir_all(dir).expect("create the output directory");
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("read the directory")
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "pdf"))
        .collect();
    files.sort();

    std::panic::set_hook(Box::new(|_| {}));
    let files: Arc<[PathBuf]> = files.into();
    let next = Arc::new(AtomicUsize::new(0));
    let (send, receive) = mpsc::channel();
    let threads = std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).max(1));
    for _ in 0..threads {
        let (files, next, send) = (files.clone(), next.clone(), send.clone());
        let out_dir = out_dir.clone();
        std::thread::spawn(move || {
            while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                let start = Instant::now();
                let outcome = std::panic::catch_unwind(|| check(path, out_dir.as_deref()))
                    .unwrap_or(Outcome::Panicked);
                if send.send((path.clone(), outcome, start.elapsed())).is_err() {
                    break;
                }
            }
        });
    }
    drop(send);
    let deadline = Instant::now() + DEADLINE;
    let mut results = Vec::new();
    while let Ok(result) = receive.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        results.push(result);
    }
    for path in files
        .iter()
        .filter(|p| !results.iter().any(|(done, ..)| done == *p))
    {
        println!("stuck   {}", path.display());
    }

    results.sort_by(|a, b| a.0.cmp(&b.0));
    let name = |p: &Path| p.file_name().unwrap().to_string_lossy().into_owned();
    let (mut ok, mut with_text) = (0, 0);
    for (path, outcome, took) in &results {
        match outcome {
            Outcome::Fine { chars } => {
                ok += 1;
                with_text += usize::from(*chars > 0);
            }
            Outcome::NotOpened(e) => println!("open    {}: {e}", name(path)),
            Outcome::NotRendered(page) => println!("render  {}: page {page}", name(path)),
            Outcome::Panicked => println!("PANIC   {}", name(path)),
        }
        if *took > SLOW {
            println!("slow    {}: {took:.1?}", name(path));
        }
    }
    println!("{ok}/{} fine, {with_text} with text", files.len());
    // Don't wait for stuck threads.
    std::process::exit(0);
}

enum Outcome {
    Fine { chars: usize },
    NotOpened(OpenError),
    NotRendered(usize),
    Panicked,
}

fn check(path: &Path, out_dir: Option<&Path>) -> Outcome {
    let doc = match Document::open(std::fs::read(path).unwrap(), None) {
        Ok(doc) => doc,
        Err(e) => return Outcome::NotOpened(e),
    };
    doc.outline();
    doc.labels();
    doc.layers();
    doc.attachments();
    doc.info();
    doc.initial_view();
    let session = Session::new(&doc);
    let mut all = String::new();
    for page in 0..doc.page_count().min(PAGES) {
        let text = session.text(page).unwrap_or_default();
        assert_eq!(text.text().chars().count(), text.rects().len());
        SearchText::new(text.text()).find("the", SearchOptions::default());
        doc.inferred_links(&text, &doc.links(page));
        doc.notes(page);
        // Some test files have pages miles wide.
        let info = doc.page(page).unwrap();
        let scale = (1000.0 / info.width.max(info.height)).min(1.0);
        let Some(image) = session.render(page, scale, Rotation::None, None) else {
            return Outcome::NotRendered(page);
        };
        if let (0, Some(dir)) = (page, out_dir) {
            let mut ppm = format!("P6 {} {} 255\n", image.width, image.height).into_bytes();
            ppm.extend(image.rgba.as_chunks::<4>().0.iter().flat_map(|p| &p[..3]));
            let name = path.file_name().unwrap().to_string_lossy();
            std::fs::write(dir.join(format!("{name}.ppm")), ppm).unwrap();
        }
        all.push_str(text.text());
        all.push('\u{c}');
    }
    if let Some(dir) = out_dir {
        let file = dir.join(path.file_name().unwrap()).with_extension("txt");
        std::fs::write(file, &all).unwrap();
    }
    Outcome::Fine {
        chars: all.trim().len(),
    }
}

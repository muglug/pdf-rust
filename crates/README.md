# PDF viewer in Rust

A read-only port of the PDF.js viewer to Rust, as a native app and for browsers, on the
[Rune](https://github.com/anomalyco/rune) UI framework. PDFs are parsed and drawn by
[hayro](https://github.com/LaurenzV/hayro).

```bash
cargo run --release -p pdf-viewer -- file.pdf
```

Files also open from the Open button or File menu, or when dropped on the window.

To have Finder and other programs open PDFs with it, make an app of it with Rune's own tool. It lands
in `target/bundle`:

```bash
cargo install --git https://github.com/anomalyco/rune --rev fe9b5cfd5409a32d66958d3ecad4645197ae2c75 rune-cli
rune bundle -p pdf-viewer --format app
```

- `pdf-core`: everything about documents, without a UI. Drawing, text with the place of each
  character, search, outline, links, attachments, layers, page labels.
- `pdf-draw`: `pdf-core` for the Web Workers of the web version, where it draws and reads pages.
- `pdf-viewer`: the app, which replaces `web/`.

## In a browser

```bash
rustup toolchain install nightly -c rust-src -t wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130
crates/web-build.sh
```

This takes a nightly Rust, which can make a smaller build than the version that the rest is built
with, and Python 3.11 or later. It makes a folder of static files, `target/web`, for any web
server. Browsers want it over HTTPS or from `localhost`. To try it, run
`python3 -m http.server -d target/web` and open http://localhost:8000.

It opens files from the Open button or by dropping them on the page, and those on its own site by
address, as PDF.js does: `/?file=/some/document.pdf`. Nothing is sent anywhere. It does all that the
app does, except that:

- A page that takes more than 4 GB of memory to draw, or two minutes, shows an error instead.
- Chinese, Japanese and Korean text in fonts that aren't embedded doesn't show, as browsers don't
  hand out the system's fonts.
- It bounces at the ends of a document on Macs only, less far than the app, and content coasts as on
  any other page there. Browsers don't say when fingers leave the trackpad, so this is told from how
  scrolling slows down.

It is about 21 MB, most of it Rune, so serve it compressed: as 9.5 MB with gzip, or 7 MB with
Brotli.

## The viewer

The sidebar is a single rail of page thumbnails, which scrolls as the pages do. F4 hides it. The
outline and the lists of attachments and layers that PDF.js has there aren't shown. Files attached
to a page can be saved from the page.

It selects, copies and searches text as PDF.js does. Find has the same options (highlight all,
match case, diacritics, whole words) and matches across line breaks and hyphens.

Password-protected documents open with any password that PDF.js accepts, including those in which
only the attachments are protected.

Opening a document again returns to where you were, with the same zoom, rotation and layout. This is
kept for the last 20 documents, in `places.txt`, or the browser's storage for the site:

- macOS: `~/Library/Application Support/PDF Viewer/`
- Linux: `$XDG_STATE_HOME/PDF Viewer/` or `~/.local/state/PDF Viewer/`
- Windows: `%LOCALAPPDATA%\PDF Viewer\`

Documents are listed by the ID in the file or a hash of its start, never by name or path. Delete the
file to forget them.

A document that asks to be printed when it opens brings up the system's print dialog. Nothing is
printed until you confirm there.

## Accessibility

- Tagged PDFs are read by their structure: headings, lists, tables with their headers, figures with
  their descriptions, and languages, in the order the document gives. Formulas are read out from
  MathML. Other documents are read as lines of text.
- Form fields are controls with a label and value, which can be read but not changed.
- Every control, link and field can be reached with Tab.
- Caret browsing (F7) moves a text cursor through the pages with the arrow keys, and selects with
  Shift.
- Pages can be drawn in other colours, from the Tools menu, and follow the system's contrast theme
  where it has one (Windows). The controls also follow macOS's Increase Contrast.

Text is selected in the order the document draws it, as in PDF.js, even if its tags give another.

## Not ported

Everything that changes a document (annotation editor, signatures, filling in forms), scripting,
and XFA forms. Form fields and annotations can be seen and read, but only links and
attached files can be used.

Some fonts that aren't embedded, some shadings and a few damaged files that PDF.js can recover don't
work, mostly for want of support in hayro.

Printing is done by the system. On macOS, a layer that is a whole embedded drawing (a form with an
`/OC` entry) is printed even if it's hidden.

## Checks

```bash
cargo test --workspace
cargo clippy --workspace --all-targets
# This one takes `rustup target add wasm32-unknown-unknown`.
cargo clippy -p pdf-viewer -p pdf-draw --target wasm32-unknown-unknown
```

`pdf-viewer`'s tests drive the whole interface without a window, on documents from `test/pdfs`.

These print results to compare with PDF.js:

```bash
# Draws the first page of every document and extracts text, reporting failures.
cargo run --release -p pdf-core --example corpus -- test/pdfs --out out
# Counts the matches on each page, under every combination of options.
cargo run --release -p pdf-core --example find -- test/pdfs/tracemonkey.pdf "trace tree"
# Prints the structure of tagged pages.
cargo run --release -p pdf-core --example structure -- test/pdfs/structure_simple.pdf
```

# PDF viewer in Rust

A read-only port of the PDF.js viewer to Rust, as a native app on the
[Rune](https://github.com/anomalyco/rune) UI framework. PDFs are parsed and drawn by
[hayro](https://github.com/LaurenzV/hayro).

```bash
cargo run --release -p pdf-viewer -- file.pdf
```

- `pdf-core`: everything about documents, without a UI. Drawing, text with the place of each
  character, search, outline, links, attachments, layers, page labels.
- `pdf-viewer`: the app, which replaces `web/`.

It selects, copies and searches text as PDF.js does. Find has the same options (highlight all,
match case, diacritics, whole words) and matches across line breaks and hyphens.

## Not ported

Everything that changes a document (annotation editor, signatures, filling in forms), scripting,
XFA forms, and the web build. Form fields and annotations are drawn, but not interactive, apart
from links and notes.

Accessibility is behind PDF.js: controls are labelled and page text is exposed as lines, but the
structure of tagged PDFs (headings, tables, reading order, alternative text, languages, MathML) isn't
read. There is no caret browsing, and no high-contrast page colours.

Some fonts that aren't embedded, some shadings and a few damaged files that PDF.js can recover don't
work, mostly for want of support in hayro.

## Checks

```bash
cargo test --workspace
cargo clippy --workspace --all-targets
```

`pdf-viewer`'s tests drive the whole interface without a window, on documents from `test/pdfs`.

These print results to compare with PDF.js:

```bash
# Draws the first page of every document and extracts text, reporting failures.
cargo run --release -p pdf-core --example corpus -- test/pdfs --out out
# Counts the matches on each page, under every combination of options.
cargo run --release -p pdf-core --example find -- test/pdfs/tracemonkey.pdf "trace tree"
```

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

Password-protected documents open with any password that PDF.js accepts, including those in which
only the attachments are protected.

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
XFA forms, and the web build. Form fields and annotations can be seen and read, but only links are
interactive.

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
# Prints the structure of tagged pages.
cargo run --release -p pdf-core --example structure -- test/pdfs/structure_simple.pdf
```

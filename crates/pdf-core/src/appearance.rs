//! Appearances for annotations and form fields that come without one.
//!
//! The renderer draws only annotations that store an appearance stream. pdf.js makes up the
//! missing ones, and so does this module: [`overlay`] writes them into a one-page PDF with the
//! same page box, which is drawn on top of the original.

use std::fmt::Write as _;

use hayro::hayro_syntax::object::{
    Array, Dict, Name, Object, Rect as PdfRect, String as PdfString,
};

use crate::document::Document;
use crate::links::annotations;
use crate::strings;

/// A PDF whose only page holds the appearances missing from a page, if there are any.
pub(crate) fn overlay(doc: &Document, page: usize) -> Option<Vec<u8>> {
    let mut out = Content::default();
    for annot in annotations(doc, page) {
        if !has_appearance(&annot) {
            draw(doc, &annot, &mut out);
        }
    }
    if out.ops.is_empty() {
        return None;
    }
    let raw = doc.raw_page(page)?;
    let b = raw.intersected_crop_box();
    let page_dict = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [{} {} {} {}] /Rotate {} /Contents 4 0 R \
         /Resources << /Font << /F 5 0 R /Z 6 0 R >> /ExtGState << {} >> >> >>",
        b.x0,
        b.y0,
        b.x1,
        b.y1,
        doc.page_dict(page).map_or(0, rotation),
        out.states
    );
    Some(write_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        page_dict,
        format!(
            "<< /Length {} >>\nstream\n{}\nendstream",
            out.ops.len(),
            out.ops
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>".into(),
    ]))
}

fn write_pdf(objects: &[String]) -> Vec<u8> {
    let mut file = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(file.len());
        let _ = writeln!(file, "{} 0 obj\n{object}\nendobj", i + 1);
    }
    let xref = file.len();
    let _ = writeln!(file, "xref\n0 {}\n0000000000 65535 f ", objects.len() + 1);
    for offset in offsets {
        let _ = writeln!(file, "{offset:010} 00000 n ");
    }
    let _ = write!(
        file,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    );
    file.into_bytes()
}

/// `/Rotate`, which pages inherit.
fn rotation(page: &Dict<'_>) -> i32 {
    inherited(page, |d| d.get::<i32>("Rotate")).unwrap_or(0)
}

pub(crate) fn inherited<'a, T>(dict: &Dict<'a>, get: impl Fn(&Dict<'a>) -> Option<T>) -> Option<T> {
    let mut dict = dict.clone();
    for _ in 0..16 {
        if let Some(value) = get(&dict) {
            return Some(value);
        }
        dict = dict.get::<Dict<'a>>("Parent")?;
    }
    None
}

fn has_appearance(annot: &Dict<'_>) -> bool {
    annot
        .get::<Dict<'_>>("AP")
        .is_some_and(|ap| ap.contains_key("N"))
}

#[derive(Default)]
struct Content {
    ops: String,
    states: String,
    count: usize,
}

impl Content {
    /// Adds drawing operators, with the annotation's opacity and blend mode.
    fn add(&mut self, annot: &Dict<'_>, blend: &str, ops: &str) {
        let alpha = annot.get::<f32>("CA").unwrap_or(1.0).clamp(0.0, 1.0);
        self.count += 1;
        let _ = write!(
            self.states,
            "/G{} << /CA {alpha} /ca {alpha} /BM /{blend} >> ",
            self.count
        );
        let _ = writeln!(self.ops, "q /G{} gs {ops} Q", self.count);
    }
}

fn numbers(dict: &Dict<'_>, key: &str) -> Vec<f32> {
    dict.get::<Array<'_>>(key)
        .map(|a| a.iter::<f32>().collect())
        .unwrap_or_default()
}

/// A colour array as an operator: `g`, `rg` or `k` to fill, their capitals to stroke.
fn color(dict: &Dict<'_>, key: &str, stroke: bool) -> Option<String> {
    let c = numbers(dict, key);
    let op = match (c.len(), stroke) {
        (1, false) => "g",
        (1, true) => "G",
        (3, false) => "rg",
        (3, true) => "RG",
        (4, false) => "k",
        (4, true) => "K",
        _ => return None,
    };
    Some(c.iter().fold(String::new(), |s, v| s + &format!("{v} ")) + op + " ")
}

fn border_width(annot: &Dict<'_>) -> f32 {
    annot
        .get::<Dict<'_>>("BS")
        .and_then(|bs| bs.get::<f32>("W"))
        .or_else(|| numbers(annot, "Border").get(2).copied())
        .unwrap_or(1.0)
        .max(0.0)
}

fn draw(doc: &Document, annot: &Dict<'_>, out: &mut Content) {
    let (Some(subtype), rect) = (
        annot.get::<Name<'_>>("Subtype"),
        annot.get::<PdfRect>("Rect"),
    ) else {
        return;
    };
    match subtype.as_ref() {
        b"Highlight" => {
            let fill = color(annot, "C", false).unwrap_or_else(|| "1 1 0 rg ".into());
            let path = quads(annot).iter().fold(String::new(), |s, [a, b, c, d]| {
                s + &polyline(&[*a, *b, *d, *c]) + "h "
            });
            if !path.is_empty() {
                out.add(annot, "Multiply", &format!("{fill}{path}f"));
            }
        }
        b"Underline" => marks(annot, out, |[_, _, c, d]| {
            polyline(&[[c[0], c[1] + 1.3], [d[0], d[1] + 1.3]])
        }),
        b"StrikeOut" => marks(annot, out, |[a, b, c, d]| {
            polyline(&[midpoint(a, c), midpoint(b, d)])
        }),
        b"Squiggly" => marks(annot, out, |[a, _, c, d]| {
            let step = ((a[1] - c[1]) / 6.0).abs().max(0.5);
            let count = ((d[0] - c[0]) / 2.0).clamp(0.0, 5000.0) as usize;
            let points: Vec<_> = (0..=count)
                .map(|i| {
                    [
                        c[0] + 2.0 * i as f32,
                        c[1] + if i % 2 == 0 { 0.0 } else { step },
                    ]
                })
                .collect();
            polyline(&points)
        }),
        b"Square" | b"Circle" => {
            let Some(r) = rect else { return };
            let w = border_width(annot);
            let inset = f64::from(w) / 2.0;
            let r = PdfRect::new(r.x0 + inset, r.y0 + inset, r.x1 - inset, r.y1 - inset);
            let path = if subtype.as_ref() == b"Square" {
                format!("{} {} {} {} re ", r.x0, r.y0, r.x1 - r.x0, r.y1 - r.y0)
            } else {
                ellipse(&r)
            };
            shape(annot, out, w, &path, true);
        }
        b"Line" => shape(
            annot,
            out,
            border_width(annot),
            &polyline(&points(annot, "L")),
            false,
        ),
        b"PolyLine" => {
            shape(
                annot,
                out,
                border_width(annot),
                &polyline(&points(annot, "Vertices")),
                false,
            );
        }
        b"Polygon" => {
            let path = polyline(&points(annot, "Vertices"));
            if !path.is_empty() {
                shape(annot, out, border_width(annot), &(path + "h "), true);
            }
        }
        b"Ink" => {
            let strokes = annot
                .get::<Array<'_>>("InkList")
                .map_or(String::new(), |list| {
                    list.iter::<Array<'_>>()
                        .map(|s| polyline(&pairs(&s.iter::<f32>().collect::<Vec<_>>())))
                        .collect()
                });
            shape(annot, out, border_width(annot), &strokes, false);
        }
        b"FreeText" => {
            if let (Some(rect), Some(value)) = (rect, annot.get::<PdfString<'_>>("Contents")) {
                let style = Style::read(doc, annot);
                let text = strings::decode(value.as_bytes());
                out.add(annot, "Normal", &style.multiline(&rect, &text));
            }
        }
        b"Widget" => {
            if let Some(rect) = rect {
                field(doc, annot, &rect, out);
            }
        }
        _ => {}
    }
}

fn shape(annot: &Dict<'_>, out: &mut Content, width: f32, path: &str, fillable: bool) {
    let fill = color(annot, "IC", false).filter(|_| fillable);
    // Without a colour the border is transparent, except that pdf.js draws it black.
    let stroke = (width > 0.0).then(|| color(annot, "C", true).unwrap_or_else(|| "0 G ".into()));
    let paint = match (&fill, &stroke) {
        (Some(_), Some(_)) => "B",
        (Some(_), None) => "f",
        (None, Some(_)) => "S",
        (None, None) => return,
    };
    if !path.is_empty() {
        let (fill, stroke) = (fill.unwrap_or_default(), stroke.unwrap_or_default());
        out.add(
            annot,
            "Normal",
            &format!("{fill}{stroke}{width} w {path}{paint}"),
        );
    }
}

fn marks(annot: &Dict<'_>, out: &mut Content, path: impl Fn([[f32; 2]; 4]) -> String) {
    let stroke = color(annot, "C", true).unwrap_or_else(|| "0 G ".into());
    let path: String = quads(annot).into_iter().map(path).collect();
    if !path.is_empty() {
        out.add(annot, "Normal", &format!("{stroke}{path}S"));
    }
}

type Point = [f32; 2];

fn pairs(values: &[f32]) -> Vec<Point> {
    values
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| [p[0], p[1]])
        .collect()
}

fn points(annot: &Dict<'_>, key: &str) -> Vec<Point> {
    pairs(&numbers(annot, key))
}

/// The marked areas as top left, top right, bottom left, bottom right. Files disagree on the
/// order, so sort upright ones.
fn quads(annot: &Dict<'_>) -> Vec<[Point; 4]> {
    points(annot, "QuadPoints")
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            let mut p = [p[0], p[1], p[2], p[3]];
            let (xs, ys) = (p.map(|p| p[0]), p.map(|p| p[1]));
            let upright = |v: [f32; 4]| {
                let lo = v.iter().copied().fold(f32::MAX, f32::min);
                let hi = v.iter().copied().fold(f32::MIN, f32::max);
                v.iter()
                    .all(|v| (v - lo).abs() < 0.5 || (v - hi).abs() < 0.5)
            };
            if upright(xs) && upright(ys) {
                p.sort_by(|a, b| b[1].total_cmp(&a[1]));
                // Two on each line, left one first.
                p[..2].sort_by(|a, b| a[0].total_cmp(&b[0]));
                p[2..].sort_by(|a, b| a[0].total_cmp(&b[0]));
            }
            p
        })
        .collect()
}

fn midpoint(a: Point, b: Point) -> Point {
    [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]
}

fn polyline(points: &[Point]) -> String {
    if points.len() < 2 {
        return String::new();
    }
    points
        .iter()
        .enumerate()
        .fold(String::new(), |s, (i, [x, y])| {
            s + &format!("{x} {y} {} ", if i == 0 { "m" } else { "l" })
        })
}

fn ellipse(r: &PdfRect) -> String {
    let (cx, cy) = ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0);
    // How far a Bézier curve's handles reach to approximate a quarter circle.
    let k = 0.552_284_75;
    let (hx, hy) = ((r.x1 - r.x0) / 2.0 * k, (r.y1 - r.y0) / 2.0 * k);
    let PdfRect { x0, y0, x1, y1 } = *r;
    format!(
        "{x0} {cy} m {x0} {} {} {y1} {cx} {y1} c {} {y1} {x1} {} {x1} {cy} c \
         {x1} {} {} {y0} {cx} {y0} c {} {y0} {x0} {} {x0} {cy} c h ",
        cy + hy,
        cx - hx,
        cx + hx,
        cy + hy,
        cy - hy,
        cx + hx,
        cx - hx,
        cy - hy,
    )
}

pub(crate) const MULTILINE: u32 = 1 << 12;
pub(crate) const PASSWORD: u32 = 1 << 13;
pub(crate) const RADIO: u32 = 1 << 15;
pub(crate) const PUSH_BUTTON: u32 = 1 << 16;
pub(crate) const COMBO: u32 = 1 << 17;
const COMB: u32 = 1 << 24;

fn field(doc: &Document, annot: &Dict<'_>, rect: &PdfRect, out: &mut Content) {
    let look = annot.get::<Dict<'_>>("MK").unwrap_or_default();
    let (w, h) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
    let fill = color(&look, "BG", false).map_or(String::new(), |c| {
        format!("{c}{} {} {w} {h} re f ", rect.x0, rect.y0)
    });
    let edge = color(&look, "BC", true).map_or(String::new(), |c| {
        let b = f64::from(border_width(annot));
        format!(
            "{c}{b} w {} {} {} {} re S ",
            rect.x0 + b / 2.0,
            rect.y0 + b / 2.0,
            w - b,
            h - b
        )
    });

    let flags = inherited(annot, |d| d.get::<u32>("Ff")).unwrap_or(0);
    let kind = inherited(annot, |d| d.get::<Name<'_>>("FT"));
    let value = inherited(annot, |d| d.get::<Object<'_>>("V"));
    let style = Style::read(doc, annot);
    let body = match kind.as_ref().map(|k| k.as_ref()) {
        Some(b"Btn") if flags & PUSH_BUTTON != 0 => look
            .get::<PdfString<'_>>("CA")
            .map(|s| style.line(rect, &strings::decode(s.as_bytes()), 1)),
        Some(b"Btn") => {
            let on = annot
                .get::<Name<'_>>("AS")
                .or_else(|| match &value {
                    Some(Object::Name(n)) => Some(n.clone()),
                    _ => None,
                })
                .is_some_and(|n| n.as_ref() != b"Off");
            on.then(|| {
                // A filled circle or a tick in ZapfDingbats.
                let (code, width) = if flags & RADIO != 0 {
                    ("6C", 0.791)
                } else {
                    ("34", 0.846)
                };
                let size = h.min(w) * 0.8;
                format!(
                    "BT /Z {size} Tf 0 g {} {} Td <{code}> Tj ET",
                    rect.x0 + (w - size * width) / 2.0,
                    rect.y0 + (h - size * 0.7) / 2.0
                )
            })
        }
        Some(b"Ch") => {
            let options = choices(annot);
            let chosen: Vec<String> = match &value {
                Some(Object::String(s)) => vec![strings::decode(s.as_bytes())],
                Some(Object::Array(a)) => a
                    .iter::<PdfString<'_>>()
                    .map(|s| strings::decode(s.as_bytes()))
                    .collect(),
                _ => Vec::new(),
            };
            if flags & COMBO != 0 {
                chosen.first().map(|v| {
                    let shown = options.iter().find(|(export, _)| export == v);
                    style.line(rect, shown.map_or(v, |(_, label)| label), style.align)
                })
            } else {
                Some(style.list(rect, &options, &chosen))
            }
        }
        Some(b"Tx") if flags & PASSWORD == 0 => match &value {
            Some(Object::String(s)) => {
                let text = strings::decode(s.as_bytes());
                let cells = inherited(annot, |d| d.get::<usize>("MaxLen"));
                Some(if flags & MULTILINE != 0 {
                    style.multiline(rect, &text)
                } else if let (true, Some(cells)) = (flags & COMB != 0, cells.filter(|n| *n > 0)) {
                    style.comb(rect, &text, cells)
                } else {
                    style.line(rect, &text, style.align)
                })
            }
            _ => None,
        },
        _ => None,
    }
    .unwrap_or_default();
    if !(fill.is_empty() && edge.is_empty() && body.is_empty()) {
        out.add(
            annot,
            "Normal",
            &format!("{fill}{edge}{} {} {w} {h} re W n {body}", rect.x0, rect.y0),
        );
    }
}

/// A choice field's options as (stored value, label).
pub(crate) fn choices(annot: &Dict<'_>) -> Vec<(String, String)> {
    let Some(options) = inherited(annot, |d| d.get::<Array<'_>>("Opt")) else {
        return Vec::new();
    };
    options
        .iter::<Object<'_>>()
        .filter_map(|option| match option {
            Object::String(s) => {
                let s = strings::decode(s.as_bytes());
                Some((s.clone(), s))
            }
            Object::Array(pair) => {
                let mut pair = pair
                    .iter::<PdfString<'_>>()
                    .map(|s| strings::decode(s.as_bytes()));
                let export = pair.next()?;
                let label = pair.next().unwrap_or_else(|| export.clone());
                Some((export, label))
            }
            _ => None,
        })
        .collect()
}

const LINE_HEIGHT: f64 = 1.35;
const PADDING: f64 = 2.0;

/// How to set a field's text, from its default appearance string (`/DA`).
struct Style {
    /// 0 fits the text to the field.
    size: f64,
    color: String,
    align: i32,
}

impl Style {
    fn read(doc: &Document, annot: &Dict<'_>) -> Self {
        let from = |d: &Dict<'_>| Some(d.get::<PdfString<'_>>("DA")?.as_bytes().to_vec());
        let form = || doc.catalog()?.get::<Dict<'_>>("AcroForm");
        let da = inherited(annot, from)
            .or_else(|| from(&form()?))
            .unwrap_or_default();
        let da = String::from_utf8_lossy(&da).into_owned();
        let tokens: Vec<&str> = da.split_whitespace().collect();
        let before = |op: &str, count: usize| {
            let at = tokens.iter().rposition(|t| *t == op)?;
            let args = tokens.get(at.checked_sub(count)?..at)?;
            let valid = args.iter().all(|a| a.parse::<f64>().is_ok());
            valid.then(|| format!("{} {op} ", args.join(" ")))
        };
        let size = tokens
            .iter()
            .rposition(|t| *t == "Tf")
            .and_then(|at| tokens.get(at.checked_sub(1)?)?.parse::<f64>().ok())
            .unwrap_or(0.0);
        Self {
            size: size.abs().min(500.0),
            color: before("rg", 3)
                .or_else(|| before("g", 1))
                .or_else(|| before("k", 4))
                .unwrap_or_else(|| "0 g ".into()),
            align: inherited(annot, |d| d.get::<i32>("Q")).unwrap_or(0),
        }
    }

    fn text(&self, size: f64, x: f64, y: f64, text: &str) -> String {
        let hex = text.chars().fold(String::new(), |mut s, c| {
            let _ = write!(s, "{:02X}", strings::windows_1252(c).unwrap_or(b'?'));
            s
        });
        format!("BT /F {size} Tf {} {x} {y} Td <{hex}> Tj ET ", self.color)
    }

    fn line(&self, rect: &PdfRect, text: &str, align: i32) -> String {
        let text = text.replace(['\r', '\n'], " ");
        let (w, h) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
        let room = (w - 2.0 * PADDING).max(1.0);
        let size = if self.size > 0.0 {
            self.size
        } else {
            (h / LINE_HEIGHT)
                .min(room / width(&text).max(0.1))
                .clamp(2.0, 12.0_f64.max(h / 2.0))
        };
        let slack = room - width(&text) * size;
        let x = rect.x0 + PADDING + slack.max(0.0) * f64::from(align.clamp(0, 2)) / 2.0;
        self.text(size, x, rect.y0 + (h - 0.72 * size) / 2.0, &text)
    }

    fn comb(&self, rect: &PdfRect, text: &str, cells: usize) -> String {
        let (w, h) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
        let cell = w / cells as f64;
        let size = if self.size > 0.0 {
            self.size
        } else {
            (h / LINE_HEIGHT).min(cell)
        };
        text.chars()
            .take(cells)
            .enumerate()
            .map(|(i, c)| {
                let c = c.to_string();
                let x = rect.x0 + cell * (i as f64 + 0.5) - width(&c) * size / 2.0;
                self.text(size, x, rect.y0 + (h - 0.72 * size) / 2.0, &c)
            })
            .collect()
    }

    fn multiline(&self, rect: &PdfRect, text: &str) -> String {
        let size = if self.size > 0.0 { self.size } else { 12.0 };
        let room = (rect.x1 - rect.x0 - 2.0 * PADDING).max(1.0) / size;
        let mut y = rect.y1 - PADDING - 0.9 * size;
        let mut out = String::new();
        for line in wrap(text, room) {
            if y < rect.y0 - size {
                break;
            }
            let slack = (room - width(&line)).max(0.0) * size;
            let x = rect.x0 + PADDING + slack * f64::from(self.align.clamp(0, 2)) / 2.0;
            out += &self.text(size, x, y, &line);
            y -= size * LINE_HEIGHT;
        }
        out
    }

    fn list(&self, rect: &PdfRect, options: &[(String, String)], chosen: &[String]) -> String {
        let size = if self.size > 0.0 { self.size } else { 12.0 };
        let row = size * LINE_HEIGHT;
        let rows = ((rect.y1 - rect.y0) / row).ceil().max(1.0) as usize;
        let picked =
            |(export, label): &(String, String)| chosen.iter().any(|c| c == export || c == label);
        // Scroll just far enough to show the first chosen option.
        let first = options.iter().position(picked).unwrap_or(0);
        let skip = (first + 1).saturating_sub(rows);
        let mut out = String::new();
        for (i, option) in options.iter().skip(skip).take(rows).enumerate() {
            let y = rect.y1 - row * (i + 1) as f64;
            if picked(option) {
                let (x, w) = (rect.x0, rect.x1 - rect.x0);
                let _ = write!(out, "0.6 0.757 0.855 rg {x} {y} {w} {row} re f ");
            }
            out += &self.text(size, rect.x0 + PADDING, y + 0.3 * size, &option.1);
        }
        out
    }
}

/// Breaks text into lines no wider than `room` font sizes.
fn wrap(text: &str, room: f64) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.replace("\r\n", "\n").split(['\n', '\r']) {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let longer = if line.is_empty() {
                word.to_owned()
            } else {
                format!("{line} {word}")
            };
            if line.is_empty() || width(&longer) <= room {
                line = longer;
            } else {
                lines.push(std::mem::replace(&mut line, word.to_owned()));
            }
        }
        lines.push(line);
    }
    lines
}

/// The width of text in Helvetica, in font sizes.
fn width(text: &str) -> f64 {
    let units: u32 = text
        .chars()
        .map(|c| match c {
            ' '..='~' => u32::from(HELVETICA[c as usize - 32]),
            _ => 556,
        })
        .sum();
    f64::from(units) / 1000.0
}

#[rustfmt::skip]
const HELVETICA: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556,
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556,
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556,
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_at_spaces_and_keeps_paragraphs() {
        assert_eq!(
            wrap("aaa bbb ccc\nd", width("aaa bbb")),
            ["aaa bbb", "ccc", "d"]
        );
        // A word that doesn't fit gets a line of its own.
        assert_eq!(wrap("a wwwwwwwwww b", 1.0), ["a", "wwwwwwwwww", "b"]);
    }

    #[test]
    fn written_pdfs_open() {
        let pdf = write_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] >>".into(),
        ]);
        let doc = Document::open(pdf, None).unwrap();
        assert_eq!(doc.page(0).unwrap().width, 100.0);
    }
}

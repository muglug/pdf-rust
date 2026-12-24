//! Text extraction with one box per character.
//!
//! The spacing thresholds follow `getTextContent` in pdf.js's `src/core/evaluator.js`, so that
//! copied and searched text breaks into words and lines in the same places.

use std::ops::Range;

use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro::hayro_interpret::{
    ClipPath, Device, DrawMode, DrawProps, Image, ImageDrawProps, Path, TransparencyGroup,
};
use hayro::hayro_syntax::object::Dict;
use hayro::kurbo::{self, Affine, Point, Shape, Vec2};
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};

use crate::geom::Rect;
use crate::strings;

/// A gap wider than this share of the font size is a space (`SPACE_IN_FLOW_MIN_FACTOR`).
const SPACE_FACTOR: f64 = 0.102;
/// A gap narrower than this isn't one, even if the document puts a space there
/// (`NOT_A_SPACE_FACTOR`).
const NO_SPACE_FACTOR: f64 = 0.03;
/// Moving off the baseline by more than this share of the font size starts a new line.
const LINE_FACTOR: f64 = 0.5;
/// Moving back along the baseline by more than this many font sizes starts a new line.
const BACKTRACK_FACTOR: f64 = 1.0;
const ASCENT: f64 = 0.8;
const DESCENT: f64 = 0.2;

/// The text of a page in the order it is drawn, with lines separated by `\n`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageText {
    text: String,
    /// One box per `char` of `text`, in view space. Line breaks have an empty box.
    rects: Vec<Rect>,
    /// The marked content each `char` belongs to: an index into `marks`, or one of [`UNMARKED`]
    /// and [`ARTIFACT`].
    tags: Vec<u32>,
    marks: Vec<Mark>,
}

/// Text that isn't in any numbered marked content.
const UNMARKED: u32 = u32::MAX;
/// Text the document says isn't part of its content, such as page numbers.
const ARTIFACT: u32 = u32::MAX - 1;

/// A numbered marked-content sequence, which the document's structure refers to.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Mark {
    pub mcid: i32,
    /// The part of the page that its images and shapes cover.
    pub area: Rect,
}

impl PageText {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The boxes covering a range of characters, merged so each line gives one box.
    pub fn range_rects(&self, chars: Range<usize>) -> Vec<Rect> {
        let mut out: Vec<Rect> = Vec::new();
        let end = chars.end.min(self.rects.len());
        for rect in self.rects.get(chars.start..end).unwrap_or_default() {
            if rect.is_empty() {
                continue;
            }
            match out.last_mut() {
                Some(last) if same_line(last, rect) => *last = last.union(rect),
                _ => out.push(*rect),
            }
        }
        out
    }

    pub(crate) fn marks(&self) -> &[Mark] {
        &self.marks
    }

    /// The characters of each mark, in runs, as `(mark, characters)`. The mark is `None` for text
    /// outside the numbered ones, and text that isn't content is left out.
    pub(crate) fn marked_runs(&self) -> Vec<(Option<usize>, Range<usize>)> {
        let mut out = Vec::new();
        let mut start = 0;
        for run in self.tags.chunk_by(|a, b| a == b) {
            let range = start..start + run.len();
            start = range.end;
            match run[0] {
                ARTIFACT => {}
                UNMARKED => out.push((None, range)),
                mark => out.push((Some(mark as usize), range)),
            }
        }
        out
    }

    /// Some of the text as one would read it aloud: without its line breaks, and with the words
    /// they split joined again.
    pub fn prose(&self, ranges: &[Range<usize>]) -> String {
        let mut out = String::new();
        let mut chars = self.text.chars().enumerate();
        let mut at = 0;
        for range in ranges {
            // Usually ascending; start again if not.
            if range.start < at {
                chars = self.text.chars().enumerate();
            }
            let joined = out.is_empty() || at == range.start || out.ends_with(' ');
            if !joined && !out.ends_with('\n') {
                out.push('\n');
            }
            let part = chars.by_ref().skip_while(|(i, _)| *i < range.start);
            out.extend(part.take(range.len()).map(|(_, c)| c));
            at = range.end;
        }
        let lines: Vec<&str> = out.split('\n').map(str::trim).collect();
        let mut joined = String::with_capacity(out.len());
        for line in lines.into_iter().filter(|l| !l.is_empty()) {
            let mut before = joined.chars().rev();
            let splits_word = before.next() == Some('-')
                && before.next().is_some_and(char::is_alphabetic)
                && line.starts_with(char::is_lowercase);
            if splits_word {
                joined.pop();
            } else if !joined.is_empty() {
                joined.push(' ');
            }
            joined.push_str(line);
        }
        joined
    }

    #[cfg(test)]
    pub(crate) fn for_test(text: &str) -> Self {
        let mut line = 0.0;
        let mut x = 0.0;
        let rects = text
            .chars()
            .map(|c| {
                if c == '\n' {
                    line += 20.0;
                    x = 0.0;
                    return Rect::default();
                }
                x += 10.0;
                Rect::new(x - 10.0, line, 10.0, 12.0)
            })
            .collect();
        Self {
            text: text.to_owned(),
            tags: vec![UNMARKED; text.chars().count()],
            marks: Vec::new(),
            rects,
        }
    }
}

fn same_line(a: &Rect, b: &Rect) -> bool {
    let overlap = a.bottom().min(b.bottom()) - a.y.max(b.y);
    let near = b.x <= a.right() + a.h.max(b.h) * 2.0 && b.right() >= a.x - a.h.max(b.h) * 2.0;
    overlap > 0.5 * a.h.min(b.h) && near
}

/// One glyph's text and geometry. `along` is its advance; `up` runs from baseline to ascender
/// and is one font size long.
struct Placed {
    text: Glyphs,
    origin: Point,
    along: Vec2,
    up: Vec2,
    vertical: bool,
}

enum Glyphs {
    One(char),
    Many(String),
}

impl Placed {
    fn size(&self) -> f64 {
        self.up.hypot()
    }

    fn rect(&self) -> Rect {
        let corners = if self.vertical {
            // The origin of a vertical glyph is already displaced to its bottom-left corner.
            let right = Vec2::new(-self.up.y, self.up.x);
            [
                self.origin,
                self.origin + right,
                self.origin + self.up,
                self.origin + self.up + right,
            ]
        } else {
            let (low, high) = (self.up * -DESCENT, self.up * ASCENT);
            [
                self.origin + low,
                self.origin + high,
                self.origin + self.along + low,
                self.origin + self.along + high,
            ]
        };
        Rect::around(&corners.map(|p| (p.x, p.y)))
    }
}

/// A [`Device`] that records text and ignores everything else.
#[derive(Default)]
pub(crate) struct TextDevice {
    lines: Vec<Line>,
    /// Where the pen ended after the last glyph.
    last: Option<Pen>,
    /// The first glyph of the last filled run, to skip the stroke of fill-and-stroke text.
    filled: Option<(Affine, usize)>,
    marks: Vec<Mark>,
    /// The tag of each marked-content sequence that is open.
    open: Vec<u32>,
    /// The size of the page. Text outside it can't be seen, so it's left out.
    page: Option<(f64, f64)>,
}

/// A character, its box, and the marked content it belongs to.
type Char = (char, Rect, u32);

struct Pen {
    origin: Point,
    end: Point,
    dir: Vec2,
    size: f64,
    vertical: bool,
    /// If the glyph was a space, where the one before it ended.
    before_space: Option<Point>,
}

#[derive(Default)]
struct Line {
    chars: Vec<Char>,
    /// How many adjacent right-to-left pairs moved left, less how many moved right.
    leftward: i32,
}

impl TextDevice {
    pub(crate) fn new(width: f32, height: f32) -> Self {
        Self {
            page: Some((width.into(), height.into())),
            ..Self::default()
        }
    }

    fn is_on_page(&self, glyph: &Placed) -> bool {
        let (from, to) = (glyph.origin, glyph.origin + glyph.along);
        self.page.is_none_or(|(w, h)| {
            from.x.max(to.x) >= 0.0
                && from.x.min(to.x) <= w
                && from.y.max(to.y) >= 0.0
                && from.y.min(to.y) <= h
        })
    }

    pub(crate) fn finish(self) -> PageText {
        let mut out = PageText {
            marks: self.marks,
            ..PageText::default()
        };
        for line in self.lines {
            let chars = into_logical_order(line);
            let kept = chars
                .iter()
                .rposition(|(c, ..)| *c != ' ')
                .map_or(0, |i| i + 1);
            if kept == 0 {
                continue;
            }
            if !out.text.is_empty() {
                out.text.push('\n');
                out.rects.push(Rect::default());
                // A break inside a mark belongs to it.
                let last = out.tags.last().copied();
                let tag = last.filter(|t| *t == chars[0].2).unwrap_or(ARTIFACT);
                out.tags.push(tag);
            }
            for &(c, rect, tag) in &chars[..kept] {
                out.text.push(c);
                out.rects.push(rect);
                out.tags.push(tag);
            }
        }
        out
    }

    fn push(&mut self, glyph: &Placed) {
        let size = glyph.size();
        if !(size.is_finite() && size > 0.0) || !glyph.origin.is_finite() || !self.is_on_page(glyph)
        {
            return;
        }
        let dir = if glyph.vertical {
            glyph.up * (-1.0 / size)
        } else {
            // Perpendicular to `up`, on the side the text advances towards.
            let across = Vec2::new(-glyph.up.y, glyph.up.x) / size;
            if across.dot(glyph.along) < 0.0 {
                -across
            } else {
                across
            }
        };

        if let Some(pen) = &self.last
            && pen.origin == pen.end
            && glyph.along == Vec2::ZERO
            && self.follow(glyph, dir, size).is_space()
            && (glyph.origin - pen.origin).hypot() < 0.8 * size
        {
            // The font declares no widths, so the last glyph reaches to this one.
            let (origin, along) = (pen.origin, glyph.origin - pen.origin);
            let reach = Placed {
                text: Glyphs::One(' '),
                origin,
                along,
                up: glyph.up,
                vertical: false,
            };
            if let Some((_, rect, _)) = self.line().chars.last_mut() {
                *rect = reach.rect();
            }
            if let Some(pen) = &mut self.last {
                pen.end = glyph.origin;
            }
        }

        // A space that the next glyph is drawn over isn't seen as one.
        if let Some(pen) = &self.last
            && let Some(end) = pen.before_space
            && !glyph.vertical
            && (pen.end - pen.origin).hypot() > SPACE_FACTOR * size
            && (glyph.origin - pen.origin).hypot() < NO_SPACE_FACTOR * size
            && (glyph.origin - end).hypot() < NO_SPACE_FACTOR * size
        {
            let line = self.line();
            if line.chars.last().is_some_and(|(c, ..)| *c == ' ') {
                line.chars.pop();
            }
        }

        let tag = self.tag();
        match self.follow(glyph, dir, size) {
            Follow::NewLine => self.lines.push(Line::default()),
            Follow::Space(rect) => {
                let line = self.line();
                if line.chars.last().is_some_and(|(c, ..)| *c != ' ') {
                    line.chars.push((' ', rect, tag));
                }
            }
            Follow::Adjacent => {}
        }

        let rect = glyph.rect();
        let line = self.line();
        let before = line.chars.last().copied();
        let mut add = |c: char| {
            if let Some(parts) = split_ligature(c) {
                line.chars.extend(parts.chars().map(|c| (c, rect, tag)));
            } else if let Some(c) = clean(c) {
                match line.chars.last_mut() {
                    // Several in a row make one wide space, and those that start a line none.
                    None if c == ' ' => {}
                    Some((' ', space, _)) if c == ' ' => *space = space.union(&rect),
                    _ => line.chars.push((c, rect, tag)),
                }
            }
        };
        match &glyph.text {
            Glyphs::One(c) => add(*c),
            Glyphs::Many(s) => s.chars().for_each(add),
        }
        if let (Some((a, ra, _)), Some(&(b, rb, _))) = (before, line.chars.last())
            && is_rtl(a)
            && is_rtl(b)
        {
            line.leftward += if rb.x < ra.x { 1 } else { -1 };
        }
        let is_space = matches!(glyph.text, Glyphs::One(c) if clean(c) == Some(' '));
        let before_space = self.last.as_ref().filter(|_| is_space).map(|p| p.end);

        self.last = Some(Pen {
            origin: glyph.origin,
            end: glyph.origin + glyph.along,
            dir,
            size,
            vertical: glyph.vertical,
            before_space,
        });
    }

    fn tag(&self) -> u32 {
        self.open.last().copied().unwrap_or(UNMARKED)
    }

    /// Notes that something was drawn on part of the page.
    fn cover(&mut self, area: kurbo::Rect) {
        let tag = self.tag();
        if let Some(mark) = self.marks.get_mut(tag as usize)
            && area.is_finite()
        {
            let area = Rect::around(&[(area.x0, area.y0), (area.x1, area.y1)]);
            mark.area = mark.area.union(&area);
        }
    }

    fn line(&mut self) -> &mut Line {
        if self.lines.is_empty() {
            self.lines.push(Line::default());
        }
        self.lines.last_mut().expect("just made sure of one")
    }

    fn follow(&self, glyph: &Placed, dir: Vec2, size: f64) -> Follow {
        let Some(pen) = &self.last else {
            return Follow::Adjacent;
        };
        if pen.vertical != glyph.vertical || pen.dir.dot(dir) < 0.9 {
            return Follow::NewLine;
        }
        let scale = pen.size.max(size);
        let step = glyph.origin - pen.end;
        let (gap, off) = (step.dot(pen.dir), step.cross(pen.dir).abs());
        if off > LINE_FACTOR * scale {
            return Follow::NewLine;
        }
        // Logically ordered right-to-left text steps left by about two advances per glyph, so
        // measure how far back the glyph itself is rather than only from the pen's end.
        let back = (pen.origin - glyph.origin).dot(pen.dir);
        if gap < 0.0 && back > glyph.along.hypot() + BACKTRACK_FACTOR * scale {
            return Follow::NewLine;
        }
        let gap = if back > 0.0 {
            back - glyph.along.hypot()
        } else {
            gap
        };
        if gap > SPACE_FACTOR * scale {
            let up = glyph.up;
            let start = if back > 0.0 {
                glyph.origin + glyph.along
            } else {
                pen.end
            };
            let blank = Placed {
                text: Glyphs::One(' '),
                origin: start,
                along: pen.dir * gap,
                up,
                vertical: false,
            };
            return Follow::Space(blank.rect());
        }
        Follow::Adjacent
    }
}

enum Follow {
    Adjacent,
    Space(Rect),
    NewLine,
}

impl Follow {
    fn is_space(&self) -> bool {
        matches!(self, Self::Space(_))
    }
}

/// Maps the characters a PDF uses for spacing to plain spaces and drops control characters.
fn clean(c: char) -> Option<char> {
    match c {
        c if c.is_whitespace() => Some(' '),
        // A soft hyphen in a content stream is a hyphen that was drawn.
        '\u{ad}' => Some('-'),
        '\u{0}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}' => None,
        // Zero-width marks: they have no place on the page and would break up words.
        '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' => None,
        c if c.is_control() => None,
        c => Some(c),
    }
}

/// The text of a glyph whose font says nothing about it. Like pdf.js, take the character code at
/// face value: right for the many fonts coded as Windows Latin, and at worst selectable.
fn from_code(code: u32) -> Option<Glyphs> {
    let c = match code {
        0x80..=0x9F => strings::WINDOWS_1252[code as usize - 0x80],
        _ => char::from_u32(code)?,
    };
    Some(Glyphs::One(c))
}

/// Extra space the run puts after every glyph (the `Tc` operator), which separates letters and
/// not words. `gaps` are the distances left between neighbouring glyphs.
fn letter_spacing(gaps: impl ExactSizeIterator<Item = f64>) -> f64 {
    if gaps.len() < 3 {
        return 0.0;
    }
    gaps.fold(f64::INFINITY, f64::min).max(0.0)
}

/// Gives every glyph of a run its full advance, where [`Placed::along`] was scaled by a different
/// amount for each. The scale they share is that of the font's height, or less in condensed text,
/// which shows in how far apart the glyphs are.
///
/// Does nothing if they have the same scale already, unless the font is known to be a substitute.
fn unsqueeze(glyphs: &mut [(Placed, Option<Glyphs>, f64)], substitute: bool) {
    let scale = |(g, _, advance): &(Placed, Option<Glyphs>, f64)| g.along.hypot() / advance;
    let real = |g: &&(Placed, Option<Glyphs>, f64)| g.2 > 0.0 && g.0.along.hypot() > 0.0;
    let largest = glyphs.iter().filter(real).map(scale).fold(0.0, f64::max);
    let smallest = glyphs
        .iter()
        .filter(real)
        .map(scale)
        .fold(f64::INFINITY, f64::min);
    if largest <= 0.0 || (!substitute && smallest > largest * 0.99) {
        return;
    }
    let mut spread: Vec<f64> = glyphs
        .windows(2)
        .filter(|w| real(&&w[0]))
        .map(|w| (w[1].0.origin - w[0].0.origin).hypot() / w[0].2)
        .collect();
    spread.sort_by(f64::total_cmp);
    let upright = glyphs.first().map_or(0.0, |(g, ..)| g.up.hypot() / 1000.0);
    let shared = spread
        .get(spread.len() / 2)
        .map_or(upright, |m| m.min(upright))
        .max(largest);
    for (glyph, _, advance) in glyphs {
        let now = glyph.along.hypot() / *advance;
        if now > 0.0 && now.is_finite() {
            glyph.along *= shared / now;
        }
    }
}

fn split_ligature(c: char) -> Option<&'static str> {
    Some(match c {
        'ﬀ' => "ff",
        'ﬁ' => "fi",
        'ﬂ' => "fl",
        'ﬃ' => "ffi",
        'ﬄ' => "ffl",
        'ﬅ' => "ſt",
        'ﬆ' => "st",
        _ => return None,
    })
}

/// Hebrew, Arabic, Syriac and Thaana, the scripts pdf.js reorders. Producers don't agree on an
/// order for the rarer right-to-left ones, so those stay as they are stored.
fn is_rtl(c: char) -> bool {
    matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}')
        && matches!(bidi_class(c), BidiClass::R | BidiClass::AL)
}

/// PDFs usually store right-to-left text in visual order. Running the bidirectional algorithm
/// over it, as `src/core/bidi.js` does, recovers the logical order that people search and copy.
fn into_logical_order(line: Line) -> Vec<Char> {
    let rtl = line.chars.iter().filter(|(c, ..)| is_rtl(*c)).count();
    if rtl == 0 || line.leftward > 0 {
        return line.chars;
    }
    let count = line.chars.len();
    let base = if (rtl as f32) < 0.3 * count as f32 && count > 4 {
        Level::ltr()
    } else {
        Level::rtl()
    };
    let text: String = line.chars.iter().map(|(c, ..)| *c).collect();
    let info = BidiInfo::new(&text, Some(base));
    let levels: Vec<Level> = text.char_indices().map(|(i, _)| info.levels[i]).collect();
    BidiInfo::reorder_visual(&levels)
        .into_iter()
        .map(|i| line.chars[i])
        .collect()
}

impl<'a> Device<'a> for TextDevice {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, mode: &DrawMode) {
        let glyphs = run.glyphs();
        let Some(first) = glyphs.first() else { return };

        // Fill-and-stroke text arrives twice, once for each.
        let key = (props.transform * first.transform(), glyphs.len());
        match mode {
            DrawMode::Stroke(_) if self.filled.take() == Some(key) => return,
            DrawMode::Fill(_) => self.filled = Some(key),
            _ => {}
        }

        let vertical = run.writing_mode() == WritingMode::Vertical;
        let mut placed: Vec<(Placed, Option<Glyphs>, f64)> = Vec::with_capacity(glyphs.len());
        for glyph in glyphs {
            let transform = props.transform * glyph.transform();
            let [a, b, c, d, _, _] = transform.as_coeffs();
            let advance = match &**glyph {
                Glyph::Outline(g) => g.advance_width().unwrap_or(0.0),
                Glyph::Type3(g) => g.advance_width(),
            };
            let up = Vec2::new(c, d) * 1000.0;
            let text = match glyph.as_unicode() {
                Some(BfString::Char(c)) => Some(Glyphs::One(c)),
                Some(BfString::String(s)) => Some(Glyphs::Many(s)),
                None => from_code(glyph.char_code()),
            };
            placed.push((
                Placed {
                    text: Glyphs::One(' '),
                    origin: transform * Point::ORIGIN,
                    along: if vertical {
                        -up
                    } else {
                        Vec2::new(a, b) * f64::from(advance)
                    },
                    up,
                    vertical,
                },
                text,
                f64::from(advance),
            ));
        }

        if !vertical {
            // hayro squeezes the glyphs of substitute fonts to their declared widths, through
            // their transforms. The advance is that width already, so undo it.
            let substitute = matches!(&*glyphs[0], Glyph::Outline(g) if g.font_data().is_none());
            unsqueeze(&mut placed, substitute);

            // How far each glyph is from the next, as a share of its own advance.
            let step = |i: usize| {
                let (from, along) = (placed[i].0.origin, placed[i].0.along);
                let full = along.hypot();
                (
                    (placed[i + 1].0.origin - from).dot(along) / full.max(1e-9),
                    full,
                )
            };
            let steps: Vec<(f64, f64)> = (0..placed.len() - 1).map(step).collect();
            let spacing = letter_spacing(steps.iter().map(|(step, full)| step - full));
            for (i, (glyph, ..)) in placed.iter_mut().enumerate() {
                let full = glyph.along.hypot();
                if full <= 0.0 {
                    continue;
                }
                glyph.along *= match steps.get(i) {
                    // Never run a box past the start of the next glyph.
                    Some(&(step, _)) if step > 0.3 * full && step < full => step / full,
                    _ => (full + spacing) / full,
                };
            }
        }

        for (mut glyph, text, _) in placed {
            if let Some(text) = text {
                glyph.text = text;
                self.push(&glyph);
            }
        }
    }

    fn draw_path(&mut self, path: &Path, props: DrawProps<'a>, _: &DrawMode) {
        if (self.tag() as usize) < self.marks.len() {
            self.cover((props.transform * &**path).bounding_box());
        }
    }
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: TransparencyGroup<'a>) {}
    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        let (w, h) = (f64::from(image.width()), f64::from(image.height()));
        self.cover(
            props
                .transform
                .transform_rect_bbox(kurbo::Rect::new(0.0, 0.0, w, h)),
        );
    }
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn begin_marked_content(&mut self, tag: &[u8], properties: Option<&Dict<'_>>) {
        let tag = match properties.and_then(|p| p.get::<i32>("MCID")) {
            Some(mcid) if mcid >= 0 => {
                self.marks.push(Mark {
                    mcid,
                    area: Rect::default(),
                });
                self.marks.len() as u32 - 1
            }
            _ if tag == b"Artifact" => ARTIFACT,
            _ => self.tag(),
        };
        self.open.push(tag);
    }

    fn end_marked_content(&mut self) {
        self.open.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Upright 10pt text with 5pt advances.
    fn glyph(c: char, x: f64, y: f64) -> Placed {
        Placed {
            text: Glyphs::One(c),
            origin: Point::new(x, y),
            along: Vec2::new(5.0, 0.0),
            up: Vec2::new(0.0, -10.0),
            vertical: false,
        }
    }

    fn extract(glyphs: &[Placed]) -> PageText {
        let mut device = TextDevice::default();
        for g in glyphs {
            device.push(g);
        }
        device.finish()
    }

    #[test]
    fn gaps_become_spaces_and_kerning_does_not() {
        let page = extract(&[
            glyph('a', 0.0, 50.0),
            glyph('b', 5.5, 50.0),
            glyph('c', 13.0, 50.0),
        ]);
        assert_eq!(page.text(), "ab c");
        assert_eq!(page.rects().len(), 4);
        assert_eq!(page.rects()[0], Rect::new(0.0, 42.0, 5.0, 10.0));
        assert_eq!(page.rects()[2], Rect::new(10.5, 42.0, 2.5, 10.0));
    }

    #[test]
    fn a_new_baseline_starts_a_line_and_a_superscript_does_not() {
        let page = extract(&[
            glyph('x', 0.0, 50.0),
            glyph('2', 5.0, 46.0),
            glyph('y', 0.0, 62.0),
        ]);
        assert_eq!(page.text(), "x2\ny");
    }

    #[test]
    fn letters_without_widths_reach_to_the_next() {
        let flat = |c, x| Placed {
            along: Vec2::ZERO,
            ..glyph(c, x, 50.0)
        };
        let page = extract(&[
            flat('n', 0.0),
            flat('e', 6.0),
            flat('t', 12.0),
            flat('a', 30.0),
        ]);
        assert_eq!(page.text(), "net a");
        assert_eq!(page.rects()[0].w, 6.0);
    }

    #[test]
    fn a_real_space_is_not_doubled() {
        let page = extract(&[
            glyph('a', 0.0, 50.0),
            glyph(' ', 5.0, 50.0),
            glyph('b', 14.0, 50.0),
        ]);
        assert_eq!(page.text(), "a b");
    }

    #[test]
    fn visually_ordered_hebrew_becomes_logical() {
        // "שלום" drawn left to right as it appears: ם ו ל ש.
        let glyphs: Vec<_> = "םולש"
            .chars()
            .enumerate()
            .map(|(i, c)| glyph(c, i as f64 * 5.0, 50.0))
            .collect();
        assert_eq!(extract(&glyphs).text(), "שלום");
    }

    #[test]
    fn logically_ordered_hebrew_is_left_alone() {
        let glyphs: Vec<_> = "שלום"
            .chars()
            .enumerate()
            .map(|(i, c)| glyph(c, 50.0 - i as f64 * 5.0, 50.0))
            .collect();
        assert_eq!(extract(&glyphs).text(), "שלום");
    }

    #[test]
    fn letter_spacing_is_what_every_gap_has() {
        assert_eq!(letter_spacing([2.0, 2.0, 6.0, 2.0].into_iter()), 2.0);
        assert_eq!(letter_spacing([-0.5, 0.0, 3.0, 1.0].into_iter()), 0.0);
        // Too few to tell it from a space between words.
        assert_eq!(letter_spacing([3.0, 3.0].into_iter()), 0.0);
    }

    #[test]
    fn ligatures_split_and_zero_width_marks_go() {
        let page = extract(&[
            glyph('ﬃ', 0.0, 50.0),
            glyph('\u{200b}', 5.0, 50.0),
            glyph('x', 5.0, 50.0),
        ]);
        assert_eq!(page.text(), "ffix");
        assert_eq!(page.rects()[0], page.rects()[2]);
    }

    #[test]
    fn unmapped_codes_read_as_windows_latin() {
        assert!(matches!(from_code(0xE9), Some(Glyphs::One('é'))));
        assert!(matches!(from_code(0x93), Some(Glyphs::One('“'))));
    }

    #[test]
    fn range_rects_merge_per_line() {
        let page = PageText::for_test("ab\ncd");
        assert_eq!(
            page.range_rects(1..5),
            [
                Rect::new(10.0, 0.0, 10.0, 12.0),
                Rect::new(0.0, 20.0, 20.0, 12.0)
            ]
        );
    }
}

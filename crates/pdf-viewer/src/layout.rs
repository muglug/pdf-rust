//! Where pages sit in the scrolled area, and how big they are. Ported from the scroll and spread
//! modes of pdf.js's `web/pdf_viewer.js`.

use std::ops::Range;

/// Points between pages and around them.
pub const GAP: f32 = 10.0;
/// PDF units are 1/72 inch, and 100% is 96 to the inch as in browsers.
pub const CSS_UNITS: f32 = 96.0 / 72.0;
pub const MIN_ZOOM: f32 = 0.1;
pub const MAX_ZOOM: f32 = 10.0;
const MAX_AUTO_ZOOM: f32 = 1.25;
pub const SIDE_PADDING: f32 = 40.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scroll {
    #[default]
    Vertical,
    Horizontal,
    Wrapped,
    /// One page, or one spread, at a time.
    Page,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Spread {
    #[default]
    None,
    /// Spreads that start with odd-numbered pages.
    Odd,
    /// Spreads that start with even-numbered pages: a cover, then pairs.
    Even,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Zoom {
    /// The width of the window, but no more than 125%.
    #[default]
    Auto,
    PageFit,
    PageWidth,
    PageHeight,
    Scale(f32),
}

impl Zoom {
    /// The scale for a page whose size at 100% is `page`.
    pub fn resolve(
        self,
        page: (f32, f32),
        viewport: [f32; 2],
        scroll: Scroll,
        spread: Spread,
    ) -> f32 {
        let (w, h) = (page.0.max(1.0), page.1.max(1.0));
        // Side by side in one row, pages don't have to share the window.
        let shares = spread != Spread::None && scroll != Scroll::Horizontal;
        let across = if shares { 2.0 * w } else { w };
        let width = (viewport[0] - SIDE_PADDING) / across;
        let height = (viewport[1] - 2.0 * GAP) / h;
        let scale = match self {
            Self::Scale(scale) => scale,
            Self::PageWidth => width,
            Self::PageHeight => height,
            Self::PageFit => width.min(height),
            // A landscape page also has to fit the height, so all of it shows.
            Self::Auto if w > h => width.min(height).min(MAX_AUTO_ZOOM),
            Self::Auto => width.min(MAX_AUTO_ZOOM),
        };
        if scale.is_finite() {
            scale.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            1.0
        }
    }
}

/// The next zoom level in or out, by about a tenth and rounded to one.
pub fn step_zoom(scale: f32, steps: i32) -> f32 {
    let mut scale = scale;
    for _ in 0..steps.unsigned_abs() {
        // Rounded first, so that 1.1 stored as 1.1000001 doesn't skip a level.
        let tenths = |v: f32| (v * 100.0).round() / 10.0;
        scale = if steps > 0 {
            tenths(scale * 1.1).ceil() / 10.0
        } else {
            tenths(scale / 1.1).floor() / 10.0
        };
    }
    scale.clamp(MIN_ZOOM, MAX_ZOOM)
}

/// The pages shown together.
pub fn spreads(count: usize, spread: Spread) -> Vec<Range<usize>> {
    let lead = match spread {
        Spread::None => return (0..count).map(|i| i..i + 1).collect(),
        Spread::Odd => 0,
        Spread::Even => count.min(1),
    };
    let cover = (lead > 0).then_some(0..lead);
    let pairs = (lead..count).step_by(2).map(|i| i..(i + 2).min(count));
    cover.into_iter().chain(pairs).collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// `[x, y, w, h]` of each page, or `None` for those another page hides.
    pub pages: Vec<Option<[f32; 4]>>,
    pub size: [f32; 2],
    /// The least room that shows all of them. The size is no smaller than the window.
    pub needs: [f32; 2],
}

impl Layout {
    /// Lays out pages of the given sizes. `current` is the page to show in [`Scroll::Page`].
    pub fn new(
        sizes: &[(f32, f32)],
        scroll: Scroll,
        spread: Spread,
        viewport: [f32; 2],
        current: usize,
    ) -> Self {
        let groups = spreads(sizes.len(), spread);
        // Each row is a run of spreads.
        let rows: Vec<Range<usize>> = match scroll {
            Scroll::Vertical => groups,
            Scroll::Horizontal => std::iter::once(0..sizes.len()).collect(),
            Scroll::Page => groups
                .into_iter()
                .filter(|g| g.contains(&current))
                .collect(),
            Scroll::Wrapped => wrap(&groups, sizes, viewport[0]),
        };

        let row_width =
            |row: &Range<usize>| sizes[row.clone()].iter().map(|s| s.0 + GAP).sum::<f32>() + GAP;
        let row_height =
            |row: &Range<usize>| sizes[row.clone()].iter().map(|s| s.1).fold(0.0, f32::max);
        let widest = rows.iter().map(row_width).fold(0.0, f32::max);
        let width = widest.max(viewport[0]);
        let total: f32 = rows.iter().map(|r| row_height(r) + GAP).sum::<f32>() + GAP;
        // One row sits in the middle of the window, as a slide does.
        let mut y = match scroll {
            Scroll::Horizontal | Scroll::Page => ((viewport[1] - total) / 2.0).max(0.0) + GAP,
            Scroll::Vertical | Scroll::Wrapped => GAP,
        };
        let height = total.max(viewport[1]);

        let mut pages = vec![None; sizes.len()];
        for row in rows {
            let tallest = row_height(&row);
            let mut x = (width - row_width(&row)) / 2.0 + GAP;
            for page in row {
                let (w, h) = sizes[page];
                pages[page] = Some([x, y + (tallest - h) / 2.0, w, h]);
                x += w + GAP;
            }
            y += tallest + GAP;
        }
        Self {
            pages,
            size: [width, height],
            needs: [widest, total],
        }
    }

    /// The pages touching the area `[x, y, w, h]`.
    pub fn within(&self, area: [f32; 4]) -> Vec<usize> {
        self.pages
            .iter()
            .enumerate()
            .filter(|(_, r)| r.is_some_and(|r| overlap(r, area) > 0.0))
            .map(|(i, _)| i)
            .collect()
    }

    /// The page to call current: the one with the largest share in view, or the first of several.
    /// Of pages equally in view it's `now`, or else the first.
    pub fn current(&self, area: [f32; 4], now: usize) -> Option<usize> {
        let mut best = None;
        for page in self.within(area) {
            let rect = self.pages[page]?;
            let share = overlap(rect, area) / (rect[2] * rect[3]).max(1.0);
            let lead = if page == now { -0.001 } else { 0.001 };
            if best.is_none_or(|(_, b)| share > b + lead) {
                best = Some((page, share));
            }
        }
        best.map(|(page, _)| page)
    }

    /// The page nearest a point.
    pub fn nearest(&self, x: f32, y: f32) -> Option<usize> {
        let away = |r: [f32; 4]| {
            let dx = (r[0] - x).max(x - r[0] - r[2]).max(0.0);
            let dy = (r[1] - y).max(y - r[1] - r[3]).max(0.0);
            dx * dx + dy * dy
        };
        self.pages
            .iter()
            .enumerate()
            .filter_map(|(i, r)| Some((i, away((*r)?))))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }
}

fn wrap(groups: &[Range<usize>], sizes: &[(f32, f32)], room: f32) -> Vec<Range<usize>> {
    let mut rows: Vec<Range<usize>> = Vec::new();
    let mut used = GAP;
    for group in groups {
        let width: f32 = sizes[group.clone()].iter().map(|s| s.0 + GAP).sum();
        match rows.last_mut() {
            Some(row) if used + width <= room => row.end = group.end,
            _ => {
                rows.push(group.clone());
                used = GAP;
            }
        }
        used += width;
    }
    rows
}

pub fn overlap(a: [f32; 4], b: [f32; 4]) -> f32 {
    let w = (a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0]);
    let h = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
    w.max(0.0) * h.max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LETTER: (f32, f32) = (100.0, 200.0);

    #[test]
    fn spreads_pair_pages() {
        assert_eq!(spreads(5, Spread::Odd), [0..2, 2..4, 4..5]);
        assert_eq!(spreads(5, Spread::Even), [0..1, 1..3, 3..5]);
        assert_eq!(spreads(0, Spread::Even), []);
    }

    #[test]
    fn vertical_pages_are_centred() {
        let l = Layout::new(
            &[LETTER; 2],
            Scroll::Vertical,
            Spread::None,
            [300.0, 300.0],
            0,
        );
        assert_eq!(l.pages[0], Some([100.0, 10.0, 100.0, 200.0]));
        assert_eq!(l.pages[1], Some([100.0, 220.0, 100.0, 200.0]));
        assert_eq!(l.size, [300.0, 430.0]);
    }

    #[test]
    fn wrapped_pages_fill_each_row() {
        let l = Layout::new(
            &[LETTER; 3],
            Scroll::Wrapped,
            Spread::None,
            [240.0, 300.0],
            0,
        );
        assert_eq!(l.pages[1].unwrap()[1], 10.0);
        assert_eq!(l.pages[2].unwrap()[1], 220.0);
    }

    #[test]
    fn page_mode_shows_only_the_current_spread() {
        let l = Layout::new(&[LETTER; 5], Scroll::Page, Spread::Odd, [500.0, 400.0], 3);
        let shown: Vec<_> = (0..5).filter(|i| l.pages[*i].is_some()).collect();
        assert_eq!(shown, [2, 3]);
        assert_eq!(l.pages[2].unwrap()[1], 100.0);
    }

    #[test]
    fn the_current_page_is_the_one_most_in_view() {
        let l = Layout::new(
            &[LETTER; 3],
            Scroll::Vertical,
            Spread::None,
            [300.0, 200.0],
            0,
        );
        assert_eq!(l.current([0.0, 0.0, 300.0, 200.0], 0), Some(0));
        assert_eq!(l.current([0.0, 150.0, 300.0, 200.0], 0), Some(1));
        assert_eq!(l.nearest(0.0, 9999.0), Some(2));
    }

    #[test]
    fn zoom_steps_match_pdf_js() {
        assert_eq!(step_zoom(1.0, 1), 1.1);
        assert_eq!(step_zoom(1.1, 1), 1.3);
        assert_eq!(step_zoom(1.0, -1), 0.9);
        assert_eq!(step_zoom(0.1, -1), 0.1);
    }

    #[test]
    fn auto_zoom_stops_at_125_percent() {
        let wide = [2000.0, 800.0];
        assert_eq!(
            Zoom::Auto.resolve((600.0, 800.0), wide, Scroll::Vertical, Spread::None),
            1.25
        );
        assert_eq!(
            Zoom::PageWidth.resolve(
                (600.0, 800.0),
                [640.0, 800.0],
                Scroll::Vertical,
                Spread::None
            ),
            1.0
        );
        assert_eq!(
            Zoom::PageFit.resolve(
                (600.0, 780.0),
                [6400.0, 800.0],
                Scroll::Vertical,
                Spread::None
            ),
            1.0
        );
        let width =
            |scroll| Zoom::PageWidth.resolve((600.0, 800.0), [640.0, 800.0], scroll, Spread::Odd);
        assert_eq!(
            (width(Scroll::Vertical), width(Scroll::Horizontal)),
            (0.5, 1.0)
        );
    }
}

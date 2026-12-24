//! The pages in small, in a rail at the left that scrolls as the pages do.

use std::ops::Range;

use rune::{Cursor, El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{Open, THUMB_WIDTH, THUMBS, Viewer};
use crate::bars::Of;

const LABEL_HEIGHT: f32 = 24.0;
/// The room for a thumbnail across.
const CELL: f32 = THUMB_WIDTH + 24.0;
const MARGIN: f32 = 12.0;

pub fn view(s: &Viewer, open: &Open, k: &Kit) -> El {
    let rows = ThumbRows::new(s, open);
    let [top, view] = s.thumbs_scroll;
    let near = rows.within(top - view, top + 2.0 * view);
    let sheet = el()
        .key("thumb-sheet")
        .w_full()
        .h(rows.total)
        .children(near.map(|page| {
            thumbnail(s, open, page, thumb_height(s, page), k).absolute(MARGIN, rows.tops[page])
        }))
        .live_offset(&s.side_glide.shift);
    let area = el()
        .key(THUMBS)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .on_wheel(|s: &mut Viewer, e, tx| s.wheel_over_thumbs(&e, tx))
        .on_scroll_offset_state(|s: &mut Viewer, at, tx| s.thumbs_scrolled(at, tx))
        .child(sheet);
    let bar = s.bar(Of::Side);
    // The bar lies over the thumbnails or has room of its own.
    let mut list = col()
        .key("side-area")
        .w(CELL + 2.0 * MARGIN + s.side_room())
        .h_full()
        .pr(s.side_room())
        .child(area);
    if bar.overflows() {
        list = list.child(bar.view(THUMBS, 0.0, k));
    }
    row()
        .key("rail")
        .h_full()
        .fill(k.c.bg_base)
        .border_sides([0.0, 1.0, 0.0, 0.0], k.c.border_base)
        .child(list)
}

fn thumb_height(s: &Viewer, page: usize) -> f32 {
    let (w, h) = s.page_size(page);
    (THUMB_WIDTH * h / w).clamp(20.0, 400.0)
}

/// Where the thumbnails are.
pub struct ThumbRows {
    pub tops: Vec<f32>,
    pub heights: Vec<f32>,
    pub total: f32,
}

impl ThumbRows {
    pub fn new(s: &Viewer, open: &Open) -> Self {
        let mut rows = Self {
            tops: Vec::new(),
            heights: Vec::new(),
            total: 0.0,
        };
        for page in 0..open.doc.page_count() {
            let height = thumb_height(s, page) + LABEL_HEIGHT + 12.0;
            rows.tops.push(rows.total);
            rows.heights.push(height);
            rows.total += height;
        }
        rows
    }

    /// The pages that are at least partly between two heights.
    pub fn within(&self, top: f32, bottom: f32) -> Range<usize> {
        let ends_above = |r: usize| self.tops[r] + self.heights[r] <= top;
        let first = (0..self.tops.len())
            .find(|r| !ends_above(*r))
            .unwrap_or(self.tops.len());
        let last = self.tops.partition_point(|t| *t < bottom);
        first..last.max(first)
    }
}

fn thumbnail(s: &Viewer, open: &Open, page: usize, height: f32, k: &Kit) -> El {
    let current = page == open.current;
    let label = s.page_label(page);
    let mut image = el().size(THUMB_WIDTH, height).fill(k.c.white).border(
        if current { 2.0 } else { 1.0 },
        if current {
            k.c.border_focus
        } else {
            k.c.border_base
        },
    );
    if let Some(drawn) = open
        .thumbs
        .get(&page)
        .filter(|d| d.shot.rotation == s.rotation)
    {
        image = image.pixels(&drawn.pixels);
    }
    let cell = if current {
        col().fill(k.c.layer_02)
    } else {
        col()
    };
    cell.key(format!("thumb-{page}"))
        .w(CELL)
        .py(6.0)
        .center_y()
        .role("button")
        .label(format!("Page {label}"))
        .radius(k.radius.md)
        .hover(k.c.hover)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut Viewer, tx: &mut Tx| s.go_to_page(page, tx))
        .child(image)
        .child(
            text(label)
                .h(LABEL_HEIGHT - 4.0)
                .font(k.ty.small)
                .color(if current {
                    k.c.text_base
                } else {
                    k.c.text_muted
                }),
        )
}

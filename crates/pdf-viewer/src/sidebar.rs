//! Thumbnails, outline, attachments and layers.

use pdf_core::{Action, OutlineItem};
use rune::{Cursor, El, Phase, ScrollSpec, Span, Tx, col, el, icon, rich, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, IconButton, IconButtonVariant, Kit};

use crate::app::{ATTACHMENTS, LAYERS, OUTLINE, Open, Panel, THUMB_WIDTH, THUMBS, Viewer};
use crate::bars::Of;
use crate::icons;
use crate::view::THUMB_CELL;

const LABEL_HEIGHT: f32 = 24.0;
pub const ROW: f32 = 26.0;
/// Shorter outlines are in the window as a whole, for the keyboard and screen readers.
const LONG_OUTLINE: usize = 300;

pub fn view(s: &Viewer, open: &Open, panel: Panel, k: &Kit) -> El {
    let tab = |to: Panel, icon: &'static rune::Icon, name: &str, enabled: bool| {
        IconButton::new(icon)
            .variant(IconButtonVariant::Ghost)
            .label(name)
            .help(name)
            .pressed(panel == to)
            .disabled(!enabled)
            .on_press(move |s: &mut Viewer| s.show_panel(Some(to)))
            .build(k)
            .key(format!("panel-{to:?}"))
    };
    let tabs = row()
        .px(8.0)
        .py(6.0)
        .gap(4.0)
        .child(tab(
            Panel::Thumbnails,
            &icons::THUMBNAILS,
            "Thumbnails",
            true,
        ))
        .child(tab(
            Panel::Outline,
            &icons::OUTLINE,
            "Document Outline",
            !open.outline.is_empty(),
        ))
        .child(tab(
            Panel::Attachments,
            &icons::ATTACHMENT,
            "Attachments",
            !open.attachments.is_empty(),
        ))
        .child(tab(
            Panel::Layers,
            &icons::LAYERS,
            "Layers",
            !open.layers.is_empty(),
        ));
    let body = match panel {
        Panel::Thumbnails => thumbnails(s, open, k),
        Panel::Outline => outline(s, open, k),
        Panel::Attachments => attachments(s, open, k),
        Panel::Layers => layers(s, open, k),
    };
    let edge = el()
        .key("sidebar-edge")
        .w(5.0)
        .h_full()
        .cursor(Cursor::ResizeEw)
        .on_drag(|s: &mut Viewer, drag, tx| {
            if drag.phase == Phase::Down {
                drag.data = s.panel_width;
            } else {
                s.panel_width = (drag.data + drag.x - drag.start_x).clamp(170.0, 480.0);
                tx.instant();
            }
        });
    row()
        .key("sidebar")
        .h_full()
        .fill(k.c.bg_base)
        .border_sides([0.0, 1.0, 0.0, 0.0], k.c.border_base)
        .child(
            col()
                .w(s.panel_width)
                .h_full()
                .child(tabs)
                .child(body.grow(1.0).min_h(0.0)),
        )
        .child(edge)
}

fn thumb_height(s: &Viewer, page: usize) -> f32 {
    let (w, h) = s.page_size(page);
    (THUMB_WIDTH * h / w).clamp(20.0, 400.0)
}

/// Where rows of thumbnails are, each with as many as fit across.
pub struct ThumbRows {
    pub across: usize,
    count: usize,
    pub tops: Vec<f32>,
    pub heights: Vec<f32>,
    pub total: f32,
}

impl ThumbRows {
    pub fn new(s: &Viewer, open: &Open) -> Self {
        let mut rows = Self {
            across: (((s.panel_width - s.side_room()) / THUMB_CELL) as usize).max(1),
            count: open.doc.page_count(),
            tops: Vec::new(),
            heights: Vec::new(),
            total: 0.0,
        };
        for row in 0..rows.count.div_ceil(rows.across) {
            let heights = rows.pages(row).map(|p| thumb_height(s, p));
            let height = heights.fold(0.0, f32::max) + LABEL_HEIGHT + 12.0;
            rows.tops.push(rows.total);
            rows.heights.push(height);
            rows.total += height;
        }
        rows
    }

    fn pages(&self, row: usize) -> std::ops::Range<usize> {
        row * self.across..((row + 1) * self.across).min(self.count)
    }

    /// The rows that are at least partly between two heights.
    fn within(&self, top: f32, bottom: f32) -> std::ops::Range<usize> {
        let ends_above = |r: usize| self.tops[r] + self.heights[r] <= top;
        let first = (0..self.tops.len())
            .find(|r| !ends_above(*r))
            .unwrap_or(self.tops.len());
        let last = self.tops.partition_point(|t| *t < bottom);
        first..last.max(first)
    }

    pub fn pages_within(&self, top: f32, bottom: f32) -> Vec<usize> {
        self.within(top, bottom)
            .flat_map(|r| self.pages(r))
            .collect()
    }
}

fn thumbnails(s: &Viewer, open: &Open, k: &Kit) -> El {
    let rows = ThumbRows::new(s, open);
    let [top, view] = s.thumbs_scroll;
    let mut sheet = el().key("thumb-sheet").w_full().h(rows.total);
    for r in rows.within(top - view, top + 2.0 * view) {
        let mut line = row()
            .key(format!("thumbs-{r}"))
            .absolute(0.0, rows.tops[r])
            .w(s.panel_width)
            .h(rows.heights[r])
            .justify_center();
        for page in rows.pages(r) {
            line = line.child(thumbnail(s, open, page, thumb_height(s, page), k));
        }
        sheet = sheet.child(line);
    }
    let area = list(s, el().key(THUMBS), THUMBS, sheet)
        .on_scroll_offset_state(|s: &mut Viewer, at, tx| s.thumbs_scrolled(at, tx));
    with_bar(s, area, THUMBS, k)
}

/// Puts a scroll bar at the side of a list, over it or in room of its own.
fn with_bar(s: &Viewer, area: El, key: &str, k: &Kit) -> El {
    let bar = s.bar(Of::Side);
    let mut out = col()
        .key("side-area")
        .w_full()
        .pr(s.side_room())
        .child(area.w_full().grow(1.0).min_h(0.0));
    if bar.overflows() {
        out = out.child(bar.view(key, 0.0, k));
    }
    out
}

/// Makes `area` a scrolling list with `sheet` in it.
fn list(s: &Viewer, area: El, key: &'static str, sheet: El) -> El {
    area.scroll(ScrollSpec::default())
        .on_wheel(move |s: &mut Viewer, e, tx| s.wheel_over_side(key, &e, tx))
        .child(sheet.live_offset(&s.side_glide.shift))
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
    col()
        .key(format!("thumb-{page}"))
        .w(THUMB_CELL)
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

/// An outline item that shows, as those it's under are expanded.
pub struct OutlineRow<'a> {
    pub path: Vec<usize>,
    item: &'a OutlineItem,
    expanded: bool,
}

pub fn outline_rows(open: &Open) -> Vec<OutlineRow<'_>> {
    fn add<'a>(
        open: &Open,
        items: &'a [OutlineItem],
        path: &mut Vec<usize>,
        out: &mut Vec<OutlineRow<'a>>,
    ) {
        for (i, item) in items.iter().enumerate() {
            path.push(i);
            let expanded = Viewer::is_expanded(open, path, item);
            out.push(OutlineRow {
                path: path.clone(),
                item,
                expanded,
            });
            if expanded {
                add(open, &item.children, path, out);
            }
            path.pop();
        }
    }
    let mut out = Vec::new();
    add(open, &open.outline, &mut Vec::new(), &mut out);
    out
}

fn outline(s: &Viewer, open: &Open, k: &Kit) -> El {
    let button =
        |key: &'static str, label: &str| Button::new(label).variant(ButtonVariant::Ghost).help(key);
    let mut bar = row().px(8.0).gap(4.0).child(
        button("Find the current page in the outline", "Current")
            .on_press(|s: &mut Viewer, tx: &mut Tx| s.find_in_outline(tx))
            .build(k)
            .key("outline-current"),
    );
    if open.outline.iter().any(|i| !i.children.is_empty()) {
        for (label, to) in [("Expand All", true), ("Collapse All", false)] {
            bar = bar.child(
                Button::new(label)
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut Viewer| s.expand_outline(to))
                    .build(k)
                    .key(label),
            );
        }
    }
    let rows = outline_rows(open);
    let [top, view] = s.outline_scroll;
    let near = |i: usize| {
        let y = i as f32 * ROW;
        rows.len() <= LONG_OUTLINE || y + ROW > top - view && y < top + 2.0 * view.max(600.0)
    };
    let sheet = el()
        .key("outline-sheet")
        .w_full()
        .h(rows.len() as f32 * ROW)
        .children(
            rows.iter()
                .enumerate()
                .filter(|(i, _)| near(*i))
                .map(|(i, r)| outline_row(open, r, k).absolute(0.0, i as f32 * ROW)),
        );
    let area = list(s, el().key(OUTLINE), OUTLINE, sheet).on_scroll_offset_state(
        |s: &mut Viewer, at, tx| {
            s.side_scrolled(at, tx.clock());
            s.outline_scroll = [at.offset[1], at.viewport[1]];
        },
    );
    let area = with_bar(s, area, OUTLINE, k).grow(1.0).min_h(0.0);
    col().key("outline-panel").w_full().child(bar).child(area)
}

fn outline_row(open: &Open, row_: &OutlineRow<'_>, k: &Kit) -> El {
    let OutlineRow {
        path,
        item,
        expanded,
    } = row_;
    let id: Vec<String> = path.iter().map(ToString::to_string).collect();
    let id = id.join(".");
    let arrow = if item.children.is_empty() {
        el().size(18.0, ROW)
    } else {
        let path = path.clone();
        el().key(format!("outline-toggle-{id}"))
            .size(18.0, ROW)
            .center()
            .role("button")
            .label(if *expanded { "Collapse" } else { "Expand" })
            .cursor(Cursor::Pointer)
            // With Shift, everything under it as well.
            .on_press(move |s: &mut Viewer, tx: &mut Tx| {
                s.toggle_outline(&path, tx.mods().shift);
            })
            .child(
                icon(
                    if *expanded {
                        &icons::DOWN
                    } else {
                        &icons::RIGHT
                    },
                    12.0,
                )
                .color(k.c.icon_muted),
            )
    };
    let mut font = if item.bold { k.ty.ui_medium } else { k.ty.ui };
    if item.bold {
        font.weight = 700.0;
    }
    let style = if item.italic {
        vec![Span::new(0, item.title.len()).italic()]
    } else {
        Vec::new()
    };
    let title = rich(item.title.clone(), style)
        .font(font)
        .color(k.c.text_base)
        .truncate();
    let mut line = row()
        .key(format!("outline-{id}"))
        .w_full()
        .h(ROW)
        .center_y()
        .child(el().w(4.0 + 12.0 * (path.len() - 1) as f32))
        .child(arrow)
        .child(title.grow(1.0).min_w(0.0))
        .help(item.title.clone());
    if open.outline_at.as_ref() == Some(path) {
        line = line.fill(k.c.layer_02);
    }
    if let Some(action) = item.action.clone() {
        let to = path.clone();
        line = line
            .role("link")
            .label(item.title.clone())
            .hover(k.c.hover)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut Viewer, tx: &mut Tx| {
                if let (Some(open), Action::GoTo(_)) = (&mut s.doc, &action) {
                    open.outline_at = Some(to.clone());
                }
                s.follow(&action, tx);
            });
    }
    line
}

fn attachments(s: &Viewer, open: &Open, k: &Kit) -> El {
    let rows = open.attachments.iter().enumerate().map(|(i, file)| {
        let mut line = col()
            .key(format!("attachment-{i}"))
            .w_full()
            .px(12.0)
            .py(6.0)
            .role("button")
            .label(format!("Save {}", file.name))
            .hover(k.c.hover)
            .cursor(Cursor::Pointer)
            .on_press({
                let file = file.clone();
                move |s: &mut Viewer, tx: &mut Tx| s.save_attachment(&file, tx)
            })
            .child(
                text(file.name.clone())
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .truncate(),
            );
        if !file.description.is_empty() {
            line = line.child(
                text(file.description.clone())
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .wrap(),
            );
        }
        line
    });
    let sheet = col().key("attachment-sheet").w_full().children(rows);
    let area = list(s, col().key(ATTACHMENTS), ATTACHMENTS, sheet)
        .on_scroll_offset_state(|s: &mut Viewer, at, tx| s.side_scrolled(at, tx.clock()));
    with_bar(s, area, ATTACHMENTS, k)
}

fn layers(s: &Viewer, open: &Open, k: &Kit) -> El {
    let rows = open.layers.iter().enumerate().map(|(i, layer)| {
        let name = match layer.id {
            Some(id) => Checkbox::new(open.shown_layers.contains(&id))
                .label(layer.name.clone())
                .on_toggle(move |s: &mut Viewer| s.toggle_layer(id))
                .build(k)
                .key(format!("layer-{i}")),
            // As pdf.js calls a group without a name.
            None if layer.name.is_empty() => {
                let name = "Additional Layers";
                rich(name, vec![Span::new(0, name.len()).italic()])
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
            }
            None => text(layer.name.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        };
        row()
            .key(format!("layer-row-{i}"))
            .w_full()
            .h(ROW)
            .center_y()
            .child(el().w(12.0 + 14.0 * layer.depth as f32))
            .child(name)
    });
    let reset = Button::new("Reset Layers")
        .variant(ButtonVariant::Ghost)
        .help("Go back to the layers the document showed at first")
        .disabled(!s.can_reset_layers())
        .on_press(|s: &mut Viewer| s.reset_layers())
        .build(k)
        .key("layers-reset");
    let sheet = col()
        .key("layer-sheet")
        .w_full()
        .child(row().px(8.0).child(reset))
        .children(rows);
    let area = list(s, col().key(LAYERS), LAYERS, sheet)
        .on_scroll_offset_state(|s: &mut Viewer, at, tx| s.side_scrolled(at, tx.clock()));
    with_bar(s, area, LAYERS, k)
}

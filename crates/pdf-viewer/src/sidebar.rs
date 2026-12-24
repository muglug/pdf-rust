//! Thumbnails, outline, attachments and layers.

use pdf_core::OutlineItem;
use rune::{Cursor, El, Phase, ScrollSpec, Span, Tx, col, el, icon, rich, row, text};
use rune_kit::{Checkbox, IconButton, IconButtonVariant, Kit};

use crate::app::{Open, Panel, THUMB_WIDTH, Viewer};
use crate::icons;
use crate::view::THUMB_CELL;

const LABEL_HEIGHT: f32 = 24.0;
const ROW: f32 = 26.0;

pub fn view(s: &Viewer, open: &Open, panel: Panel, k: &Kit) -> El {
    let tab = |to: Panel, icon: &'static rune::Icon, name: &str, enabled: bool| {
        IconButton::new(icon)
            .variant(IconButtonVariant::Ghost)
            .label(name)
            .help(name)
            .pressed(panel == to)
            .disabled(!enabled)
            .on_press(move |s: &mut Viewer| s.panel = Some(to))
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
        Panel::Outline => outline(open, k),
        Panel::Attachments => attachments(open, k),
        Panel::Layers => layers(open, k),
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

/// Rows of as many thumbnails as fit across.
fn thumbnails(s: &Viewer, open: &Open, k: &Kit) -> El {
    let across = ((s.panel_width / THUMB_CELL) as usize).max(1);
    let count = open.doc.page_count();
    let height = |page: usize| {
        let (w, h) = s.page_size(page);
        (THUMB_WIDTH * h / w).clamp(20.0, 400.0)
    };
    let rows: Vec<f32> = (0..count.div_ceil(across))
        .map(|r| {
            let pages = r * across..((r + 1) * across).min(count);
            pages.map(height).fold(0.0, f32::max) + LABEL_HEIGHT + 12.0
        })
        .collect();
    let tops: Vec<f32> = rows
        .iter()
        .scan(0.0, |y, h| {
            let top = *y;
            *y += h;
            Some(top)
        })
        .collect();
    let total: f32 = rows.iter().sum();
    let [top, view] = s.thumbs_scroll;
    let mut sheet = el().key("thumb-sheet").w_full().h(total);
    let near = |r: usize| tops[r] + rows[r] > top - view && tops[r] < top + 2.0 * view;
    for r in (0..rows.len()).filter(|r| near(*r)) {
        let mut line = row()
            .key(format!("thumbs-{r}"))
            .absolute(0.0, tops[r])
            .w(s.panel_width)
            .h(rows[r])
            .justify_center();
        for page in r * across..((r + 1) * across).min(count) {
            line = line.child(thumbnail(s, open, page, height(page), k));
        }
        sheet = sheet.child(line);
    }
    el().key("thumbs")
        .w_full()
        .scroll(ScrollSpec::default())
        .on_scroll_offset_state(move |s: &mut Viewer, at, tx| {
            let (top, bottom) = (at.offset[1], at.offset[1] + at.viewport[1]);
            s.thumbs_scroll = [at.offset[1], at.viewport[1]];
            let shown = (0..rows.len()).filter(|r| tops[*r] + rows[*r] > top && tops[*r] < bottom);
            s.set_thumbs_in_view(
                shown
                    .flat_map(|r| r * across..((r + 1) * across).min(count))
                    .collect(),
            );
            tx.instant();
        })
        .child(sheet)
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

fn outline(open: &Open, k: &Kit) -> El {
    let mut list = col()
        .key("outline")
        .w_full()
        .py(4.0)
        .scroll(ScrollSpec::default());
    let mut rows = Vec::new();
    outline_rows(open, &open.outline, &mut Vec::new(), k, &mut rows);
    list = list.children(rows);
    list
}

fn outline_rows(
    open: &Open,
    items: &[OutlineItem],
    path: &mut Vec<usize>,
    k: &Kit,
    out: &mut Vec<El>,
) {
    for (i, item) in items.iter().enumerate() {
        path.push(i);
        let expanded = item.open != open.toggled.contains(path);
        let id = path
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(".");
        let arrow = if item.children.is_empty() {
            el().size(18.0, ROW)
        } else {
            let path = path.clone();
            el().key(format!("outline-toggle-{id}"))
                .size(18.0, ROW)
                .center()
                .role("button")
                .label(if expanded { "Collapse" } else { "Expand" })
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut Viewer| {
                    if let Some(open) = &mut s.doc
                        && !open.toggled.remove(&path)
                    {
                        open.toggled.insert(path.clone());
                    }
                })
                .child(
                    icon(
                        if expanded {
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
        if let Some(action) = item.action.clone() {
            line = line
                .role("link")
                .label(item.title.clone())
                .hover(k.c.hover)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut Viewer, tx: &mut Tx| s.follow(&action, tx));
        }
        out.push(line);
        if expanded {
            outline_rows(open, &item.children, path, k, out);
        }
        path.pop();
    }
}

fn attachments(open: &Open, k: &Kit) -> El {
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
            .on_press(move |s: &mut Viewer, tx: &mut Tx| s.save_attachment(i, tx))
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
    col()
        .key("attachments")
        .w_full()
        .scroll(ScrollSpec::default())
        .children(rows)
}

fn layers(open: &Open, k: &Kit) -> El {
    let rows = open.layers.iter().enumerate().map(|(i, layer)| {
        let name = match layer.id {
            Some(id) => Checkbox::new(open.shown_layers.contains(&id))
                .label(layer.name.clone())
                .on_toggle(move |s: &mut Viewer| s.toggle_layer(id))
                .build(k)
                .key(format!("layer-{i}")),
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
    col()
        .key("layers")
        .w_full()
        .scroll(ScrollSpec::default())
        .children(rows)
}

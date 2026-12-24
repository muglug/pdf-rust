//! The window: toolbar, pages, find bar and messages.

use std::f32::consts::{FRAC_PI_2, PI};

use pdf_core::{Action, FieldKind, NamedAction, Rotation};
use rune::{
    ChromeInsets, Color, Cursor, Cx, Drag, El, Key, LiveRegion, OverscrollBehavior, Phase,
    Shortcut, SystemContrast, TextStyle, Tx, WheelEvent, col, el, oklcha, positioned_text, row,
    text, text_input,
};
use rune_kit::{
    Button, ButtonVariant, IconButton, IconButtonVariant, Kit, Menu, MenuItem, Select, TextInput,
};

use crate::access::{self, Control, Node, Role};
use crate::app::{
    ColorChoice, FIND_INPUT, Open, PAGE_INPUT, PAGES, Page, Panel, Popup, SHEET, THUMB_WIDTH,
    Viewer,
};
use crate::bars::{self, Look, Of};
use crate::find::Wrapped;
use crate::icons;
use crate::layout::{CSS_UNITS, Scroll, Spread, Zoom};
use crate::worker::PageColors;
use crate::{dialogs, sidebar};

/// The highlight colours of pdf.js's `web/text_layer_builder.css`.
fn match_color(current: bool) -> Color {
    if current {
        Color::srgba_u8(0, 100, 0, 90)
    } else {
        Color::srgba_u8(180, 0, 170, 64)
    }
}

/// The height of the toolbar.
pub const TOOLBAR: f32 = 44.0;

pub fn view(s: &Viewer, cx: &mut Cx<Viewer>) -> El {
    let mut k = Kit::neutral(cx.system_dark());
    if cx.system_increased_contrast() {
        k = k.increased_contrast();
    }
    let contrast = cx.system_contrast();
    if let Some(theme) = contrast {
        force_colors(&mut k, &theme);
    }
    note_system_colors(s, contrast);
    s.reduced_motion.set(cx.is_reduced_motion());
    s.bar_look.set(Look {
        over: cx.overlay_scroll_bars(),
        rounded: cfg!(target_os = "macos") && !cx.is_full_screen(),
        contrast,
    });
    restyle_bars(s, cx.system_dark());
    // Every control can be reached with Tab, as in a browser.
    cx.web_focus();
    let mut layer = Vec::new();
    let mut root = col().w_full().h_full().fill(k.c.page);
    if s.presenting.is_some() {
        root = root.fill(Color::srgb_u8(0, 0, 0)).child(pages(s, &k));
    } else {
        root = root.child(toolbar(s, cx.chrome_insets(), &k, &mut layer));
        let mut body = row().grow(1.0).min_h(0.0).w_full().items_stretch();
        if let (Some(panel), Some(open)) = (s.panel, &s.doc) {
            body = body.child(sidebar::view(s, open, panel, &k));
        }
        let mut main = el()
            .key("main")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .fill(k.c.bg_deep);
        main = main.child(if s.doc.is_some() {
            pages(s, &k)
        } else {
            welcome(s, &k)
        });
        if s.find.open {
            main = main.child(find_bar(s, &k).absolute(8.0, 8.0));
        }
        if let Some(opening) = s.opening.as_ref().filter(|o| o.slow && s.doc.is_some()) {
            main = main.child(
                opening_note(&opening.name, &k).absolute(16.0, (s.viewport[1] - 52.0).max(0.0)),
            );
        }
        root = root.child(body.child(main));
    }
    if let Some(notice) = &s.notice {
        root = root.child(notice_bar(notice, &k));
    }
    let region = dialogs::Region {
        locale: cx.locale().unwrap_or("en-US").to_owned(),
        hours_24: cx.uses_24_hour_time(),
    };
    dialogs::view(s, &region, &k, &mut layer);
    root.on_drop_files(|s: &mut Viewer, files, _| {
        if let Some(file) = files.first() {
            s.open_path(file);
        }
    })
    .accepts_extensions(&["pdf"])
    .children(layer)
}

/// Paints the controls in the few colours of the system's contrast theme.
fn force_colors(k: &mut Kit, theme: &SystemContrast) {
    k.forced = Some(theme.highlight);
    let c = &mut k.c;
    for ground in [
        &mut c.page,
        &mut c.bg_base,
        &mut c.bg_deep,
        &mut c.layer_01,
        &mut c.layer_02,
        &mut c.layer_03,
        &mut c.layer_04,
        &mut c.surface_base,
        &mut c.surface_float,
        &mut c.bg_button_neutral,
        &mut c.text_inverse,
        &mut c.text_contrast,
        &mut c.icon_contrast,
    ] {
        *ground = theme.window;
    }
    for ink in [
        &mut c.text_base,
        &mut c.text_muted,
        &mut c.text_strong,
        &mut c.text_weak,
        &mut c.icon_base,
        &mut c.icon_muted,
        &mut c.border_muted,
        &mut c.border_base,
        &mut c.border_strong,
        &mut c.bg_contrast,
        &mut c.danger.fg,
    ] {
        *ink = theme.text;
    }
    (c.text_faint, c.icon_faint) = (theme.disabled, theme.disabled);
    c.border_focus = theme.highlight;
    c.text_accent = theme.link;
}

/// Pages follow the system's contrast theme. Drawing them is not for the view to start, so it
/// leaves word and wakes the app.
fn note_system_colors(s: &Viewer, theme: Option<SystemContrast>) {
    let encode = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        let v = if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (v * 255.0).round() as u8
    };
    let rgb = |c: Color| [c.r, c.g, c.b].map(encode);
    let colors = theme.map(|t| PageColors {
        text: rgb(t.text),
        background: rgb(t.window),
    });
    if s.system_colors.replace(colors) != colors
        && let Some(wake) = &s.waker
    {
        wake();
    }
}

fn tool(icon: &'static rune::Icon, name: &str, shortcut: &str) -> IconButton {
    let button = IconButton::new(icon)
        .variant(IconButtonVariant::Ghost)
        .label(name)
        .help(name);
    if shortcut.is_empty() {
        button
    } else {
        button.shortcut(shortcut)
    }
}

/// `window` is what the window's own buttons take at both ends.
fn toolbar(s: &Viewer, window: ChromeInsets, k: &Kit, layer: &mut Vec<El>) -> El {
    let none = s.doc.is_none();
    let (page, count) = (s.current(), s.page_count());
    let left = row()
        .gap(4.0)
        .center_y()
        .child(
            tool(&icons::SIDEBAR, "Toggle Sidebar", "F4")
                .pressed(s.panel.is_some())
                .disabled(none)
                .on_press(toggle_sidebar)
                .build(k)
                .key("sidebar-toggle"),
        )
        .child(
            tool(&icons::SEARCH, "Find in Document", "mod+f")
                .pressed(s.find.open)
                .disabled(none)
                .on_press(|s: &mut Viewer, tx: &mut Tx| {
                    if s.find.open {
                        s.close_find(tx)
                    } else {
                        s.open_find(tx)
                    }
                })
                .build(k)
                .key("find-toggle"),
        )
        .child(
            tool(&icons::UP, "Previous Page", "")
                .disabled(none || page == 0)
                .on_press(|s: &mut Viewer, tx: &mut Tx| _ = s.turn_page(-1, tx))
                .build(k)
                .key("previous"),
        )
        .child(
            tool(&icons::DOWN, "Next Page", "")
                .disabled(none || page + 1 >= count)
                .on_press(|s: &mut Viewer, tx: &mut Tx| _ = s.turn_page(1, tx))
                .build(k)
                .key("next"),
        )
        .child(
            TextInput::new(&s.page_input)
                .label("Page")
                .disabled(none)
                .on_edit(|s: &mut Viewer| &mut s.page_input)
                .on_submit(|s: &mut Viewer, tx: &mut Tx| s.go_to_typed_page(tx))
                .width(Some(52.0))
                .build(k)
                .key(PAGE_INPUT),
        )
        .child(
            text(if none {
                String::new()
            } else {
                page_total(s, page, count)
            })
            .key("page-count")
            .font(k.ty.ui)
            .color(k.c.text_muted),
        );

    let scales = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];
    let mut names: Vec<String> = ["Automatic Zoom", "Actual Size", "Page Fit", "Page Width"]
        .map(String::from)
        .to_vec();
    names.extend(scales.iter().map(|z| percent(*z)));
    let selected = match s.zoom {
        Zoom::Auto => 0,
        Zoom::PageFit => 2,
        Zoom::PageWidth => 3,
        Zoom::Scale(1.0) => 1,
        _ => match scales.iter().position(|z| *z == s.scale) {
            Some(i) => 4 + i,
            None => {
                names.push(percent(s.scale));
                names.len() - 1
            }
        },
    };
    let zooms = Select::new("zoom", &names)
        .current(Some(&names[selected]))
        .label("Zoom")
        .open(s.zoom_menu)
        .on_toggle(|s: &mut Viewer| s.zoom_menu = !s.zoom_menu)
        .on_close(|s: &mut Viewer| s.zoom_menu = false)
        .on_choose(move |s: &mut Viewer, name, tx| {
            s.zoom_menu = false;
            let zoom = match name {
                "Automatic Zoom" => Zoom::Auto,
                "Actual Size" => Zoom::Scale(1.0),
                "Page Fit" => Zoom::PageFit,
                "Page Width" => Zoom::PageWidth,
                _ => match scales.iter().find(|z| percent(**z) == name) {
                    Some(z) => Zoom::Scale(*z),
                    None => return,
                },
            };
            s.set_zoom(zoom, None, tx);
        })
        .build(k, layer);
    let middle = row()
        .gap(4.0)
        .center_y()
        .child(
            tool(&icons::MINUS, "Zoom Out", "mod+-")
                .disabled(none)
                .on_press(|s: &mut Viewer, tx: &mut Tx| s.zoom_by(-1, tx))
                .build(k)
                .key("zoom-out"),
        )
        .child(
            tool(&icons::PLUS, "Zoom In", "mod+=")
                .disabled(none)
                .on_press(|s: &mut Viewer, tx: &mut Tx| s.zoom_by(1, tx))
                .build(k)
                .key("zoom-in"),
        )
        .child(zooms);

    let right = row()
        .gap(4.0)
        .center_y()
        .justify_end()
        .child(
            tool(&icons::OPEN, "Open", "mod+o")
                .on_press(|s: &mut Viewer, tx: &mut Tx| s.ask_for_file(tx))
                .build(k)
                .key("open"),
        )
        .child(
            tool(&icons::PRINT, "Print", "mod+p")
                .disabled(none)
                .on_press(|s: &mut Viewer| s.print())
                .build(k)
                .key("print"),
        )
        .child(
            tool(&icons::SAVE, "Save a Copy", "mod+s")
                .disabled(none)
                .on_press(|s: &mut Viewer, tx: &mut Tx| s.save_copy(tx))
                .build(k)
                .key("save"),
        )
        .child(tools_menu(s, k, layer));

    let room = |buttons: f32| if buttons > 0.0 { buttons + 12.0 } else { 8.0 };
    row()
        .key("toolbar")
        .w_full()
        .h(TOOLBAR)
        .px(8.0)
        .pl(room(window.leading))
        .pr(room(window.trailing))
        .gap(8.0)
        .center_y()
        .window_drag()
        .fill(k.c.bg_base)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_base)
        .child(left.grow(1.0))
        .child(middle)
        .child(right.grow(1.0))
}

pub fn toggle_sidebar(s: &mut Viewer, tx: &mut Tx) {
    if s.doc.is_none() {
        return;
    }
    let has_outline = s.doc.as_ref().is_some_and(|d| !d.outline.is_empty());
    s.show_panel(match s.panel {
        Some(_) => None,
        None if has_outline => Some(Panel::Outline),
        None => Some(Panel::Thumbnails),
    });
    tx.instant();
}

fn page_total(s: &Viewer, page: usize, count: usize) -> String {
    // With labels such as "iv", also say which page that is.
    if s.page_label(page) == (page + 1).to_string() {
        format!("of {count}")
    } else {
        format!("({} of {count})", page + 1)
    }
}

fn percent(scale: f32) -> String {
    format!("{}%", (scale * 100.0).round())
}

fn tools_menu(s: &Viewer, k: &Kit, layer: &mut Vec<El>) -> El {
    type Act = fn(&mut Viewer, &mut Tx);
    let none = s.doc.is_none();
    let item = |label: &str, act: Act| {
        MenuItem::new(label)
            .disabled(none)
            .on_select_tx(move |s: &mut Viewer, tx| {
                s.popup = None;
                act(s, tx);
            })
    };
    let choice = |label: &str, on: bool, act: Act| item(label, act).radio(on);
    let colors = |label: &str, to: ColorChoice| {
        MenuItem::new(label)
            .disabled(none)
            .radio(s.page_colors == to)
            .on_select(move |s: &mut Viewer| {
                s.popup = None;
                s.set_colors(to);
            })
    };
    let one_row = matches!(s.scroll, Scroll::Horizontal);
    Menu::new("tools")
        .label("Tools")
        .trigger(
            tool(&icons::MORE, "Tools", "")
                .expanded(s.popup == Some(Popup::Tools))
                .on_press(|s: &mut Viewer| {
                    s.popup = (s.popup != Some(Popup::Tools)).then_some(Popup::Tools);
                })
                .build(k)
                .key("tools-button"),
        )
        .open(s.popup == Some(Popup::Tools))
        .on_close(|s: &mut Viewer| {
            if s.popup == Some(Popup::Tools) {
                s.popup = None;
            }
        })
        .min_width(220.0)
        .item(
            item("Presentation Mode", |s, tx| s.toggle_presentation(tx))
                .shortcut(keys("mod+alt+p")),
        )
        .separator()
        .item(item("Go to First Page", |s, tx| s.go_to_page(0, tx)).shortcut(keys("home")))
        .item(item("Go to Last Page", |s, tx| s.go_to_page(usize::MAX, tx)).shortcut(keys("end")))
        .item(
            item("Back", |s, tx| s.go(-1, tx))
                .shortcut(keys("mod+["))
                .disabled(!s.can_go(-1)),
        )
        .item(
            item("Forward", |s, tx| s.go(1, tx))
                .shortcut(keys("mod+]"))
                .disabled(!s.can_go(1)),
        )
        .separator()
        .item(item("Rotate Clockwise", |s, tx| s.rotate(true, tx)).shortcut(keys("r")))
        .item(
            item("Rotate Counterclockwise", |s, tx| s.rotate(false, tx)).shortcut(keys("shift+r")),
        )
        .separator()
        .item(
            choice("Text Selection Tool", !s.hand_tool, |s, _| {
                s.hand_tool = false
            })
            .shortcut(keys("s")),
        )
        .item(choice("Hand Tool", s.hand_tool, set_hand_tool).shortcut(keys("h")))
        .item(
            item("Caret Browsing", |s, tx| s.toggle_caret(tx))
                .checked(s.caret)
                .shortcut(keys("F7")),
        )
        .separator()
        .item(colors("Original Page Colors", ColorChoice::Automatic))
        .item(colors("Black on White Pages", ColorChoice::BlackOnWhite))
        .item(colors("White on Black Pages", ColorChoice::WhiteOnBlack))
        .item(colors("Yellow on Black Pages", ColorChoice::YellowOnBlack))
        .separator()
        .item(choice(
            "Page Scrolling",
            s.scroll == Scroll::Page,
            |s, tx| {
                s.set_scroll(Scroll::Page, tx);
            },
        ))
        .item(choice(
            "Vertical Scrolling",
            s.scroll == Scroll::Vertical,
            |s, tx| {
                s.set_scroll(Scroll::Vertical, tx);
            },
        ))
        .item(choice(
            "Horizontal Scrolling",
            s.scroll == Scroll::Horizontal,
            |s, tx| {
                s.set_scroll(Scroll::Horizontal, tx);
            },
        ))
        .item(choice(
            "Wrapped Scrolling",
            s.scroll == Scroll::Wrapped,
            |s, tx| {
                s.set_scroll(Scroll::Wrapped, tx);
            },
        ))
        .separator()
        .item(
            choice("No Spreads", s.spread == Spread::None, |s, tx| {
                s.set_spread(Spread::None, tx)
            })
            .disabled(none || one_row),
        )
        .item(
            choice("Odd Spreads", s.spread == Spread::Odd, |s, tx| {
                s.set_spread(Spread::Odd, tx)
            })
            .disabled(none || one_row),
        )
        .item(
            choice("Even Spreads", s.spread == Spread::Even, |s, tx| {
                s.set_spread(Spread::Even, tx)
            })
            .disabled(none || one_row),
        )
        .separator()
        .item(item("Document Properties…", |s, _| {
            s.popup = Some(Popup::Properties)
        }))
        .build(k, layer)
}

/// A shortcut as the system's own menus write it.
fn keys(shortcut: &str) -> String {
    shortcut
        .parse::<Shortcut>()
        .map_or_else(|_| shortcut.into(), |s| s.keycaps().concat())
}

pub fn set_hand_tool(s: &mut Viewer, tx: &mut Tx) {
    s.hand_tool = true;
    s.caret = false;
    tx.clear_text_selection();
}

fn welcome(s: &Viewer, k: &Kit) -> El {
    let message = if s.opening.is_some() {
        "Opening…"
    } else {
        "Drop a PDF here, or open one."
    };
    let mut out = col()
        .key("welcome")
        .w_full()
        .h_full()
        .center()
        .gap(12.0)
        .child(text(message).font(k.ty.body).color(k.c.text_muted));
    if s.opening.is_none() {
        out = out.child(
            Button::new("Open…")
                .variant(ButtonVariant::Contrast)
                .on_press(|s: &mut Viewer, tx: &mut Tx| s.ask_for_file(tx))
                .build(k)
                .key("welcome-open"),
        );
    }
    out
}

/// Says that another file is being opened while this one stays up.
fn opening_note(name: &str, k: &Kit) -> El {
    row()
        .key("opening")
        .role("status")
        .live_region(LiveRegion::Polite)
        .px(12.0)
        .py(8.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_base)
        .child(
            text(format!("Opening {name}…"))
                .font(k.ty.ui)
                .color(k.c.text_base),
        )
}

fn notice_bar(notice: &str, k: &Kit) -> El {
    row()
        .key("notice")
        .role("alert")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .fill(k.c.layer_02)
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_base)
        .child(
            text(notice)
                .font(k.ty.ui)
                .color(k.c.text_base)
                .grow(1.0)
                .wrap(),
        )
        .child(
            Button::new("Dismiss")
                .on_press(|s: &mut Viewer| s.notice = None)
                .build(k)
                .key("dismiss"),
        )
}

fn pages(s: &Viewer, k: &Kit) -> El {
    let Some(open) = &s.doc else { return el() };
    let [w, h] = open.layout.size;
    let mut sheet = el()
        .key(SHEET)
        .size(w, h)
        .live_offset(&s.glide.shift)
        .selection_group(true)
        .caret_browsing(s.caret && s.presenting.is_none())
        .caret_on_pointer_focus()
        .no_focus_ring();
    for &page in &open.mounted {
        if let Some(Some(rect)) = open.layout.pages.get(page) {
            sheet = sheet.child(page_view(s, open, page, *rect, k));
        }
    }
    let mut area = el()
        .key(PAGES)
        .w_full()
        .h_full()
        .scroll_xy()
        // Without this, Rune ignores a sideways pull that starts at the edge of a page.
        .overscroll_behavior_x(if w > s.viewport[0] + 0.5 {
            OverscrollBehavior::Contain
        } else {
            OverscrollBehavior::Auto
        })
        .label("Document")
        .on_scroll_offset_state(|s: &mut Viewer, at, tx| s.on_scroll(at, tx))
        .on_magnify(|s: &mut Viewer, e, tx| {
            if s.doc.is_none() || s.presenting.is_some() {
                return false;
            }
            s.pinch(1.0 + e.delta, [e.x, e.y], tx);
            true
        })
        .on_selection_change(|s: &mut Viewer, change, _| {
            if let Some(open) = &mut s.doc {
                open.selection = change.selection().and_then(|selection| {
                    let mut pages = selection
                        .texts()
                        .iter()
                        .filter_map(|t| t.key()?.strip_prefix("text-")?.parse().ok());
                    let first = pages.next()?;
                    Some((first, pages.next_back().unwrap_or(first)))
                });
            }
        })
        .on_any_press(|s: &mut Viewer, _, _, tx| match &mut s.doc {
            Some(open) if open.all_selected => open.all_selected = false,
            _ => tx.live_only(),
        })
        .child(sheet);
    if let Some(lang) = open.lang.as_deref() {
        area = area.lang(lang);
    }
    let begin = |s: &mut Viewer, e: WheelEvent, tx: &mut Tx| s.wheel_over_pages(&e, tx);
    if s.presenting.is_some() {
        area.on_press(|s: &mut Viewer, tx: &mut Tx| {
            let by = if tx.mods().shift { -1 } else { 1 };
            s.turn_page(by, tx);
        })
        .on_pointer_move_local(|s: &mut Viewer, _, tx| {
            s.pointer_moves(tx);
            tx.live_only();
        })
        .on_wheel(|s: &mut Viewer, e, tx| {
            s.wheel_turns(&e, tx);
            true
        })
    } else {
        if s.hand_tool {
            area = area.cursor(Cursor::Grab).on_drag(pan);
        }
        with_bars(s, area.on_wheel(begin), k)
    }
}

/// Puts scroll bars at the side of the pages and below them. Those that always show have a strip
/// of their own there, which ends the pages and their shadows.
fn with_bars(s: &Viewer, area: El, k: &Kit) -> El {
    let [right, below] = s.bar_rooms();
    let mut out = el()
        .key("pages-area")
        .w_full()
        .h_full()
        .pr(right)
        .pb(below)
        .child(area);
    let strip = |key: &'static str| el().key(key).fill(k.c.bg_base);
    if right > 0.0 {
        let at = strip("strip").w(right);
        out = out.child(at.pin(None, Some(0.0), Some(0.0), Some(0.0)));
    }
    if below > 0.0 {
        let at = strip("strip-x").h(below);
        out = out.child(at.pin(Some(0.0), None, Some(0.0), Some(0.0)));
    }
    for (of, other) in [(Of::Pages, below), (Of::PagesAcross, right)] {
        let bar = s.bar(of);
        if bar.overflows() {
            out = out.child(bar.view(PAGES, other, k));
        }
    }
    out
}

/// Tells the scroll bars how they look, and where they are.
fn restyle_bars(s: &Viewer, dark: bool) {
    let look = s.bar_look.get();
    s.follow_bars(None);
    let overflows = |of: Of| s.bar(of).overflows();
    let (down, across) = (overflows(Of::Pages), overflows(Of::PagesAcross));
    // Short of the other bar, if that doesn't have its own room, or of the window's corner.
    let end = |other: bool| match (other, look.over) {
        (true, true) => bars::ROOM,
        (true, false) => 0.0,
        (false, _) => bars::corner(look),
    };
    let start = if s.panel.is_some() {
        0.0
    } else {
        bars::corner(look)
    };
    s.bar(Of::Pages).restyle(look, dark, [0.0, end(across)]);
    s.bar(Of::PagesAcross)
        .restyle(look, dark, [start, end(down)]);
    s.bar(Of::Side).restyle(look, dark, [0.0; 2]);
}

/// Drags the pages about with the hand tool.
fn pan(s: &mut Viewer, drag: &mut Drag, tx: &mut Tx) {
    if drag.phase == Phase::Down {
        drag.data_xy = s.offset;
        return;
    }
    let [x, y] = drag.data_xy;
    let to = [x - (drag.x - drag.start_x), y - (drag.y - drag.start_y)];
    s.scroll_by_hand(to, tx);
}

fn page_view(s: &Viewer, open: &Open, page: usize, [x, y, w, h]: [f32; 4], k: &Kit) -> El {
    let paper = srgb(s.colors().map_or([255; 3], |c| c.background));
    let mut out = el()
        .key(format!("page-{page}"))
        .absolute(x, y)
        .size(w, h)
        .role("region")
        .label(format!("Page {}", s.page_label(page)))
        .fill(paper)
        .shadow(1.0, 6.0, k.c.black.alpha(0.25));
    if let Some(drawn) = open
        .drawn
        .get(&page)
        .filter(|d| d.shot.rotation == s.rotation)
    {
        out = out.child(
            el().key("image")
                .a11y_hidden()
                .absolute(0.0, 0.0)
                .size(w, h)
                .pixels(&drawn.pixels),
        );
    } else if s.loading {
        out = out.child(
            el().key("loading")
                .absolute(0.0, 0.0)
                .size(w, h)
                .center()
                .child(text("Loading…").color(srgb(s.colors().map_or([90; 3], |c| c.text)))),
        );
    }
    let px = s.scale * CSS_UNITS;
    if let Some(detail) = open.details.get(&page)
        && detail.shot.rotation == s.rotation
        && let Some(r) = detail.shot.region
    {
        // Pixels of the tile per point on screen, which differs from the display's while zooming.
        let d = detail.shot.scale / px;
        out = out.child(
            el().key("detail")
                .a11y_hidden()
                .absolute(r.x as f32 / d, r.y as f32 / d)
                .size(f32::from(r.width) / d, f32::from(r.height) / d)
                .pixels(&detail.pixels),
        );
    }
    let Some(content) = open.pages.get(&page) else {
        return out;
    };

    let mark = |[x, y, w, h]: [f32; 4], color: Color| el().absolute(x, y).size(w, h).fill(color);
    if open.all_selected {
        let all = 0..content.contents.text.rects().len();
        for rect in content.contents.text.range_rects(all) {
            out = out.child(mark(s.on_page(page, rect), selection_color()));
        }
    }
    for (rect, current) in s.match_rects(page) {
        let mut mark = mark(rect, match_color(current));
        if let Some(colors) = s.colors() {
            // A tint may not show on these.
            mark = mark.border(if current { 3.0 } else { 1.0 }, srgb(colors.text));
        }
        out = out.child(mark);
    }
    // A document that says how it's structured is read by that, except with the caret, which
    // needs the text as it is.
    let structured = content.access.tagged && !s.caret;
    let selectable = !s.hand_tool && s.presenting.is_none();
    if selectable && !content.contents.text.is_empty() {
        // Turned as a whole, so that dragging still follows the direction of the text.
        let (tw, th) = s.rotation.size((w, h));
        let layer = positioned_text(&content.layer);
        let layer = if structured {
            layer.a11y_hidden()
        } else {
            layer
        };
        out = out.child(
            layer
                .key(format!("text-{page}"))
                .absolute((w - tw) / 2.0, (h - th) / 2.0)
                .size(tw, th)
                .rotate(match s.rotation {
                    Rotation::None => 0.0,
                    Rotation::Quarter => FRAC_PI_2,
                    Rotation::Half => PI,
                    Rotation::ThreeQuarter => -FRAC_PI_2,
                })
                .selection_color(selection_color())
                // Dark mode would make it white, but not the page.
                .caret_color(srgb(s.colors().map_or([0; 3], |c| c.text))),
        );
    }
    let reading = Reading { s, page, content };
    if structured || !content.access.tagged {
        for (i, node) in content.access.nodes.iter().enumerate() {
            out = out.child(reading.element(node, i, [0.0; 2]));
        }
    }
    if !selectable && !structured {
        // The text layer isn't there to be read.
        let all = 0..content.contents.text.rects().len();
        let words = content.contents.text.prose(&[all]);
        if !words.is_empty() {
            out = out.child(
                el().key("words")
                    .absolute(0.0, 0.0)
                    .size(w, h)
                    .role("text")
                    .a11y_value(words),
            );
        }
    }
    for (i, note) in content.contents.notes.iter().enumerate() {
        let read_already = structured && content.access.notes[i];
        let [x, y, w, h] = note.rect.map(|v| v as f32);
        let [x, y, w, h] = s.on_page(page, pdf_core::Rect::new(x, y, w, h));
        let note = el()
            .key(format!("note-{i}"))
            .absolute(x, y)
            .size(w, h)
            .role("note")
            .help(access::note_text(note));
        out = out.child(if read_already {
            note.a11y_hidden()
        } else {
            note
        });
    }
    for (i, attached) in content.contents.files.iter().enumerate() {
        let [x, y, w, h] = s.on_page(page, attached.rect);
        let file = attached.file.clone();
        out = out.child(
            el().key(format!("file-{i}"))
                .absolute(x, y)
                .size(w, h)
                .role("button")
                .label(format!("Save {}", file.name))
                .help(if file.description.is_empty() {
                    file.name.clone()
                } else {
                    format!("{}\n{}", file.name, file.description)
                })
                .cursor(Cursor::Pointer)
                .hover(Color::srgba_u8(255, 255, 0, 50))
                .press_on_return()
                .on_press(move |s: &mut Viewer, tx: &mut Tx| s.save_attachment(&file, tx)),
        );
    }
    for (i, link) in content.contents.links.iter().enumerate() {
        // The structure has the first part of a link it knows.
        let have = usize::from(structured && content.access.links[i]);
        for j in have..link.rects.len() {
            out = out.children(reading.link(i, j, [0.0; 2]));
        }
    }
    out
}

fn srgb([r, g, b]: [u8; 3]) -> Color {
    Color::srgb_u8(r, g, b)
}

/// Puts what [`access`] found on a page into the window.
struct Reading<'a> {
    s: &'a Viewer,
    page: usize,
    content: &'a Page,
}

impl Reading<'_> {
    /// `origin` is where on the page the element it goes in begins.
    fn element(&self, node: &Node, index: usize, origin: [f32; 2]) -> El {
        let [x, y, w, h] = self.s.on_page(self.page, node.rect);
        let place = |e: El| {
            let e = e.absolute(x - origin[0], y - origin[1]).size(w, h);
            if node.rect.is_empty() {
                e.a11y_omit_bounds()
            } else {
                e
            }
        };
        let plain = |role: &'static str| place(el().role(role));
        let mut out = match &node.role {
            Role::Text => plain("text").a11y_value(node.label.clone()),
            Role::Paragraph => plain("paragraph"),
            Role::Heading(level) => plain("heading").level(*level),
            Role::List => plain("list"),
            Role::ListItem => plain("listitem"),
            Role::Table { rows, columns } => plain("table").row_count(*rows).column_count(*columns),
            Role::Row => plain("row").row_index(node.row),
            Role::Cell => plain("cell"),
            Role::ColumnHeader => plain("columnheader"),
            Role::RowHeader => plain("rowheader"),
            Role::Image => plain("image"),
            Role::Figure => plain("figure"),
            Role::Quote => plain("blockquote"),
            Role::Code => plain("code"),
            Role::Note => plain("note"),
            Role::Link(link) => match self.link(*link, 0, origin) {
                Some(link) => link,
                None => plain("text").a11y_value(node.label.clone()),
            },
            Role::Field(control) => place(field(control)),
        };
        if node.column > 0 {
            out = out
                .row_index(node.row)
                .column_index(node.column)
                .row_span(node.row_span)
                .column_span(node.column_span);
        }
        if !matches!(node.role, Role::Text) && !node.label.is_empty() {
            out = out.label(node.label.clone());
        }
        if !node.description.is_empty() {
            out = out.description(node.description.clone());
        }
        if let Some(lang) = &node.lang {
            out = out.lang(lang);
        }
        let key = match node.role {
            Role::Link(i) => format!("link-{i}-0"),
            _ => format!("part-{index}"),
        };
        let children = node.children.iter().enumerate();
        out.key(key)
            .children(children.map(|(i, child)| self.element(child, i, [x, y])))
    }

    /// One of the rectangles of a link. Only the first is a link to screen readers and for Tab.
    fn link(&self, link: usize, part: usize, origin: [f32; 2]) -> Option<El> {
        let link_ = self.content.contents.links.get(link)?;
        let [x, y, w, h] = self.s.on_page(self.page, *link_.rects.get(part)?);
        let action = link_.action.clone();
        // A click turns the page during a presentation, except on links within the document.
        let leads_out = matches!(action, Action::Uri(_) | Action::RemoteFile(_));
        if self.s.presenting.is_some() && leads_out {
            return None;
        }
        let name = describe(self.s, &action);
        let out = el()
            .key(format!("link-{link}-{part}"))
            .absolute(x - origin[0], y - origin[1])
            .size(w, h)
            .role("link")
            .label(name.clone())
            .help(name)
            .cursor(Cursor::Pointer)
            .hover(Color::srgba_u8(255, 255, 0, 50))
            .press_on_return()
            .on_press(move |s: &mut Viewer, tx: &mut Tx| s.follow(&action, tx));
        Some(if part == 0 {
            out
        } else {
            out.focusable(false).a11y_hidden()
        })
    }
}

/// A form field as a control that can be read but not used. The page's image shows it already.
fn field(control: &Control) -> El {
    let button = |role: &'static str| el().role(role);
    let out = match control.kind {
        FieldKind::Text { password: true, .. } => {
            return el().role("group").description("Password field");
        }
        FieldKind::Text { multiline, .. } => {
            let input =
                text_input(&control.value, TextStyle::new(1.0, 400.0)).color(Color::TRANSPARENT);
            if multiline {
                input
            } else {
                input.single_line()
            }
        }
        FieldKind::CheckBox { on } => button("checkbox").checked(on),
        FieldKind::Radio { on } => button("radio").checked(on),
        FieldKind::ComboBox => button("combobox").a11y_value(control.value.text.clone()),
        FieldKind::ListBox => button("listbox").a11y_value(control.value.text.clone()),
        FieldKind::Button => return button("button").aria_disabled(true),
        FieldKind::Signature { .. } => {
            return el()
                .role("group")
                .role_description("signature")
                .description(control.value.text.clone());
        }
    };
    out.read_only(true)
        .required(control.required)
        .focusable(true)
        .keyboard_focus_only()
}

fn selection_color() -> Color {
    oklcha(0.62, 0.19, 255.0, 0.3)
}

/// What a link does, to show before it's followed.
fn describe(s: &Viewer, action: &Action) -> String {
    match action {
        Action::GoTo(to) => format!("Go to page {}", s.page_label(to.page)),
        Action::Uri(url) => url.clone(),
        Action::RemoteFile(name) => name.clone(),
        Action::Attachment(name) => format!("Save {name}"),
        Action::SetLayers(_) => "Show or hide layers".into(),
        Action::Named(name) => match name {
            NamedAction::NextPage => "Go to the next page",
            NamedAction::PreviousPage => "Go to the previous page",
            NamedAction::FirstPage => "Go to the first page",
            NamedAction::LastPage => "Go to the last page",
            NamedAction::Back => "Go back",
            NamedAction::Forward => "Go forward",
            NamedAction::Find => "Find in the document",
            NamedAction::Print => "Print",
            NamedAction::SaveAs => "Save a copy",
        }
        .into(),
    }
}

fn find_bar(s: &Viewer, k: &Kit) -> El {
    let toggle = |label: &str, help: &str, on: bool, flip: fn(&mut Viewer)| {
        Button::new(label)
            .variant(ButtonVariant::Ghost)
            .pressed(on)
            .help(help)
            .on_press(move |s: &mut Viewer| flip(s))
            .build(k)
            .key(format!("find-{label}"))
    };
    let (at, total) = s.find.count();
    let status = if s.find.query.text.is_empty() {
        String::new()
    } else if s.find.not_found {
        "Phrase not found".into()
    } else {
        match s.find.wrapped {
            Some(Wrapped::End) => format!("{at} of {total}, from top"),
            Some(Wrapped::Start) => format!("{at} of {total}, from bottom"),
            None if at == 0 => "Searching…".into(),
            None if s.find.is_searching() => format!("{at} of {total}…"),
            None => format!("{at} of {total}"),
        }
    };
    let options = s.find.options;
    let button = |icon, name: &str, shortcut: &str, act: fn(&mut Viewer, &mut Tx)| {
        tool(icon, name, shortcut)
            .on_press(move |s: &mut Viewer, tx: &mut Tx| act(s, tx))
            .build(k)
            .key(name.to_owned())
    };
    let bar = row()
        .gap(2.0)
        .center_y()
        .child(
            TextInput::new(&s.find.query)
                .label("Find")
                .placeholder("Find in document…")
                .width(Some(240.0))
                .on_edit(|s: &mut Viewer| &mut s.find.query)
                .on_change(|s: &mut Viewer, _: &mut Tx| s.query_changed())
                .on_key_preview(|s: &mut Viewer, e, tx| {
                    match e.key {
                        Key::Enter => s.find_next(e.mods.shift, tx),
                        Key::Escape => s.close_find(tx),
                        _ => return false,
                    }
                    true
                })
                .build(k)
                .key(FIND_INPUT),
        )
        .child(button(
            &icons::UP,
            "Previous Match",
            "shift+mod+g",
            |s, tx| s.find_next(true, tx),
        ))
        .child(button(&icons::DOWN, "Next Match", "mod+g", |s, tx| {
            s.find_next(false, tx)
        }))
        .child(button(k.glyph.close, "Close", "", |s, tx| s.close_find(tx)));
    let toggles = row()
        .gap(2.0)
        .center_y()
        .child(toggle(
            "All",
            "Highlight all matches",
            s.find.highlight_all,
            |s| {
                s.find.highlight_all = !s.find.highlight_all;
            },
        ))
        .child(toggle("Aa", "Match case", options.match_case, |s| {
            s.find.options.match_case ^= true;
            s.query_changed();
        }))
        .child(toggle(
            "Áá",
            "Match diacritics",
            options.match_diacritics,
            |s| {
                s.find.options.match_diacritics ^= true;
                s.query_changed();
            },
        ))
        .child(toggle("Word", "Whole words", options.entire_word, |s| {
            s.find.options.entire_word ^= true;
            s.query_changed();
        }))
        .child(
            text(status)
                .key("find-status")
                .role("status")
                .live_region(LiveRegion::Polite)
                .px(6.0)
                .font(k.ty.small)
                .color(if s.find.not_found {
                    k.c.danger.fg
                } else {
                    k.c.text_muted
                }),
        );
    col()
        .key("find-bar")
        .gap(4.0)
        .padding(4.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_base)
        .shadow(4.0, 16.0, k.c.black.alpha(0.2))
        .child(bar)
        .child(toggles)
}

/// Keys nothing else took, as in `onKeyDown` of pdf.js's `web/app.js`.
pub fn on_key(s: &mut Viewer, e: &rune::KeyEvent, tx: &mut Tx) -> bool {
    let (cmd, shift, alt) = (e.mods.cmd, e.mods.shift, e.mods.alt);
    if cmd {
        match &e.key {
            Key::Command('f') => s.open_find(tx),
            Key::Command('g') if alt => tx.focus(PAGE_INPUT, true),
            Key::Command('g') => s.find_next(shift, tx),
            Key::Command('=' | '+') => s.zoom_by(1, tx),
            Key::Command('-') => s.zoom_by(-1, tx),
            Key::Command('0') => s.set_zoom(Zoom::Auto, None, tx),
            Key::Command('o') => s.ask_for_file(tx),
            Key::Command('s') => s.save_copy(tx),
            Key::Command('p') if alt => s.toggle_presentation(tx),
            Key::Command('p') => s.print(),
            Key::Command('[') => s.go(-1, tx),
            Key::Command(']') => s.go(1, tx),
            Key::Up if s.doc.is_some() => s.go_to_page(0, tx),
            Key::Down if s.doc.is_some() => s.go_to_page(usize::MAX, tx),
            _ => return false,
        }
        return true;
    }
    if s.doc.is_none() {
        return false;
    }
    let presenting = s.presenting.is_some();
    // Arrow keys turn the page when there is nothing to scroll that way.
    let fits_across = s
        .doc
        .as_ref()
        .is_some_and(|d| d.layout.size[0] <= s.viewport[0] + 1.0);
    let fits_down = s
        .doc
        .as_ref()
        .is_some_and(|d| d.layout.size[1] <= s.viewport[1] + 1.0);
    // With one page to a window, scrolling means turning the page.
    let whole = presenting || s.zoom == Zoom::PageFit;
    let (turns_across, turns_down) = (whole || fits_across, whole || fits_down);
    let by_page = whole || s.scroll == Scroll::Page && fits_down;
    let [x, y] = s.offset;
    match &e.key {
        Key::Escape if presenting => s.toggle_presentation(tx),
        Key::Escape if s.find.open || s.find.active => s.close_find(tx),
        Key::BrowserBack => s.go(-1, tx),
        Key::BrowserForward => s.go(1, tx),
        Key::Left if alt => s.go(-1, tx),
        Key::Right if alt => s.go(1, tx),
        Key::Left if turns_across => _ = s.turn_page(-1, tx),
        Key::Right if turns_across => _ = s.turn_page(1, tx),
        Key::Up | Key::PageUp if turns_down => _ = s.turn_page(-1, tx),
        Key::Down | Key::PageDown if turns_down => _ = s.turn_page(1, tx),
        Key::Backspace if by_page => _ = s.turn_page(-1, tx),
        Key::Enter if by_page => _ = s.turn_page(if shift { -1 } else { 1 }, tx),
        Key::Left => s.scroll_by_hand([x - 40.0, y], tx),
        Key::Right => s.scroll_by_hand([x + 40.0, y], tx),
        Key::Up => s.scroll_by_hand([x, y - 40.0], tx),
        Key::Down => s.scroll_by_hand([x, y + 40.0], tx),
        Key::PageUp => tx.scroll_page(PAGES, -1),
        Key::PageDown => tx.scroll_page(PAGES, 1),
        Key::Home => s.go_to_page(0, tx),
        Key::End => s.go_to_page(usize::MAX, tx),
        Key::Function(4) => toggle_sidebar(s, tx),
        Key::Function(7) => s.toggle_caret(tx),
        Key::Text(c) => match c.as_str() {
            " " if by_page => _ = s.turn_page(if shift { -1 } else { 1 }, tx),
            " " => tx.scroll_page(PAGES, if shift { -1 } else { 1 }),
            "n" | "j" => _ = s.turn_page(1, tx),
            "p" | "k" => _ = s.turn_page(-1, tx),
            "r" => s.rotate(true, tx),
            "R" => s.rotate(false, tx),
            "s" => s.hand_tool = false,
            "h" => set_hand_tool(s, tx),
            _ => return false,
        },
        _ => return false,
    }
    true
}

/// Select All and Copy cover the whole document, including pages that aren't drawn.
pub fn on_key_capture(s: &mut Viewer, e: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if tx.text_focused() || s.doc.is_none() || s.popup.is_some() || s.password.is_some() {
        return false;
    }
    let all_selected = s.doc.as_ref().is_some_and(|d| d.all_selected);
    if e.is_command('a') {
        s.select_all(tx);
        true
    } else if e.is_command('c') && all_selected {
        s.copy_all();
        true
    } else {
        false
    }
}

/// The width a thumbnail takes in the sidebar.
pub const THUMB_CELL: f32 = THUMB_WIDTH + 24.0;

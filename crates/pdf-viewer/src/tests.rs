//! Drives the whole interface without a window, on pdf.js's own test documents.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use pdf_core::{Action, LayerChange, Rotation, SetLayers, Shot};
use rune::a11y::Role;
use rune::{
    Color, Env, GesturePhase, Key, KeyEvent, Mods, PhysicalInput, Runtime, ScrollBars,
    SystemContrast, WheelEvent,
};

use crate::app::{ColorChoice, FIND_INPUT, Open, PAGE_INPUT, PAGES, Viewer};
use crate::layout::{Scroll, Spread, Zoom};
use crate::worker::LayerId;

struct Window {
    rt: Runtime<Viewer>,
}

fn pdf(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../test/pdfs")
        .join(name)
}

impl Window {
    fn empty() -> Self {
        let rt = crate::viewer().headless_runtime((1100.0, 800.0), Env::default());
        let mut window = Self { rt };
        // As on systems that do the coasting. The tests of our own turn it on.
        window.rt.state.glides = false;
        window.rt.state.rail = false;
        window.frames(2);
        window
    }

    /// Opens a document and waits until its first page can be used.
    fn open(name: &str) -> Self {
        let mut window = Self::empty();
        window.rt.state.open_path(&pdf(name));
        window.until("the first page", |s| {
            s.doc
                .as_ref()
                .is_some_and(|d| d.pages.contains_key(&0) && d.drawn.contains_key(&0))
        });
        window.frames(2);
        window
    }

    fn frames(&mut self, count: usize) {
        for _ in 0..count {
            self.rt.frame(1.0 / 60.0);
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&Viewer) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !done(&self.rt.state) {
            assert!(Instant::now() < deadline, "gave up waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
            self.frames(1);
        }
    }

    fn click(&mut self, key: &str) {
        self.rt.click(key);
        self.frames(2);
    }

    fn key(&mut self, key: Key, mods: Mods) {
        self.rt.key(KeyEvent { key, mods });
        self.frames(2);
    }

    fn command(&mut self, c: char) {
        let mac = cfg!(target_os = "macos");
        self.key(
            Key::Command(c),
            Mods {
                cmd: true,
                logo: mac,
                ctrl: !mac,
                ..Mods::default()
            },
        );
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.key(Key::Text(c.to_string()), Mods::default());
        }
    }

    /// Where some text on a mounted page is in the window, as `[x, y, w, h]`.
    fn text_at(&self, page: usize, needle: &str) -> [f32; 4] {
        let s = &self.rt.state;
        let open = s.doc.as_ref().unwrap();
        let text = &open.pages[&page].contents.text;
        let at = text
            .text()
            .find(needle)
            .unwrap_or_else(|| panic!("no {needle:?} on {page}"));
        let start = text.text()[..at].chars().count();
        let rect = text.range_rects(start..start + needle.chars().count())[0];
        let [x, y, w, h] = s.on_page(page, rect);
        let [px, py, ..] = open.layout.pages[page].unwrap();
        let origin = self
            .rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("pages"));
        let [ox, oy, ..] = origin.unwrap().rect;
        [ox + px + x - s.offset[0], oy + py + y - s.offset[1], w, h]
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.rt.pointer_move(from.0, from.1);
        self.rt.pointer_down(from.0, from.1);
        self.frames(1);
        for i in 1..=4 {
            let t = i as f32 / 4.0;
            self.rt
                .pointer_move(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            self.frames(1);
        }
        self.rt.pointer_up(to.0, to.1);
        self.frames(2);
    }

    /// What a screen reader is given for a page, one element per line, indented by depth.
    fn read_aloud(&self, page: usize) -> String {
        let tree = self.rt.accessibility_tree();
        let nodes: HashMap<_, _> = tree.nodes.iter().map(|(id, n)| (*id, n)).collect();
        let name = format!("Page {}", self.rt.state.page_label(page));
        let page = tree
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Region && n.label() == Some(&name));
        let mut out = String::new();
        let mut stack: Vec<_> = page.map(|(id, _)| (*id, 0)).into_iter().collect();
        while let Some((id, depth)) = stack.pop() {
            let node = nodes[&id];
            stack.extend(node.children().iter().rev().map(|c| (*c, depth + 1)));
            // The letters of a line, which only matter to the text cursor.
            if node.role() == Role::TextRun {
                continue;
            }
            let _ = write!(out, "{}{:?}", "  ".repeat(depth), node.role());
            for (what, value) in [
                ("", node.label()),
                ("= ", node.value()),
                ("description ", node.description()),
                ("lang ", node.language()),
            ] {
                if let Some(value) = value {
                    let _ = write!(out, " {what}{value:?}");
                }
            }
            for (what, value) in [
                ("level", node.level()),
                ("rows", node.row_count()),
                ("columns", node.column_count()),
                ("row", node.row_index()),
                ("column", node.column_index()),
                ("row-span", node.row_span()),
                ("column-span", node.column_span()),
            ] {
                if let Some(value) = value {
                    let _ = write!(out, " {what}={value}");
                }
            }
            if let Some(on) = node.toggled() {
                let _ = write!(out, " {on:?}");
            }
            for (what, on) in [
                ("read-only", node.is_read_only()),
                ("required", node.is_required()),
                ("disabled", node.is_disabled()),
            ] {
                if on {
                    let _ = write!(out, " {what}");
                }
            }
            out.push('\n');
        }
        out
    }

    /// The name of what has the keyboard, as a screen reader is told it.
    fn focused(&self) -> String {
        let tree = self.rt.accessibility_tree();
        let node = tree.nodes.iter().find(|(id, _)| *id == tree.focus);
        node.and_then(|(_, n)| n.label())
            .unwrap_or_default()
            .to_owned()
    }

    /// Two fingers on a trackpad: they land, move by `by` ten times and, if `lift`, let go.
    fn swipe(&mut self, at: (f32, f32), by: (f32, f32), lift: bool) {
        // As the macOS window does for a trackpad; a headless one has no host to say so.
        self.rt.set_trackpad_momentum(true);
        self.rt.core_mut().set_host_trackpad_momentum(true);
        self.rt.pointer_move(at.0, at.1);
        let moves = std::iter::repeat_n((by, GesturePhase::Moved), 10);
        let landing = std::iter::once(((0.0, 0.0), GesturePhase::Began));
        let lifting = lift.then_some(((0.0, 0.0), GesturePhase::Ended));
        for ((dx, dy), phase) in landing.chain(moves).chain(lifting) {
            let event = WheelEvent::new(dx, dy).at(at.0, at.1);
            self.rt.wheel_event(event.phase(phase).precise(true));
            self.frames(1);
        }
    }

    /// A swipe, and what macOS sends after it if inertia is on: moves that fade by themselves, or
    /// that a finger stops.
    fn fling(&mut self, at: (f32, f32), by: (f32, f32), stopped: bool) {
        self.swipe(at, by, false);
        let mut send = |by: (f32, f32), phase| {
            let event = WheelEvent::new(by.0, by.1).at(at.0, at.1);
            self.rt.wheel_event(event.phase(phase).precise(true));
        };
        send((0.0, 0.0), GesturePhase::Ended);
        send(by, GesturePhase::Began);
        self.frames(1);
        let fade: &[f32] = if stopped {
            &[1.0, 0.9]
        } else {
            &[1.0, 0.5, 0.01]
        };
        for k in fade {
            let event = WheelEvent::new(by.0 * k, by.1 * k).at(at.0, at.1);
            self.rt
                .wheel_event(event.phase(GesturePhase::Moved).precise(true));
            self.frames(1);
        }
        let event = WheelEvent::new(0.0, 0.0).at(at.0, at.1);
        self.rt
            .wheel_event(event.phase(GesturePhase::Ended).precise(true));
        self.frames(1);
    }

    fn doc(&self) -> &Open {
        self.rt.state.doc.as_ref().unwrap()
    }

    fn command_key(&mut self, key: Key) {
        let mac = cfg!(target_os = "macos");
        let mods = Mods {
            cmd: true,
            logo: mac,
            ctrl: !mac,
            ..Mods::default()
        };
        self.key(key, mods);
    }

    fn press(&mut self, key: Key) {
        self.key(key, Mods::default());
    }

    fn click_at(&mut self, x: f32, y: f32, shift: bool) {
        let hold = |shift| {
            PhysicalInput::Modifiers(Mods {
                shift,
                ..Mods::default()
            })
        };
        self.rt.physical_input(hold(shift));
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.frames(2);
        self.rt.physical_input(hold(false));
    }

    fn present(&mut self) {
        self.rt.key(KeyEvent {
            key: Key::Command('p'),
            mods: Mods {
                cmd: true,
                alt: true,
                logo: true,
                ..Mods::default()
            },
        });
        self.frames(2);
        assert!(self.rt.state.presenting.is_some());
    }

    fn has(&self, key: &str) -> bool {
        self.rt.find(key).is_some()
    }
}

#[test]
fn opens_a_document_and_shows_it() {
    let w = Window::open("tracemonkey.pdf");
    let s = &w.rt.state;
    assert_eq!((s.page_count(), s.current()), (14, 0));
    assert_eq!(s.scale, 1.25);
    // Only pages near the window are in the tree.
    assert!(w.has("page-0") && !w.has("page-9"));
}

#[test]
fn dragging_selects_text_and_double_click_a_word() {
    let mut w = Window::open("tracemonkey.pdf");
    let [x, y, width, h] = w.text_at(0, "Mozilla Corporation");
    w.drag((x + 1.0, y + h / 2.0), (x + width - 1.0, y + h / 2.0));
    assert_eq!(w.rt.selected_text().as_deref(), Some("Mozilla Corporation"));
    assert_eq!(w.rt.state.doc.as_ref().unwrap().selection, Some((0, 0)));

    let [x, y, _, h] = w.text_at(0, "brendan");
    for _ in 0..2 {
        w.rt.pointer_down(x + 5.0, y + h / 2.0);
        w.rt.pointer_up(x + 5.0, y + h / 2.0);
        w.frames(1);
    }
    assert_eq!(w.rt.selected_text().as_deref(), Some("brendan"));
}

#[test]
fn a_selection_spans_lines_and_survives_scrolling_away() {
    let mut w = Window::open("tracemonkey.pdf");
    let [x, y, _, h] = w.text_at(0, "Trace-based");
    let [x2, y2, w2, h2] = w.text_at(0, "Languages");
    w.drag((x + 1.0, y + h / 2.0), (x2 + w2 - 1.0, y2 + h2 / 2.0));
    let title = "Trace-based Just-in-Time Type Specialization for Dynamic\nLanguages";
    assert_eq!(w.rt.selected_text().as_deref(), Some(title));
    w.key(Key::End, Mods::default());
    assert_eq!(w.rt.state.current(), 13);
    assert_eq!(w.rt.selected_text().as_deref(), Some(title));
}

#[test]
fn select_all_copies_pages_that_were_never_shown() {
    let mut w = Window::open("tracemonkey.pdf");
    let board = rune::clipboard::memory();
    w.rt.use_clipboard(&board);
    w.command('a');
    assert!(w.rt.state.doc.as_ref().unwrap().all_selected);
    w.command('c');
    let deadline = Instant::now() + Duration::from_secs(8);
    while board.content().is_none() && Instant::now() < deadline {
        w.frames(1);
    }
    let copied = board
        .content()
        .expect("something was copied")
        .text()
        .to_owned();
    assert!(copied.starts_with("Trace-based Just-in-Time"));
    assert!(copied.contains("ACM Press"), "text from the last pages");
}

#[test]
fn find_counts_highlights_and_moves_between_matches() {
    let mut w = Window::open("tracemonkey.pdf");
    w.command('f');
    assert!(w.has(FIND_INPUT));
    w.type_text("trace tree");
    w.until("the search", |s| {
        !s.find.is_searching() && s.find.count().0 > 0
    });
    let (at, total) = w.rt.state.find.count();
    assert_eq!(at, 1);
    // The number pdf.js finds; see `examples/find.rs` in pdf-core.
    assert_eq!(total, 42);
    let first = w.rt.state.find.current_match().unwrap();

    // Enter moves on, and the page scrolls to keep the match in view.
    for _ in 0..12 {
        w.key(Key::Enter, Mods::default());
    }
    assert_eq!(w.rt.state.find.count().0, 13);
    let (page, _) = w.rt.state.find.current_match().unwrap();
    assert!(page > first.0);
    let mounted = &w.rt.state.doc.as_ref().unwrap().mounted;
    assert!(
        mounted.contains(&page),
        "page {page} is not among {mounted:?}"
    );
    w.until("the match to be marked", |s| {
        s.match_rects(page).iter().any(|(_, current)| *current)
    });

    w.key(
        Key::Enter,
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    assert_eq!(w.rt.state.find.count().0, 12);

    w.click("find-All");
    assert!(w.rt.state.match_rects(page).len() > 1);
    w.click("find-Aa");
    w.until("the new search", |s| !s.find.is_searching());
    assert!(
        w.rt.state.find.count().1 < total,
        "matching case finds fewer"
    );

    w.key(Key::Escape, Mods::default());
    assert!(!w.rt.state.find.open);
}

#[test]
fn a_missing_phrase_is_reported() {
    let mut w = Window::open("tracemonkey.pdf");
    w.command('f');
    w.type_text("xyzzy");
    w.until("the search", |s| s.find.not_found);
    assert!(w.has("find-status"));
}

#[test]
fn typing_a_page_number_goes_there_and_back_returns() {
    let mut w = Window::open("tracemonkey.pdf");
    w.click(PAGE_INPUT);
    w.command('a');
    w.type_text("7");
    w.key(Key::Enter, Mods::default());
    assert_eq!(w.rt.state.current(), 6);
    assert_eq!(w.rt.state.page_input.text, "7");
    w.command('[');
    assert_eq!(w.rt.state.current(), 0);
    w.command(']');
    assert_eq!(w.rt.state.current(), 6);
}

#[test]
fn zooming_keeps_the_place() {
    let mut w = Window::open("tracemonkey.pdf");
    w.rt.state.zoom = Zoom::Auto;
    w.click("next");
    w.click("next");
    assert_eq!(w.rt.state.current(), 2);
    let before = w.rt.state.scale;
    w.command('=');
    w.command('=');
    assert!(w.rt.state.scale > before);
    assert_eq!(w.rt.state.current(), 2);
    w.command('0');
    assert_eq!((w.rt.state.scale, w.rt.state.current()), (before, 2));
}

#[test]
fn far_in_only_the_part_in_view_is_drawn_sharply() {
    let mut w = Window::open("tracemonkey.pdf");
    for _ in 0..20 {
        w.command('=');
    }
    assert!(w.rt.state.scale > 8.0);
    let sharp = |s: &Viewer| {
        let area = s.view_area();
        let open = s.doc.as_ref().unwrap();
        let tiles = open.tiles.get(&0).map_or(&[][..], Vec::as_slice);
        let needed = s.tile_shots(0, area);
        !needed.is_empty() && needed.iter().all(|n| tiles.iter().any(|t| t.shot == *n))
    };
    w.until("the sharp part", sharp);
    let tiles = |w: &Window| -> Vec<Shot> {
        let open = w.rt.state.doc.as_ref().unwrap();
        open.tiles[&0].iter().map(|t| t.shot).collect()
    };
    let before = tiles(&w);
    let scale = w.rt.state.scale;
    for shot in &before {
        let r = shot.region.unwrap();
        assert!(u32::from(r.width) <= 4096 && u32::from(r.height) <= 2048);
        assert_eq!(
            shot.scale, before[0].scale,
            "at {scale}, none are left of other zooms"
        );
    }
    // Those of the whole page cover it exactly.
    let [_, _, width, height] = w.rt.state.doc.as_ref().unwrap().layout.pages[0].unwrap();
    let all = w.rt.state.tile_shots(0, [-1e4, -1e4, 1e5, 1e5]);
    let size = |s: &Shot| {
        let r = s.region.unwrap();
        u64::from(r.width) * u64::from(r.height)
    };
    let page = width.ceil() as u64 * height.ceil() as u64;
    assert_eq!(all.iter().map(size).sum::<u64>(), page);
    // Scrolling a little keeps those there are.
    w.rt.wheel_event(WheelEvent::new(0.0, 40.0).at(500.0, 400.0));
    w.frames(2);
    w.until("the sharp part", sharp);
    let after = tiles(&w);
    assert!(before.iter().filter(|s| after.contains(s)).count() * 2 > before.len());
    // Where the whole page is sharp, none are left on top of it.
    w.command('0');
    assert!(w.rt.state.tile_shots(0, w.rt.state.view_area()).is_empty());
    w.until("the tiles to go", |s| {
        s.doc.as_ref().unwrap().tiles.is_empty()
    });
}

#[test]
fn text_stays_selectable_when_rotated() {
    let mut w = Window::open("tracemonkey.pdf");
    w.key(Key::Text("r".into()), Mods::default());
    assert_eq!(w.rt.state.rotation, Rotation::Quarter);
    let [x, y, width, h] = w.text_at(0, "Mozilla Corporation");
    assert!(h > width, "the line now runs down the page");
    w.drag((x + width / 2.0, y + 1.0), (x + width / 2.0, y + h - 1.0));
    assert_eq!(w.rt.selected_text().as_deref(), Some("Mozilla Corporation"));
}

#[test]
fn scroll_and_spread_modes() {
    let mut w = Window::open("tracemonkey.pdf");
    w.rt.state.scroll = Scroll::Page;
    w.key(Key::Text("n".into()), Mods::default());
    assert_eq!(w.rt.state.current(), 1);
    let shown = |w: &Window| w.rt.state.doc.as_ref().unwrap().mounted.clone();
    assert_eq!(shown(&w), [1]);
    w.rt.state.spread = Spread::Even;
    w.key(Key::Text("n".into()), Mods::default());
    assert_eq!(shown(&w), [3, 4]);
}

#[test]
fn a_password_is_asked_for_until_it_is_right() {
    let mut w = Window::empty();
    w.rt.state.open_path(&pdf("issue6010_1.pdf"));
    w.until("the prompt", |s| s.password.is_some());
    w.frames(3);
    w.type_text("no");
    w.key(Key::Enter, Mods::default());
    w.until("the second prompt", |s| {
        s.password.as_ref().is_some_and(|p| p.wrong)
    });
    w.frames(3);
    w.type_text("abc");
    w.key(Key::Enter, Mods::default());
    w.until("the document", |s| s.doc.is_some());
    assert!(w.rt.state.password.is_none());
}

#[test]
fn an_encrypted_attachment_asks_for_its_password_when_saved() {
    let mut w = Window::open("auth-event-ef-open.pdf");
    assert!(w.rt.state.password.is_none());
    let file = w.doc().attachments[0].clone();
    w.rt.state.save_attachment(&file, &mut rune::Tx::default());
    w.rt.invalidate();
    w.frames(2);
    assert!(w.has("password-input"));
    w.type_text("no");
    w.key(Key::Enter, Mods::default());
    w.until("the second prompt", |s| {
        s.password.as_ref().is_some_and(|p| p.wrong)
    });
    w.frames(3);
    w.type_text("000000");
    w.key(Key::Enter, Mods::default());
    w.until("the attachment", |s| s.password.is_none());
    let open = w.rt.state.doc.as_ref().unwrap();
    assert!(!open.locked && open.attachments[0].data.is_some());
}

#[test]
fn a_damaged_file_leaves_the_open_document_alone() {
    let mut w = Window::open("tracemonkey.pdf");
    w.rt.state.open_path(&pdf("poppler-85140-0.pdf"));
    w.until("the message", |s| s.notice.is_some());
    w.frames(2);
    assert!(w.has("notice"));
    assert_eq!(w.rt.state.page_count(), 14);
    w.click("dismiss");
    w.key(Key::End, Mods::default());
    w.until("the last page", |s| {
        s.doc.as_ref().unwrap().drawn.contains_key(&13)
    });
}

/// As a link in the document can.
fn toggle_layer(w: &mut Window, layer: LayerId) {
    let to = SetLayers {
        changes: vec![(LayerChange::Toggle, layer)],
        keep_radio_groups: true,
    };
    w.rt.state
        .follow(&Action::SetLayers(to), &mut rune::Tx::default());
}

#[test]
fn hiding_a_layer_redraws_the_page_and_drops_its_text() {
    let mut w = Window::open("issue269_2.pdf");
    let count = |w: &Window| {
        w.rt.state.doc.as_ref().unwrap().pages[&0]
            .contents
            .text
            .text()
            .chars()
            .count()
    };
    let text = count(&w);
    let layers = w.doc().doc.layers();
    let hidden = layers.iter().filter(|l| !l.visible);
    let ids: Vec<_> = hidden.filter_map(|l| l.id).collect();
    assert!(!ids.is_empty());
    for id in ids {
        toggle_layer(&mut w, id);
    }
    w.until("the text of the layers just shown", |s| {
        let open = s.doc.as_ref().unwrap();
        let now = open.pages[&0].contents.text.text().chars().count();
        now > text && open.drawn[&0].shot.scale > 0.0
    });
}

#[test]
fn the_rail_of_thumbnails_opens_and_leads_to_pages() {
    let mut w = Window::open("tracemonkey.pdf");
    w.click("sidebar-toggle");
    assert!(w.rt.state.rail);
    w.until("thumbnails", |s| s.doc.as_ref().unwrap().thumbs.len() >= 3);
    w.click("thumb-2");
    assert_eq!(w.rt.state.current(), 2);
    w.click("sidebar-toggle");
    assert!(!w.rt.state.rail && !w.has("rail"));
}

#[test]
fn presentation_mode_shows_one_page_and_restores_the_view() {
    let mut w = Window::open("tracemonkey.pdf");
    w.rt.state.spread = Spread::Odd;
    w.rt.key(KeyEvent {
        key: Key::Command('p'),
        mods: Mods {
            cmd: true,
            alt: true,
            logo: true,
            ..Mods::default()
        },
    });
    w.frames(2);
    assert!(w.rt.state.presenting.is_some() && !w.has("toolbar"));
    w.key(Key::Text(" ".into()), Mods::default());
    assert_eq!(w.rt.state.current(), 1);
    w.key(Key::Escape, Mods::default());
    assert!(w.has("toolbar"));
    assert_eq!((w.rt.state.spread, w.rt.state.current()), (Spread::Odd, 1));
}

#[test]
fn a_tagged_document_is_read_by_its_structure() {
    let w = Window::open("structure_simple.pdf");
    let expected = r#"
Region "Page 1"
  Heading "Heading 1" lang "en-US" level=0
    Label = "Heading 1" lang "en-US"
  Paragraph lang "en-US"
    Label = "This paragraph 1." lang "en-US"
  Heading "Heading 2" lang "en-US" level=1
    Label = "Heading 2" lang "en-US"
  Paragraph lang "en-US"
    Label = "This paragraph 2." lang "en-US"
"#;
    assert_eq!(w.read_aloud(0), expected.trim_start());
}

#[test]
fn tables_lists_and_formulas_are_read_as_such() {
    let table = Window::open("bug2014080.pdf").read_aloud(0);
    for line in [
        "Table lang \"en\" rows=6 columns=3",
        "RowHeader lang \"en\" row=1 column=0 row-span=1 column-span=1\n        Label = \"Monday\"",
        "Cell lang \"en\" row=1 column=2 row-span=1 column-span=1\n        Label = \"15\"",
    ] {
        assert!(table.contains(line), "no {line} in\n{table}");
    }
    let formulas = Window::open("bug1937438_mml_from_latex.pdf").read_aloud(0);
    for line in [
        "List lang",
        "Label = \"1. a first item;\"",
        "Label = \"Some inline mathematics involving x ∈ R.\"",
        "Label = \"c = the square root of a squared + b squared, end root\"",
    ] {
        assert!(formulas.contains(line), "no {line} in\n{formulas}");
    }
}

#[test]
fn form_fields_are_labelled_controls() {
    let text = Window::open("annotation-text-widget.pdf").read_aloud(0);
    assert!(
        text.contains("TextInput \"Single line, length 10\" = \"Lorem ipsu\" read-only"),
        "{text}"
    );
    let buttons = Window::open("annotation-button-widget.pdf").read_aloud(0);
    assert!(
        buttons.contains("CheckBox \"Check box, checked\" True read-only"),
        "{buttons}"
    );
}

#[test]
fn text_under_the_structure_can_still_be_selected() {
    let mut w = Window::open("structure_simple.pdf");
    let [x, y, width, h] = w.text_at(0, "This paragraph 1.");
    w.drag((x + 1.0, y + h / 2.0), (x + width - 1.0, y + h / 2.0));
    assert_eq!(w.rt.selected_text().as_deref(), Some("This paragraph 1."));
}

#[test]
fn links_can_be_followed_with_the_keyboard() {
    let mut w = Window::open("bug2009627.pdf");
    for _ in 0..8 {
        w.command('=');
    }
    let mut stops = Vec::new();
    for _ in 0..40 {
        w.key(Key::Tab, Mods::default());
        let name = w.focused();
        if name == "1.1 Mathematics" {
            break;
        }
        stops.push(name);
    }
    assert!(stops.iter().any(|n| n == "Zoom In"), "{stops:?}");
    assert!(
        stops.iter().any(|n| n == "1 Document structures"),
        "{stops:?}"
    );
    let before = w.rt.state.offset;
    w.key(Key::Enter, Mods::default());
    w.frames(5);
    assert_ne!(w.rt.state.offset, before, "went to the section");
}

#[test]
fn the_caret_moves_through_the_text_and_selects() {
    let mut w = Window::open("structure_simple.pdf");
    w.key(Key::Function(7), Mods::default());
    w.frames(3);
    assert!(w.rt.state.caret);
    let said = w.rt.take_announcements();
    assert_eq!(said[0].0, "Caret browsing on");
    // The caret needs the text itself, so that is what screen readers get too.
    assert!(!w.read_aloud(0).contains("Heading \""));
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    w.key(Key::Right, Mods::default());
    for _ in 0..4 {
        w.key(Key::Right, shift);
    }
    assert_eq!(w.rt.selected_text().as_deref(), Some("eadi"));
    w.key(Key::Function(7), Mods::default());
    w.frames(3);
    assert!(w.read_aloud(0).contains("Heading \""));
}

#[test]
fn the_caret_scrolls_from_page_to_page() {
    let mut w = Window::open("tracemonkey.pdf");
    w.key(Key::Function(7), Mods::default());
    w.frames(3);
    for _ in 0..400 {
        w.key(Key::Down, Mods::default());
        std::thread::sleep(Duration::from_millis(1));
        if w.rt.state.current() == 2 {
            return;
        }
    }
    panic!("stuck on page {}", w.rt.state.current() + 1);
}

#[test]
fn pages_can_be_drawn_in_other_colors() {
    let mut w = Window::open("structure_simple.pdf");
    let shown = |s: &Viewer| s.doc.as_ref().unwrap().drawn[&0].shot.colors;
    assert_eq!(shown(&w.rt.state), None);
    w.rt.state.set_colors(ColorChoice::YellowOnBlack);
    w.until("yellow text", |s| {
        shown(s).is_some_and(|c| c.text == [255, 255, 0])
    });
    w.rt.state.set_colors(ColorChoice::Automatic);
    w.until("the page's own colors", |s| shown(s).is_none());
    let color = Color::srgb_u8;
    w.rt.set_system_contrast(Some(SystemContrast {
        window: color(32, 32, 32),
        text: color(250, 250, 250),
        highlight: color(0, 255, 255),
        highlight_text: color(0, 0, 0),
        disabled: color(128, 128, 128),
        button: color(32, 32, 32),
        button_text: color(250, 250, 250),
        link: color(255, 255, 0),
    }));
    w.until("the colors of the system", |s| {
        shown(s).is_some_and(|c| c.background == [32, 32, 32] && c.text == [250, 250, 250])
    });
}

/// Writes a document of `count` empty pages, with more in its catalog and on each page.
fn made(name: &str, count: usize, catalog: &str, page: &str, objects: &[&str]) -> PathBuf {
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    let mut add = |number: usize, object: &str| {
        offsets.push((number, out.len()));
        let _ = write!(out, "{number} 0 obj\n{object}\nendobj\n");
    };
    add(1, &format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"));
    let kids: String = (0..count).map(|i| format!("{} 0 R ", 100 + i)).collect();
    add(
        2,
        &format!("<< /Type /Pages /Kids [{kids}] /Count {count} >>"),
    );
    for i in 0..count {
        add(
            100 + i,
            &format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] {page} >>"),
        );
    }
    for (i, object) in objects.iter().enumerate() {
        add(10 + i, object);
    }
    let xref = out.len();
    out += "xref\n0 1\n0000000000 65535 f \n";
    for (number, offset) in offsets {
        let _ = write!(out, "{number} 1\n{offset:010} 00000 n \n");
    }
    let size = 100 + count;
    let _ = write!(
        out,
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    );
    let path = std::env::temp_dir().join(format!("pdf-viewer-{}-{name}.pdf", std::process::id()));
    std::fs::write(&path, out).unwrap();
    path
}

#[test]
fn a_document_laid_out_as_single_pages_still_scrolls() {
    for name in ["basicapi.pdf", "TAMReview.pdf"] {
        let mut w = Window::open(name);
        assert_eq!(
            (w.rt.state.scroll, w.rt.state.spread),
            (Scroll::Vertical, Spread::None)
        );
        let height = w.doc().layout.pages[0].unwrap()[3];
        for _ in 0..40 {
            w.rt.wheel(550.0, 400.0, -height / 40.0);
            w.frames(1);
        }
        w.frames(30);
        assert!(w.rt.state.current() >= 1, "{name}");
    }
}

#[test]
fn giving_up_on_a_password_leaves_the_open_document_working() {
    let mut w = Window::open("tracemonkey.pdf");
    w.rt.state.open_path(&pdf("issue6010_1.pdf"));
    // Meanwhile the first one goes on being drawn.
    w.press(Key::End);
    w.until("the prompt and the last page", |s| {
        s.password.is_some() && s.doc.as_ref().unwrap().drawn.contains_key(&13)
    });
    w.frames(3);
    w.press(Key::Escape);
    assert!(w.rt.state.password.is_none() && w.rt.state.opening.is_none());
    w.rt.state.go_to_page(6, &mut rune::Tx::default());
    w.frames(2);
    w.until("another page", |s| {
        let open = s.doc.as_ref().unwrap();
        open.drawn.contains_key(&6) && open.pages.contains_key(&6)
    });
    assert_eq!(w.rt.state.page_count(), 14);
}

#[test]
fn a_failed_opening_keeps_the_layers_as_they_were() {
    let mut w = Window::open("issue269_2.pdf");
    let all: Vec<_> = w.doc().doc.layers().iter().filter_map(|l| l.id).collect();
    let shown = w.doc().shown_layers.clone();
    for id in all.into_iter().filter(|id| !shown.contains(id)) {
        toggle_layer(&mut w, id);
    }
    let before = w.doc().pages[&0].contents.text.text().len();
    let changed = move |s: &Viewer| {
        let open = s.doc.as_ref().unwrap();
        open.pages[&0].contents.text.text().len() > before
    };
    w.until("the other layers", changed);
    w.rt.state.open_path(&pdf("poppler-85140-0.pdf"));
    w.until("the message", |s| s.notice.is_some());
    w.command('=');
    w.until("the larger page", |s| {
        s.doc.as_ref().unwrap().drawn[&0].shot.scale > 0.0
    });
    w.frames(20);
    assert!(changed(&w.rt.state));
}

#[test]
fn links_and_the_search_outlive_a_change_of_layers() {
    let mut w = Window::open("issue15372.pdf");
    let count = |w: &Window| {
        let contents = &w.doc().pages[&0].contents;
        (contents.links.len(), contents.structure.is_some())
    };
    let before = count(&w);
    w.command('f');
    w.type_text("e");
    w.until("the search", |s| {
        !s.find.is_searching() && s.find.count().0 > 0
    });
    let id = w.doc().doc.layers().iter().find_map(|l| l.id).unwrap();
    toggle_layer(&mut w, id);
    w.until("the other layers", |s| {
        s.doc.as_ref().unwrap().words.is_empty()
    });
    w.until("the new search", |s| {
        !s.find.is_searching() && !s.doc.as_ref().unwrap().pages[&0].stale
    });
    assert_eq!(count(&w), before);
}

#[test]
fn find_again_works_with_the_bar_closed_and_from_where_the_reader_is() {
    let mut w = Window::open("tracemonkey.pdf");
    w.command('f');
    w.type_text("trace");
    w.until("the search", |s| {
        !s.find.is_searching() && s.find.count().0 == 1
    });
    w.press(Key::Escape);
    assert!(w.rt.state.match_rects(0).is_empty());
    w.command('g');
    w.until("the next match", |s| s.find.count().0 == 2);
    assert!(!w.rt.state.find.open && !w.rt.state.match_rects(0).is_empty());

    // After going elsewhere, the next one is the first from there.
    w.press(Key::End);
    w.command('g');
    w.frames(3);
    assert_eq!(w.rt.state.find.current_match().unwrap().0, 13);
    w.press(Key::Escape);
    assert!(w.rt.state.match_rects(13).is_empty());
}

#[test]
fn the_wheel_and_shift_click_turn_pages_in_a_presentation() {
    let mut w = Window::open("tracemonkey.pdf");
    w.present();
    let turn = |w: &mut Window, dy: f32| {
        std::thread::sleep(Duration::from_millis(60));
        w.rt.wheel_event(WheelEvent::new(0.0, dy).at(500.0, 400.0));
        w.frames(1);
        w.rt.state.current()
    };
    // It takes a certain distance, and only counts in one direction.
    assert_eq!(turn(&mut w, -50.0), 0);
    assert_eq!(turn(&mut w, 30.0), 0);
    assert_eq!(turn(&mut w, -50.0), 0);
    assert_eq!(turn(&mut w, -50.0), 1);
    w.rt.wheel_event(WheelEvent::new(0.0, -200.0).at(500.0, 400.0));
    w.frames(1);
    assert_eq!(w.rt.state.current(), 1, "too soon after the last");
    assert_eq!(turn(&mut w, -100.0), 2);
    assert_eq!(turn(&mut w, 100.0), 1);

    w.click_at(500.0, 400.0, false);
    w.frames(1);
    assert_eq!(w.rt.state.current(), 2);
    w.click_at(500.0, 400.0, true);
    w.frames(1);
    assert_eq!(w.rt.state.current(), 1);
    assert!(!w.rt.state.pointer_hidden());
    w.until("the pointer to go", |s| s.pointer_hidden());
    w.rt.pointer_move(300.0, 300.0);
    w.frames(1);
    assert!(!w.rt.state.pointer_hidden());
}

#[test]
fn keys_turn_whole_pages() {
    let mut w = Window::open("tracemonkey.pdf");
    w.command_key(Key::Down);
    assert_eq!(w.rt.state.current(), 13);
    w.command_key(Key::Up);
    assert_eq!(w.rt.state.current(), 0);
    // Not while there is more of the page to scroll to.
    w.press(Key::PageDown);
    w.frames(60);
    assert_eq!(w.rt.state.current(), 0);
    w.rt.state.zoom = Zoom::PageFit;
    w.press(Key::Text("r".into()));
    w.press(Key::Text("R".into()));
    for (i, key) in [Key::Down, Key::PageDown, Key::Text(" ".into()), Key::Right]
        .into_iter()
        .enumerate()
    {
        w.press(key);
        assert_eq!(w.rt.state.current(), i + 1);
    }
    for (i, key) in [Key::Up, Key::PageUp, Key::Backspace, Key::Left]
        .into_iter()
        .enumerate()
    {
        w.press(key);
        assert_eq!(w.rt.state.current(), 3 - i);
    }
}

#[test]
fn thumbnails_follow_the_page_in_view() {
    let mut w = Window::open("tracemonkey.pdf");
    let seen = |w: &Window, page: usize| {
        let rect = |key: &str| {
            let elements = w.rt.elements();
            let found = elements.into_iter().find(|e| e.key.as_deref() == Some(key));
            found.map(|e| e.rect)
        };
        let [_, top, _, height] = rect("thumbs").unwrap();
        rect(&format!("thumb-{page}")).is_some_and(|r| r[1] >= top && r[1] < top + height)
    };
    // Also when the list opens on a page far down.
    w.press(Key::End);
    w.click("sidebar-toggle");
    w.frames(3);
    assert!(seen(&w, 13));
    w.press(Key::Home);
    w.frames(3);
    assert!(seen(&w, 0) && !seen(&w, 13));
    for page in 1..14 {
        w.press(Key::Text("n".into()));
        w.frames(2);
        assert!(seen(&w, page), "page {page}");
    }
}

#[test]
fn a_file_on_a_page_can_be_saved_from_there() {
    let w = Window::open("annotation-fileattachment.pdf");
    assert!(w.has("file-0"));
    let names: Vec<&str> = w.doc().attachments.iter().map(|a| &a.name[..]).collect();
    assert_eq!(names, ["Test.txt"]);
    let spoken = w.read_aloud(0);
    assert!(spoken.contains("Button \"Save Test.txt\""), "{spoken}");
}

#[test]
fn a_document_that_wants_printing_brings_up_the_dialog_once() {
    thread_local!(static PRINTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });
    let mut w = Window::empty();
    w.rt.state.printer = |file, name| {
        assert!(file.starts_with(b"%PDF") && name == "autoprint.pdf");
        PRINTED.set(PRINTED.get() + 1);
        Ok(())
    };
    w.rt.state.open_path(&pdf("autoprint.pdf"));
    w.until("the dialog", |_| PRINTED.get() > 0);
    w.command('=');
    w.frames(20);
    assert_eq!(PRINTED.get(), 1);
}

#[test]
fn a_document_opens_where_it_was_left() {
    let folder = std::env::temp_dir().join(format!("pdf-viewer-left-{}", std::process::id()));
    let places = folder.join("places.txt");
    let start = |name: &str| {
        let mut w = Window::empty();
        w.rt.state.places = Some(places.clone());
        w.rt.state.open_path(&pdf(name));
        w.until("the document", |s| s.doc.is_some());
        w.frames(3);
        w
    };
    let mut w = start("tracemonkey.pdf");
    w.rt.state.go_to_page(5, &mut rune::Tx::default());
    w.command('=');
    w.press(Key::Text("r".into()));
    w.click("sidebar-toggle");
    w.press(Key::Down);
    let (offset, scale) = (w.rt.state.offset, w.rt.state.scale);
    // Opening another document is when the place in this one is written down at the latest.
    w.rt.state.open_path(&pdf("basicapi.pdf"));
    w.until("the other document", |s| s.page_count() == 3);
    let text = std::fs::read_to_string(&places).unwrap();
    assert!(
        text.contains("page=6") && !text.contains("tracemonkey"),
        "{text}"
    );

    let w = start("tracemonkey.pdf");
    let s = &w.rt.state;
    assert_eq!(
        (s.current(), s.scale, s.rotation),
        (5, scale, Rotation::Quarter)
    );
    assert!(s.rail);
    assert!(
        (s.offset[1] - offset[1]).abs() < 2.0,
        "{:?} {offset:?}",
        s.offset
    );
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn only_the_contents_of_pages_near_the_reader_are_kept() {
    let mut w = Window::open("freeculture.pdf");
    let pages = w.rt.state.page_count();
    assert!(pages > 300);
    w.command('f');
    w.type_text("culture");
    w.until("the search", |s| {
        !s.find.is_searching() && s.find.count().0 > 0
    });
    assert_eq!(w.doc().words.len(), pages);
    for _ in 0..120 {
        w.press(Key::Text("n".into()));
        w.press(Key::Enter);
    }
    assert!(w.doc().pages.len() < 60, "{}", w.doc().pages.len());
}

#[test]
fn a_page_that_cannot_be_drawn_says_so_once() {
    let mut w = Window::empty();
    let path = made("ok", 2, "", "", &[]);
    w.rt.state.open_path(&path);
    w.until("the document", |s| s.doc.is_some());
    std::fs::remove_file(path).unwrap();
    w.rt.state.drawing_failed(0);
    w.frames(2);
    assert!(w.has("notice"));
    w.click("dismiss");
    w.rt.state.drawing_failed(0);
    w.frames(2);
    assert!(!w.has("notice"));
}

#[test]
fn a_trackpad_bounces_at_the_ends_of_a_document() {
    const MIDDLE: (f32, f32) = (500.0, 500.0);
    let mut w = Window::open("tracemonkey.pdf");
    // The app asks for it itself on macOS.
    assert_eq!(w.rt.trackpad_momentum(), cfg!(target_os = "macos"));

    w.swipe(MIDDLE, (0.0, 40.0), false);
    let y = w.rt.state.offset[1];
    assert!((-40.0..-5.0).contains(&y), "{y}");
    assert_eq!(w.rt.state.current(), 0);
    w.swipe(MIDDLE, (0.0, 0.0), true);
    w.frames(90);
    assert_eq!(w.rt.state.offset[1], 0.0);

    // Nothing to scroll across, so nothing to stretch.
    let x = w.rt.state.offset[0];
    w.swipe(MIDDLE, (40.0, 0.0), false);
    assert_eq!(w.rt.state.offset[0], x);
    w.swipe(MIDDLE, (0.0, 0.0), true);

    for _ in 0..10 {
        w.command('=');
    }
    w.frames(20);
    let edge = w.doc().layout.size[0] - w.rt.state.viewport[0];
    assert!(edge > 100.0, "{edge}");
    while w.rt.state.offset[0] < edge - 0.5 {
        let x = w.rt.state.offset[0];
        w.swipe(MIDDLE, (-40.0, 0.0), true);
        w.frames(90);
        assert!(w.rt.state.offset[0] > x, "stuck at {x} of {edge}");
    }
    w.swipe(MIDDLE, (-40.0, 0.0), false);
    let x = w.rt.state.offset[0];
    assert!((edge + 5.0..edge + 40.0).contains(&x), "{x} {edge}");
    w.swipe(MIDDLE, (0.0, 0.0), true);
    w.frames(90);
    let x = w.rt.state.offset[0];
    assert!((x - edge).abs() < 0.5, "{x} {edge}");
}

#[test]
fn a_presentation_does_not_bounce() {
    let mut w = Window::open("tracemonkey.pdf");
    w.present();
    w.frames(20);
    assert!(w.rt.state.presenting.is_some());
    let offset = w.rt.state.offset;
    w.swipe((500.0, 500.0), (0.0, 40.0), false);
    assert_eq!(w.rt.state.offset, offset);
}

#[test]
fn scrolling_goes_on_during_a_bounce() {
    const MIDDLE: (f32, f32) = (500.0, 500.0);
    let bouncing = || {
        let mut w = Window::open("tracemonkey.pdf");
        w.swipe(MIDDLE, (0.0, 40.0), true);
        w.frames(3);
        let y = w.rt.state.offset[1];
        assert!(y < -5.0, "{y}");
        w
    };
    // All but the move that ends the bounce scrolls.
    let mut w = bouncing();
    w.swipe(MIDDLE, (0.0, -20.0), true);
    assert_eq!(w.rt.state.offset[1], 180.0);

    let mut w = bouncing();
    w.rt.wheel_event(WheelEvent::new(0.0, -100.0).at(MIDDLE.0, MIDDLE.1));
    w.frames(60);
    assert_eq!(w.rt.state.offset[1], 100.0);

    // Pulled further instead, it stretches further.
    let mut w = bouncing();
    let y = w.rt.state.offset[1];
    w.swipe(MIDDLE, (0.0, 20.0), false);
    assert!(w.rt.state.offset[1] < y);

    const THUMBS: (f32, f32) = (80.0, 400.0);
    let mut w = Window::open("tracemonkey.pdf");
    w.key(Key::Function(4), Mods::default());
    w.frames(30);
    w.swipe(THUMBS, (0.0, 40.0), true);
    w.frames(3);
    assert!(w.rt.state.thumbs_scroll[0] < -5.0);
    w.swipe(THUMBS, (0.0, -20.0), true);
    assert_eq!(w.rt.state.thumbs_scroll[0], 180.0);
}

/// A document scrolled by our own `glide`, as on macOS 27 and later.
fn gliding(name: &str) -> Window {
    let mut w = Window::open(name);
    w.rt.state.glides = true;
    w
}

const OVER_PAGES: (f32, f32) = (500.0, 500.0);
const OVER_PANEL: (f32, f32) = (80.0, 400.0);

#[test]
fn pages_coast_after_a_swipe() {
    let mut w = gliding("tracemonkey.pdf");
    w.fling(OVER_PAGES, (0.0, -20.0), false);
    // Swiped 200, and going on by itself.
    let lifted = w.rt.state.offset[1];
    assert!(lifted >= 200.0, "{lifted}");
    w.frames(10);
    let later = w.rt.state.offset[1];
    assert!(later > lifted + 50.0, "{later}");
    assert!(w.rt.state.glide.is_moving());
    w.frames(180);
    assert!(!w.rt.state.glide.is_moving());
    let end = w.rt.state.offset[1];
    assert!((320.0..480.0).contains(&end), "{end}");
    w.frames(30);
    assert_eq!(w.rt.state.offset[1], end);

    // Fingers put down stop it, and so does a key.
    w.fling(OVER_PAGES, (0.0, -20.0), false);
    w.frames(5);
    w.swipe(OVER_PAGES, (0.0, 0.0), true);
    let held = w.rt.state.offset;
    w.frames(30);
    assert_eq!(w.rt.state.offset, held);
    w.fling(OVER_PAGES, (0.0, -20.0), false);
    w.frames(5);
    w.key(Key::Home, Mods::default());
    w.frames(30);
    assert_eq!(w.rt.state.offset[1], 0.0);
}

#[test]
fn a_long_coast_brings_the_pages_along() {
    let mut w = gliding("freeculture.pdf");
    w.fling(OVER_PAGES, (0.0, -200.0), false);
    let y = w.rt.state.offset[1];
    while w.rt.state.glide.is_moving() {
        w.frames(1);
        let s = &w.rt.state;
        let open = w.doc();
        let shown = [s.offset[0], s.offset[1], s.viewport[0], s.viewport[1]];
        for page in open.layout.within(shown) {
            assert!(open.mounted.contains(&page), "{page}");
        }
    }
    let far = w.rt.state.offset[1] - y;
    assert!(far > 2000.0, "{far}");
    assert_eq!(
        w.rt.state.page_input.text,
        w.rt.state.page_label(w.rt.state.current())
    );
}

#[test]
fn pages_stretch_and_spring_back() {
    let mut w = gliding("tracemonkey.pdf");
    let top = |w: &Window| {
        let elements = w.rt.elements();
        let page = elements.iter().find(|e| e.key.as_deref() == Some("page-0"));
        page.unwrap().rect[1]
    };
    let rest = top(&w);
    w.swipe(OVER_PAGES, (0.0, 40.0), false);
    // 400 points give about 28.
    let pulled = top(&w) - rest;
    assert!((27.0..30.0).contains(&pulled), "{pulled}");
    assert_eq!(w.rt.state.offset[1], 0.0);
    assert_eq!(w.rt.state.current(), 0);
    w.swipe(OVER_PAGES, (0.0, 0.0), true);
    w.frames(60);
    assert_eq!(top(&w), rest);

    // During the bounce, a swipe back goes with the fingers and a wheel's notch scrolls.
    w.swipe(OVER_PAGES, (0.0, 40.0), true);
    w.frames(3);
    w.swipe(OVER_PAGES, (0.0, -20.0), false);
    let y = w.rt.state.offset[1];
    assert!((150.0..200.0).contains(&y), "{y}");
    w.key(Key::Home, Mods::default());
    w.swipe(OVER_PAGES, (0.0, 40.0), true);
    w.frames(4);
    assert!(w.rt.state.glide.is_moving());
    w.rt.wheel_event(WheelEvent::new(0.0, -100.0).at(OVER_PAGES.0, OVER_PAGES.1));
    w.frames(60);
    assert_eq!(w.rt.state.offset[1], 100.0);
    assert_eq!(w.rt.state.glide.shift.get(), [0.0, 0.0]);

    // With less motion asked for, they stop at the edge.
    w.key(Key::Home, Mods::default());
    w.rt.set_system_reduced_motion(true);
    w.key(Key::Function(4), Mods::default());
    w.swipe(OVER_PAGES, (0.0, 40.0), false);
    assert_eq!(w.rt.state.glide.shift.get(), [0.0, 0.0]);
}

#[test]
fn a_zoom_ends_a_coast() {
    let mut w = gliding("tracemonkey.pdf");
    w.fling(OVER_PAGES, (0.0, -40.0), false);
    w.frames(5);
    assert!(w.rt.state.glide.is_moving());
    w.command('=');
    assert!(!w.rt.state.glide.is_active());
}

#[test]
fn the_thumbnails_coast_and_stretch() {
    let mut w = gliding("tracemonkey.pdf");
    w.key(Key::Function(4), Mods::default());
    w.frames(30);
    let pages = w.rt.state.offset;
    w.fling(OVER_PANEL, (0.0, -20.0), false);
    let lifted = w.rt.state.thumbs_scroll[0];
    w.frames(120);
    let end = w.rt.state.thumbs_scroll[0];
    assert!(end > lifted + 80.0, "{lifted} {end}");
    assert_eq!(w.rt.state.offset, pages);
    w.swipe(OVER_PANEL, (0.0, 100.0), false);
    assert_eq!(w.rt.state.thumbs_scroll[0], 0.0);
    assert!(w.rt.state.side_glide.shift.get()[1] > 10.0);
    w.swipe(OVER_PANEL, (0.0, 0.0), true);
    w.frames(60);
    assert_eq!(w.rt.state.side_glide.shift.get(), [0.0, 0.0]);
}

#[test]
fn a_mouse_takes_over_from_a_coast() {
    let mut w = gliding("tracemonkey.pdf");
    let turn = WheelEvent::new(0.0, -100.0).at(OVER_PAGES.0, OVER_PAGES.1);
    w.fling(OVER_PAGES, (0.0, -40.0), false);
    w.frames(5);
    let y = w.rt.state.offset[1];
    for _ in 0..3 {
        w.rt.wheel_event(turn);
        w.frames(1);
    }
    w.frames(60);
    let turned = w.rt.state.offset[1] - y;
    assert!((300.0..340.0).contains(&turned), "{turned}");

    // A mouse that scrolls smoothly tells of no fingers.
    let y = w.rt.state.offset[1];
    for _ in 0..10 {
        w.rt.wheel_event(
            WheelEvent::new(0.0, -5.0)
                .at(OVER_PAGES.0, OVER_PAGES.1)
                .precise(true),
        );
        w.frames(1);
    }
    w.frames(60);
    assert_eq!(w.rt.state.offset[1], y + 50.0);
}

#[test]
fn a_swipe_goes_on_after_a_key() {
    let mut w = gliding("tracemonkey.pdf");
    w.swipe(OVER_PAGES, (0.0, -20.0), false);
    w.key(Key::Home, Mods::default());
    w.frames(30);
    assert_eq!(w.rt.state.offset[1], 0.0);
    for _ in 0..10 {
        let event = WheelEvent::new(0.0, -20.0).at(OVER_PAGES.0, OVER_PAGES.1);
        w.rt.wheel_event(event.phase(GesturePhase::Moved).precise(true));
        w.frames(1);
    }
    assert_eq!(w.rt.state.offset[1], 200.0);
}

#[test]
fn a_swipe_stops_dead_without_inertia() {
    let mut w = gliding("tracemonkey.pdf");
    w.swipe(OVER_PAGES, (0.0, -20.0), true);
    w.frames(60);
    assert_eq!(w.rt.state.offset[1], 200.0);
    assert!(!w.rt.state.glide.is_active());
}

#[test]
fn a_finger_put_down_stops_a_coast() {
    let mut w = gliding("tracemonkey.pdf");
    w.fling(OVER_PAGES, (0.0, -20.0), true);
    let y = w.rt.state.offset[1];
    assert!(y > 200.0);
    w.frames(60);
    assert_eq!(w.rt.state.offset[1], y);
}

#[test]
fn the_system_does_not_scroll_on_after_a_key() {
    let mut w = gliding("tracemonkey.pdf");
    w.swipe(OVER_PAGES, (0.0, -20.0), false);
    let send = |w: &mut Window, by, phase| {
        let event = WheelEvent::new(0.0, by).at(OVER_PAGES.0, OVER_PAGES.1);
        w.rt.wheel_event(event.phase(phase).precise(true));
    };
    send(&mut w, 0.0, GesturePhase::Ended);
    send(&mut w, -20.0, GesturePhase::Began);
    w.frames(3);
    w.key(Key::Home, Mods::default());
    for _ in 0..10 {
        send(&mut w, -20.0, GesturePhase::Moved);
        w.frames(1);
    }
    send(&mut w, 0.0, GesturePhase::Ended);
    w.frames(30);
    assert_eq!(w.rt.state.offset[1], 0.0);
}

#[test]
fn the_systems_coasting_does_not_hold_a_bounce() {
    let mut w = gliding("tracemonkey.pdf");
    w.swipe(OVER_PAGES, (0.0, 40.0), false);
    let send = |w: &mut Window, by, phase| {
        let event = WheelEvent::new(0.0, by).at(OVER_PAGES.0, OVER_PAGES.1);
        w.rt.wheel_event(event.phase(phase).precise(true));
    };
    send(&mut w, 0.0, GesturePhase::Ended);
    send(&mut w, 40.0, GesturePhase::Began);
    for _ in 0..50 {
        send(&mut w, 40.0, GesturePhase::Moved);
        w.frames(1);
    }
    assert_eq!(w.rt.state.glide.shift.get(), [0.0, 0.0]);
}

/// Where the thumb of a scroll bar is, if it's there to see. The one in `area` and of `kind`.
fn thumb(w: &Window, area: &str, kind: &str) -> Option<[f32; 4]> {
    let elements = w.rt.elements();
    let found = elements.iter().find(|e| {
        e.key.as_deref() == Some("thumb")
            && e.path.contains(area)
            && e.path.split('/').any(|part| part == kind)
    });
    found
        .filter(|e| e.opacity > 0.05)
        .map(|e| e.rect)
        .filter(|r| r[2] > 0.0 && r[3] > 0.0)
}

fn with_bars(name: &str, mode: ScrollBars) -> Window {
    let mut w = gliding(name);
    w.rt.set_system_scroll_bars(mode);
    w.frames(30);
    w
}

/// The rect of the pages' area, and of the strip of its scroll bar.
fn area_and_strip(w: &Window) -> ([f32; 4], [f32; 4]) {
    let elements = w.rt.elements();
    let rect = |key: &str| {
        let found = elements.iter().find(|e| e.key.as_deref() == Some(key));
        found.unwrap().rect
    };
    (rect(PAGES), rect("strip"))
}

fn middle([x, y, w, h]: [f32; 4]) -> (f32, f32) {
    (x + w / 2.0, y + h / 2.0)
}

#[test]
fn a_scroll_bar_beside_the_pages_scrolls_them() {
    let mut w = with_bars("tracemonkey.pdf", ScrollBars::Always);
    let [x, y, wide, tall] = thumb(&w, "pages-area", "scroll-bar").unwrap();
    assert!(wide < tall && (wide - 11.0).abs() < 0.1, "{wide} {tall}");
    // Its strip ends the pages.
    let (area, strip) = area_and_strip(&w);
    assert_eq!(area[0] + area[2], strip[0]);
    assert_eq!(strip[2], 17.0);
    assert_eq!((x, y), (strip[0] + 3.0, strip[1] + 3.0));
    assert!(thumb(&w, "pages-area", "scroll-bar-x").is_none());

    // It follows a swipe.
    w.fling(OVER_PAGES, (0.0, -40.0), false);
    w.frames(120);
    let lower = thumb(&w, "pages-area", "scroll-bar").unwrap()[1];
    assert!(lower > y + 5.0, "{y} {lower}");

    // Dragged down, it scrolls to the end, and ends a coast.
    w.fling(OVER_PAGES, (0.0, 20.0), false);
    let grip = middle(thumb(&w, "pages-area", "scroll-bar").unwrap());
    w.drag(grip, (grip.0, grip.1 + 3000.0));
    w.frames(30);
    let s = &w.rt.state;
    let end = w.doc().layout.size[1] - s.viewport[1];
    assert!((s.offset[1] - end).abs() < 1.0, "{} {end}", s.offset[1]);
    assert!(!s.glide.is_active());
    assert_eq!(s.current(), 13);

    // There it stops short of the window's rounded corner.
    let [_, y, _, tall] = thumb(&w, "pages-area", "scroll-bar").unwrap();
    let left = strip[1] + strip[3] - y - tall;
    let corner = if cfg!(target_os = "macos") { 10.5 } else { 3.0 };
    assert!((left - corner).abs() < 0.1, "{left}");

    // Above it, a click goes back by about a screenful, or there, as the system would have it.
    w.rt.pointer_move(grip.0, 200.0);
    w.rt.pointer_down(grip.0, 200.0);
    w.frames(1);
    w.rt.pointer_up(grip.0, 200.0);
    w.frames(60);
    let once = w.rt.state.offset[1];
    assert!(once < end - 300.0);

    // Held there, it goes on until the thumb is under the pointer.
    w.rt.pointer_move(grip.0, 200.0);
    w.rt.pointer_down(grip.0, 200.0);
    w.frames(240);
    let [_, y, _, tall] = thumb(&w, "pages-area", "scroll-bar").unwrap();
    assert!(y <= 200.0 && 200.0 <= y + tall, "{y} {tall}");
    w.rt.pointer_up(grip.0, 200.0);

    // A swipe over it scrolls the pages.
    let from = w.rt.state.offset[1];
    w.swipe((grip.0, 500.0), (0.0, -30.0), true);
    w.frames(30);
    assert!(w.rt.state.offset[1] > from + 200.0);
}

#[test]
fn a_scroll_bar_is_shorter_while_pages_bounce() {
    let mut w = with_bars("tracemonkey.pdf", ScrollBars::Always);
    let bar = |w: &Window| {
        let [_, y, _, h] = thumb(w, "pages-area", "scroll-bar").unwrap();
        (y, y + h)
    };
    // Past the top its lower end moves, and past the bottom its upper one.
    for by in [120.0, -120.0] {
        if by < 0.0 {
            let grip = middle(thumb(&w, "pages-area", "scroll-bar").unwrap());
            w.drag(grip, (grip.0, grip.1 + 3000.0));
            w.frames(30);
        }
        let (top, bottom) = bar(&w);
        w.swipe(OVER_PAGES, (0.0, by), false);
        let past = w.rt.state.glide.shift.get()[1].abs();
        assert!(past > 50.0, "{past}");
        let less = (bottom - top) * past / w.rt.state.viewport[1];
        let (up, down) = bar(&w);
        let moved = if by > 0.0 { (0.0, less) } else { (less, 0.0) };
        assert!((up - top - moved.0).abs() < 0.2, "{top} {up} {less}");
        assert!(
            (bottom - down - moved.1).abs() < 0.2,
            "{bottom} {down} {less}"
        );
        // Let go, it bounces back with the pages, frame by frame.
        let event = WheelEvent::new(0.0, 0.0).at(OVER_PAGES.0, OVER_PAGES.1);
        w.rt.wheel_event(event.phase(GesturePhase::Ended).precise(true));
        for _ in 0..12 {
            w.frames(1);
            let past = w.rt.state.glide.shift.get()[1].abs();
            assert!(past > 0.0);
            let (up, down) = bar(&w);
            let short = (bottom - top) - (down - up);
            let less = (bottom - top) * past / w.rt.state.viewport[1];
            assert!((short - less).abs() < 0.2, "{short} {less}");
        }
        w.frames(120);
        let (up, down) = bar(&w);
        assert!((up - top).abs() < 0.1 && (bottom - down).abs() < 0.1);
    }
}

#[test]
fn a_scroll_bar_that_fades_is_thin_until_pointed_at() {
    let mut w = with_bars("tracemonkey.pdf", ScrollBars::WhenScrolling);
    let shown = |w: &Window| thumb(w, "pages-area", "scroll-bar").is_some();
    assert!(!w.has("strip"));
    assert!(!shown(&w));
    w.fling(OVER_PAGES, (0.0, -20.0), false);
    w.frames(5);
    assert!(shown(&w));
    let at = thumb(&w, "pages-area", "scroll-bar").unwrap();
    assert!((at[2] - 6.0).abs() < 0.1, "{at:?}");
    // It widens to the left, and shows while the pointer is there.
    let over = middle(at);
    w.rt.pointer_move(over.0, over.1);
    w.frames(180);
    let now = thumb(&w, "pages-area", "scroll-bar").unwrap();
    assert!((now[2] - 11.0).abs() < 0.1, "{now:?}");
    assert!((now[0] + now[2] - at[0] - at[2]).abs() < 0.1);
    assert!(shown(&w));
    // It stays wide until it has faded, also if it scrolls again before.
    let wide = |w: &Window| thumb(w, "pages-area", "scroll-bar").unwrap()[2];
    w.rt.pointer_move(OVER_PAGES.0, OVER_PAGES.1);
    w.frames(30);
    assert!((wide(&w) - 11.0).abs() < 0.1, "{}", wide(&w));
    w.swipe(OVER_PAGES, (0.0, -5.0), true);
    w.frames(30);
    assert!((wide(&w) - 11.0).abs() < 0.1, "{}", wide(&w));
    w.frames(120);
    assert!(!shown(&w));
    // The next time it's thin from the start.
    w.swipe(OVER_PAGES, (0.0, -5.0), true);
    assert!((wide(&w) - 6.0).abs() < 0.1, "{}", wide(&w));
    w.frames(120);
    assert!(!shown(&w));
    // Faded, it doesn't take the pointer.
    w.rt.pointer_move(over.0, over.1);
    w.frames(30);
    assert!(!shown(&w));
    let from = w.rt.state.offset;
    w.drag(over, (over.0, over.1 + 200.0));
    w.frames(30);
    assert_eq!(w.rt.state.offset, from);
}

#[test]
fn a_scroll_bar_below_shows_when_pages_are_wider_than_the_window() {
    let mut w = with_bars("tracemonkey.pdf", ScrollBars::Always);
    let tall = w.rt.state.viewport[1];
    for _ in 0..8 {
        w.command('=');
    }
    w.frames(60);
    assert_eq!(w.rt.state.viewport[1], tall - 17.0);
    let at = thumb(&w, "pages-area", "scroll-bar-x").unwrap();
    assert!(at[2] > at[3]);
    let from = w.rt.state.offset;
    let grip = middle(at);
    w.drag(grip, (grip.0 + 60.0, grip.1));
    w.frames(30);
    let to = w.rt.state.offset;
    assert!(to[0] > from[0] + 20.0, "{from:?} {to:?}");
    assert_eq!(to[1], from[1]);
    w.command('0');
    w.frames(60);
    assert!(thumb(&w, "pages-area", "scroll-bar-x").is_none());
    assert_eq!(w.rt.state.viewport[1], tall);
}

#[test]
fn the_rail_has_a_scroll_bar_and_a_presentation_none() {
    let mut w = with_bars("tracemonkey.pdf", ScrollBars::Always);
    w.key(Key::Function(4), Mods::default());
    w.frames(30);
    let grip = middle(thumb(&w, "side-area", "scroll-bar").unwrap());
    let pages = w.rt.state.offset;
    w.drag(grip, (grip.0, grip.1 + 3000.0));
    w.frames(30);
    assert!(w.rt.state.thumbs_scroll[0] > 300.0);
    assert_eq!(w.rt.state.offset, pages);

    w.present();
    w.frames(30);
    assert!(thumb(&w, "pages-area", "scroll-bar").is_none() && !w.has("strip"));
}

#[test]
fn the_toolbar_keeps_clear_of_the_windows_own_buttons() {
    // The narrowest that the window gets.
    let width = 650.0;
    let rt = crate::viewer().headless_runtime((width, 360.0), Env::default());
    let mut w = Window { rt };
    w.rt.state.open_path(&pdf("tracemonkey.pdf"));
    w.until("the document", |s| s.doc.is_some());
    let elements = w.rt.elements();
    let rect = |key: &str| {
        let found = elements.iter().find(|e| e.key.as_deref() == Some(key));
        found.unwrap().rect
    };
    let (first, last) = (rect("sidebar-toggle"), rect("tools-button"));
    assert!(last[0] + last[2] <= width, "{last:?}");
    if cfg!(target_os = "macos") {
        // The last of the three ends at 76.
        assert!(first[0] > 80.0 && first[0] < 100.0, "{first:?}");
    }
}

#[test]
fn the_wheel_scrolls_the_rail_alone() {
    let mut w = Window::empty();
    w.rt.state.rail = true;
    w.rt.state.open_path(&pdf("freeculture.pdf"));
    w.until("the thumbnails", |s| {
        s.doc.as_ref().is_some_and(|d| d.thumbs.len() >= 3)
    });
    let pages = w.rt.state.offset;
    w.rt.pointer_move(80.0, 400.0);
    for _ in 0..3 {
        w.rt.wheel_event(WheelEvent::new(0.0, -100.0).at(80.0, 400.0));
        w.frames(60);
    }
    assert_eq!(w.rt.state.thumbs_scroll[0], 300.0);
    assert_eq!(w.rt.state.offset, pages);
}

/// Swipes as in a browser, which doesn't tell of fingers, until the content is past its end.
#[test]
fn both_areas_bounce_in_a_browser() {
    let mut w = Window::empty();
    w.rt.state.rail = true;
    (w.rt.state.glides, w.rt.state.unheard) = (true, true);
    w.rt.state.open_path(&pdf("freeculture.pdf"));
    w.until("the thumbnails", |s| {
        s.doc.as_ref().is_some_and(|d| d.thumbs.len() >= 3)
    });
    for (x, is_side) in [(80.0, true), (600.0, false)] {
        let shift = |w: &Window| {
            let s = &w.rt.state;
            [&s.glide, &s.side_glide][usize::from(is_side)].shift.get()[1]
        };
        w.rt.pointer_move(x, 400.0);
        let mut most = 0.0_f32;
        for by in crate::glide::tests::FINGERS
            .iter()
            .chain(crate::glide::tests::COASTING)
        {
            let event = WheelEvent::new(0.0, *by).at(x, 400.0).precise(true);
            w.rt.wheel_event(event);
            w.frames(1);
            most = most.max(shift(&w));
        }
        assert!(most > 20.0, "{is_side} {most}");
        w.frames(60);
        assert_eq!(shift(&w), 0.0);
        assert!(!w.rt.state.glide.is_active() && !w.rt.state.side_glide.is_active());
        // Then it scrolls on as usual.
        w.rt.wheel_event(WheelEvent::new(0.0, -50.0).at(x, 400.0).precise(true));
        w.frames(1);
        let s = &w.rt.state;
        assert_eq!(
            [s.offset[1], s.thumbs_scroll[0]][usize::from(is_side)],
            50.0
        );
        w.frames(20);
    }
}

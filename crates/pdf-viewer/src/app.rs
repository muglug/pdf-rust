//! The viewer's state and what the user can do to it.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use pdf_core::{
    Action, Attachment, DestKind, Destination, Document, InitialView, Layer, NamedAction,
    OpenError, OutlineItem, PageLayout, Rect, Region, Rotation, SidebarMode,
};
use rune::{FileDialogOptions, LiveRegion, Pixels, PositionedText, ScrollPos, TextEdit, Tx, Waker};

use crate::access;
use crate::find::{Find, Found};
use crate::layout::{
    CSS_UNITS, Layout, MAX_ZOOM, MIN_ZOOM, Scroll, Spread, Zoom, overlap, step_zoom,
};
use crate::worker::{Contents, Job, Message, PageColors, Pool, Shot};

/// Key of the element that scrolls the pages.
pub const PAGES: &str = "pages";
/// Key of what holds the pages, in which text can be selected from one to the next.
pub const SHEET: &str = "sheet";
pub const PAGE_INPUT: &str = "page-number";
pub const FIND_INPUT: &str = "find-input";
pub const PASSWORD_INPUT: &str = "password-input";

/// The top of a page, at whatever zoom is set.
const TOP: DestKind = DestKind::Point {
    x: None,
    y: None,
    zoom: None,
};

/// A page drawn with more pixels than this is drawn smaller, with the part in view on top.
const MAX_PAGE_PIXELS: f32 = 16_000_000.0;
/// Every graphics card can hold textures this wide.
const MAX_SIDE: f32 = 8192.0;
/// Drawn pages kept beyond the ones in view.
const KEPT_PAGES: usize = 10;
pub const THUMB_WIDTH: f32 = 126.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Thumbnails,
    Outline,
    Attachments,
    Layers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Popup {
    Tools,
    Properties,
}

/// The colours to draw pages in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorChoice {
    /// Their own, or those of the system's contrast theme if it has one on.
    Automatic,
    BlackOnWhite,
    WhiteOnBlack,
    YellowOnBlack,
}

pub struct Viewer {
    pub waker: Option<Waker>,
    pool: Pool,
    inbox: Receiver<Message>,
    ticket: u64,

    pub doc: Option<Open>,
    pub opening: bool,
    /// Something went wrong and the user should know.
    pub notice: Option<String>,
    pub password: Option<PasswordPrompt>,

    pub panel: Option<Panel>,
    pub panel_width: f32,
    pub popup: Option<Popup>,
    pub zoom_menu: bool,
    pub zoom: Zoom,
    pub scale: f32,
    pub rotation: Rotation,
    pub scroll: Scroll,
    pub spread: Spread,
    pub hand_tool: bool,
    /// Moving through the text with the keyboard.
    pub caret: bool,
    pub page_colors: ColorChoice,
    /// The colours of the system's contrast theme, as the last frame found them.
    pub system_colors: Cell<Option<PageColors>>,
    applied_colors: Option<PageColors>,
    /// What to go back to when leaving presentation mode.
    pub presenting: Option<(Zoom, Scroll, Spread, usize)>,
    pub page_input: TextEdit,
    pub find: Find,

    pub offset: [f32; 2],
    pub viewport: [f32; 2],
    device_scale: f32,
    /// The file being opened.
    pending_path: Option<PathBuf>,
    thumbs_in_view: Vec<usize>,
    /// Offset and height of the thumbnail list.
    pub thumbs_scroll: [f32; 2],
}

pub struct PasswordPrompt {
    /// The file the password is for.
    pub name: String,
    pub purpose: Purpose,
    pub edit: TextEdit,
    pub wrong: bool,
}

/// What to do once the password is known.
pub enum Purpose {
    Open {
        bytes: Arc<Vec<u8>>,
        path: Option<PathBuf>,
    },
    /// Save an attachment, by its index. The document itself is open already.
    Attachment(usize),
}

/// A document and everything worked out about it so far.
pub struct Open {
    pub doc: Document,
    pub name: String,
    pub labels: Option<Vec<String>>,
    /// The language it's in, for screen readers to pronounce it right.
    pub lang: Option<String>,
    pub outline: Vec<OutlineItem>,
    /// Outline items whose open state the user flipped, by their path of indices.
    pub toggled: HashSet<Vec<usize>>,
    pub attachments: Vec<Attachment>,
    /// The attachments need a password that hasn't been given yet.
    pub locked: bool,
    pub layers: Vec<Layer>,
    pub shown_layers: HashSet<(u32, i32)>,

    pub layout: Layout,
    pub current: usize,
    pub pages: HashMap<usize, Page>,
    pub drawn: HashMap<usize, Drawn>,
    pub details: HashMap<usize, Drawn>,
    pub thumbs: HashMap<usize, Drawn>,
    /// Pages in the tree, which includes those holding a selection that scrolled away.
    pub mounted: Vec<usize>,
    /// First and last page of the text selection.
    pub selection: Option<(usize, usize)>,
    /// The whole document is selected, drawn or not.
    pub all_selected: bool,
    copying: bool,

    /// Where to go once the size of the window is known.
    start: Option<Destination>,
    history: Vec<Place>,
    /// Index of the entry in `history` that the user is at.
    at: usize,
}

pub struct Page {
    pub contents: Box<Contents>,
    pub access: Box<access::Page>,
    /// The selectable text, for the page upright.
    pub layer: PositionedText,
}

pub struct Drawn {
    pub shot: Shot,
    pub pixels: Pixels,
}

/// A point of the document, to return to: a page and how far across and down it, in page sizes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    page: usize,
    x: f32,
    y: f32,
}

impl Viewer {
    pub fn new() -> Self {
        let (send, inbox) = channel();
        Self {
            waker: None,
            pool: Pool::new(send),
            inbox,
            ticket: 0,
            doc: None,
            opening: false,
            notice: None,
            password: None,
            panel: None,
            panel_width: 200.0,
            popup: None,
            zoom_menu: false,
            zoom: Zoom::Auto,
            scale: 1.0,
            rotation: Rotation::None,
            scroll: Scroll::Vertical,
            spread: Spread::None,
            hand_tool: false,
            caret: false,
            page_colors: ColorChoice::Automatic,
            system_colors: Cell::new(None),
            applied_colors: None,
            presenting: None,
            page_input: TextEdit::new("1"),
            find: Find::default(),
            offset: [0.0; 2],
            viewport: [0.0; 2],
            device_scale: 1.0,
            pending_path: None,
            thumbs_in_view: Vec::new(),
            thumbs_scroll: [0.0; 2],
        }
    }

    pub fn set_waker(&mut self, waker: Waker) {
        self.pool.set_waker(waker.clone());
        self.waker = Some(waker);
    }

    // Opening and saving

    pub fn open_path(&mut self, path: &Path) {
        let name = path.file_name().map_or_else(
            || "document.pdf".into(),
            |n| n.to_string_lossy().into_owned(),
        );
        let path = path.to_owned();
        self.begin_opening();
        self.password = None;
        self.pending_path = Some(path.clone());
        self.pool.open(self.ticket, name, None, move || {
            std::fs::read(path).map(Arc::new)
        });
    }

    pub fn ask_for_file(&mut self, tx: &mut Tx) {
        let options = FileDialogOptions::new().filter("PDF", &["pdf"]);
        tx.open_file(options, |s: &mut Self, chosen, _| match chosen {
            Ok(Some(path)) => s.open_path(&path),
            Ok(None) => {}
            Err(e) => s.notice = Some(format!("Can’t show the file dialog: {e}")),
        });
    }

    fn begin_opening(&mut self) {
        self.ticket += 1;
        self.opening = true;
        self.notice = None;
        self.popup = None;
    }

    pub fn submit_password(&mut self) {
        let Some(prompt) = &mut self.password else {
            return;
        };
        let name = prompt.name.clone();
        let password = prompt.edit.text.to_string();
        match &mut prompt.purpose {
            Purpose::Open { bytes, path } => {
                let bytes = bytes.clone();
                self.pending_path = path.take();
                self.begin_opening();
                self.pool
                    .open(self.ticket, name, Some(password), move || Ok(bytes));
            }
            Purpose::Attachment(index) => {
                let index = *index;
                if let Some(open) = &self.doc {
                    self.pool
                        .unlock(self.ticket, open.doc.clone(), index, password);
                }
            }
        }
    }

    pub fn cancel_password(&mut self) {
        self.password = None;
        self.opening = false;
    }

    fn ask_for_password(&mut self, name: String, purpose: Purpose, tx: &mut Tx) {
        self.password = Some(PasswordPrompt {
            wrong: self.password.is_some(),
            name,
            purpose,
            edit: TextEdit::new(""),
        });
        tx.focus(PASSWORD_INPUT, false);
    }

    fn opened(&mut self, doc: Document, name: String, tx: &mut Tx) {
        let view = doc.initial_view();
        let layers = doc.layers();
        let shown_layers = layers
            .iter()
            .filter(|l| l.visible)
            .filter_map(|l| l.id)
            .collect();
        let info = doc.info();
        let title = match info.title.as_deref().map(str::trim) {
            Some(title) if !title.is_empty() => format!("{title} – {name}"),
            _ => name.clone(),
        };
        tx.set_title(title);
        tx.set_represented_file(self.pending_path.take());

        self.password = None;
        self.opening = false;
        self.presenting = None;
        self.rotation = Rotation::None;
        self.zoom = Zoom::Auto;
        self.find.clear_results();
        self.thumbs_in_view.clear();
        self.apply_initial_view(&view, &doc);
        self.pool.set_document(self.ticket, Some(doc.clone()));
        self.doc = Some(Open {
            labels: doc.labels(),
            lang: doc.language(),
            outline: doc.outline(),
            attachments: doc.attachments(),
            locked: doc.attachments_locked(),
            layers,
            shown_layers,
            name,
            toggled: HashSet::new(),
            layout: Layout::default(),
            current: 0,
            pages: HashMap::new(),
            drawn: HashMap::new(),
            details: HashMap::new(),
            thumbs: HashMap::new(),
            mounted: Vec::new(),
            selection: None,
            all_selected: false,
            copying: false,
            start: Some(
                view.destination
                    .unwrap_or(Destination { page: 0, kind: TOP }),
            ),
            history: Vec::new(),
            at: 0,
            doc,
        });
        self.go_to_start(tx);
        self.find.restart(0);
    }

    fn apply_initial_view(&mut self, view: &InitialView, doc: &Document) {
        (self.scroll, self.spread) = match view.layout {
            None | Some(PageLayout::OneColumn) => (Scroll::Vertical, Spread::None),
            Some(PageLayout::SinglePage) => (Scroll::Page, Spread::None),
            Some(PageLayout::TwoColumnLeft) => (Scroll::Vertical, Spread::Odd),
            Some(PageLayout::TwoColumnRight) => (Scroll::Vertical, Spread::Even),
            Some(PageLayout::TwoPageLeft) => (Scroll::Page, Spread::Odd),
            Some(PageLayout::TwoPageRight) => (Scroll::Page, Spread::Even),
        };
        self.panel = match view.sidebar {
            SidebarMode::Outline if !doc.outline().is_empty() => Some(Panel::Outline),
            SidebarMode::Thumbnails => Some(Panel::Thumbnails),
            SidebarMode::Attachments if !doc.attachments().is_empty() => Some(Panel::Attachments),
            SidebarMode::Layers if !doc.layers().is_empty() => Some(Panel::Layers),
            // Keep the user's sidebar open, but on a panel that has something in it.
            _ => self.panel.map(|_| Panel::Thumbnails),
        };
    }

    fn go_to_start(&mut self, tx: &mut Tx) {
        if self.viewport[0] <= 0.0 {
            return;
        }
        let Some(start) = self.doc.as_mut().and_then(|d| d.start.take()) else {
            return;
        };
        self.lay_out();
        self.jump(start, tx);
        if let Some(open) = &mut self.doc {
            open.history.clear();
            open.at = 0;
        }
        self.refresh(tx);
    }

    pub fn save_copy(&mut self, tx: &mut Tx) {
        let Some(open) = &self.doc else { return };
        let bytes = open.doc.clone();
        save(tx, open.name.clone(), move || bytes.bytes().to_vec());
    }

    pub fn save_attachment(&mut self, index: usize, tx: &mut Tx) {
        let Some(open) = &self.doc else { return };
        let Some(file) = open.attachments.get(index) else {
            return;
        };
        let name = file.name.clone();
        match file.data.clone() {
            Some(data) => save(tx, name, move || data),
            None if open.locked => self.ask_for_password(name, Purpose::Attachment(index), tx),
            None => self.notice = Some(format!("Can’t decrypt {name}.")),
        }
    }

    fn unlocked(&mut self, index: usize, result: Result<Vec<Attachment>, OpenError>, tx: &mut Tx) {
        // Nobody is waiting any more if the prompt was cancelled.
        let Some(prompt) = &self.password else { return };
        let (Purpose::Attachment(_), name) = (&prompt.purpose, prompt.name.clone()) else {
            return;
        };
        match result {
            Ok(attachments) => {
                self.password = None;
                if let Some(open) = &mut self.doc {
                    open.attachments = attachments;
                    open.locked = false;
                }
                self.save_attachment(index, tx);
            }
            Err(OpenError::PasswordNeeded | OpenError::WrongPassword) => {
                self.ask_for_password(name, Purpose::Attachment(index), tx);
            }
            Err(e) => {
                self.password = None;
                self.notice = Some(format!("Can’t open {name}: {e}."));
            }
        }
    }

    pub fn print(&mut self) {
        let Some(open) = &self.doc else { return };
        let job = rune::print::PrintJob::pdf(open.doc.printable()).job_name(open.name.clone());
        if let Err(e) = job.print() {
            self.notice = Some(format!("Can’t print: {e}"));
        }
    }

    // Layout and scrolling

    /// Sizes at 100%, before zooming.
    pub fn page_size(&self, page: usize) -> (f32, f32) {
        let size = self
            .doc
            .as_ref()
            .and_then(|d| d.doc.page(page))
            .map_or((612.0, 792.0), |p| (p.width, p.height));
        let (w, h) = self.rotation.size(size);
        (w * CSS_UNITS, h * CSS_UNITS)
    }

    fn lay_out(&mut self) {
        let Some(open) = &self.doc else { return };
        let (current, count) = (open.current, open.doc.page_count());
        self.scale = self
            .zoom
            .resolve(self.page_size(current), self.viewport, self.spread);
        let sizes: Vec<_> = (0..count)
            .map(|i| {
                let (w, h) = self.page_size(i);
                (w * self.scale, h * self.scale)
            })
            .collect();
        let layout = Layout::new(&sizes, self.scroll, self.spread, self.viewport, current);
        if let Some(open) = &mut self.doc {
            open.layout = layout;
        }
    }

    /// The document point under a point of the window.
    fn place_at(&self, [x, y]: [f32; 2]) -> Option<Place> {
        let layout = &self.doc.as_ref()?.layout;
        let (x, y) = (self.offset[0] + x, self.offset[1] + y);
        let page = layout.nearest(x, y)?;
        let [px, py, w, h] = layout.pages[page]?;
        Some(Place {
            page,
            x: (x - px) / w,
            y: (y - py) / h,
        })
    }

    /// Scrolls so that `place` is at a point of the window.
    fn put(&mut self, place: Place, [x, y]: [f32; 2], tx: &mut Tx) {
        if self.scroll == Scroll::Page {
            self.show_spread_of(place.page);
        }
        let Some(open) = &self.doc else { return };
        let Some([px, py, w, h]) = open.layout.pages.get(place.page).copied().flatten() else {
            return;
        };
        self.scroll_to([px + place.x * w - x, py + place.y * h - y], tx);
    }

    fn show_spread_of(&mut self, page: usize) {
        if let Some(open) = &mut self.doc
            && open.layout.pages.get(page).is_none_or(Option::is_none)
        {
            open.current = page;
            self.lay_out();
        }
    }

    pub fn scroll_to(&mut self, [x, y]: [f32; 2], tx: &mut Tx) {
        let Some(open) = &self.doc else { return };
        let limit = |v: f32, size: f32, view: f32| v.clamp(0.0, (size - view).max(0.0));
        self.offset = [
            limit(x, open.layout.size[0], self.viewport[0]),
            limit(y, open.layout.size[1], self.viewport[1]),
        ];
        tx.scroll_to_instant(PAGES, self.offset[0], self.offset[1]);
        self.refresh(tx);
    }

    /// The scrolled area moved or changed size.
    pub fn on_scroll(&mut self, at: ScrollPos, tx: &mut Tx) {
        self.device_scale = tx.scale();
        let resized = self.viewport != at.viewport;
        if resized {
            let anchor = [at.viewport[0] / 2.0, 0.0];
            let place = self.place_at(anchor);
            self.viewport = at.viewport;
            if self.doc.as_ref().is_some_and(|d| d.start.is_some()) {
                return self.go_to_start(tx);
            }
            self.lay_out();
            if let Some(place) = place {
                self.put(place, anchor, tx);
            }
            return;
        }
        if self.offset == at.offset {
            return tx.live_only();
        }
        self.offset = at.offset;
        if !self.refresh(tx) {
            tx.live_only();
        }
    }

    fn view_area(&self) -> [f32; 4] {
        [
            self.offset[0],
            self.offset[1],
            self.viewport[0],
            self.viewport[1],
        ]
    }

    /// Brings what is mounted and what is being drawn up to date with the scroll position.
    /// Returns whether anything on screen has to change.
    pub fn refresh(&mut self, tx: &mut Tx) -> bool {
        self.device_scale = tx.scale();
        let area = self.view_area();
        let Some(open) = &mut self.doc else {
            return false;
        };
        // Mount half a window more on each side, so that scrolling never shows a gap.
        let (mx, my) = (area[2] / 2.0, area[3] / 2.0);
        let near = [
            area[0] - mx,
            area[1] - my,
            area[2] + 2.0 * mx,
            area[3] + 2.0 * my,
        ];
        let mut mounted = open.layout.within(near);
        if let Some((first, last)) = open.selection {
            mounted.extend((first..=last).filter(|p| open.layout.pages[*p].is_some()));
            mounted.sort_unstable();
            mounted.dedup();
        }
        let mut changed = mounted != open.mounted;
        open.mounted = mounted;
        if let Some(current) = open.layout.current(area, open.current)
            && current != open.current
        {
            open.current = current;
            changed = true;
        }
        if !self.page_input.focused {
            let label = self.page_label(self.current());
            if self.page_input.text != label {
                self.page_input = TextEdit::new(label);
                changed = true;
            }
        }
        self.request_work();
        changed
    }

    pub fn current(&self) -> usize {
        self.doc.as_ref().map_or(0, |d| d.current)
    }

    pub fn page_count(&self) -> usize {
        self.doc.as_ref().map_or(0, |d| d.doc.page_count())
    }

    pub fn page_label(&self, page: usize) -> String {
        self.doc
            .as_ref()
            .and_then(|d| d.labels.as_ref()?.get(page).cloned())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| (page + 1).to_string())
    }

    // Work for the background threads

    /// The image a page needs at the current zoom: all of it, at a size that is safe to hold.
    fn page_shot(&self, page: usize) -> Shot {
        let (w, h) = self.page_size(page);
        let full = self.scale * self.device_scale;
        let scale = full
            .min((MAX_PAGE_PIXELS / (w * h)).sqrt())
            .min(MAX_SIDE / w.max(h));
        Shot {
            page,
            scale: scale * CSS_UNITS,
            rotation: self.rotation,
            region: None,
            colors: self.colors(),
        }
    }

    /// The part of a page in view at full sharpness, when [`Self::page_shot`] had to be smaller.
    fn detail_shot(&self, page: usize) -> Option<Shot> {
        let full = self.scale * self.device_scale;
        if self.page_shot(page).scale >= full * CSS_UNITS * 0.99 {
            return None;
        }
        let [px, py, w, h] = (*self.doc.as_ref()?.layout.pages.get(page)?)?;
        let [ax, ay, aw, ah] = self.view_area();
        let span = |from: f32, size: f32, start: f32, limit: f32| {
            let a = (from - start).max(0.0);
            let b = (from + size - start).min(limit);
            (b > a).then_some((a, b))
        };
        let ((x0, x1), (y0, y1)) = (span(ax, aw, px, w)?, span(ay, ah, py, h)?);
        if let Some(have) = self.doc.as_ref()?.details.get(&page)
            && have.shot.scale == full * CSS_UNITS
            && have.shot.rotation == self.rotation
            && have.shot.colors == self.colors()
            && let Some(r) = have.shot.region
        {
            // Good until the view leaves it.
            let d = self.device_scale;
            let (rx, ry) = (r.x as f32 / d, r.y as f32 / d);
            let (rw, rh) = (f32::from(r.width) / d, f32::from(r.height) / d);
            if rx <= x0 + 1.0 && ry <= y0 + 1.0 && rx + rw >= x1 - 1.0 && ry + rh >= y1 - 1.0 {
                return Some(have.shot);
            }
        }
        // A quarter more on each side, so that small movements keep it.
        let grow = |a: f32, b: f32, limit: f32| {
            let margin = (b - a) / 4.0;
            let a = ((a - margin).max(0.0) * self.device_scale).floor();
            let b = ((b + margin).min(limit) * self.device_scale).ceil();
            (a as u32, (b - a).min(MAX_SIDE) as u16)
        };
        let ((x, width), (y, height)) = (grow(x0, x1, w), grow(y0, y1, h));
        Some(Shot {
            page,
            scale: full * CSS_UNITS,
            rotation: self.rotation,
            region: Some(Region {
                x,
                y,
                width,
                height,
            }),
            colors: self.colors(),
        })
    }

    pub fn thumb_shot(&self, page: usize) -> Shot {
        let (w, _) = self.page_size(page);
        let scale = THUMB_WIDTH * self.device_scale / w * CSS_UNITS;
        Shot {
            page,
            scale,
            rotation: self.rotation,
            region: None,
            colors: self.colors(),
        }
    }

    fn request_work(&mut self) {
        let area = self.view_area();
        let Some(open) = &self.doc else { return };
        let mut jobs = Vec::new();
        let has = |map: &HashMap<usize, Drawn>, shot: Shot| {
            map.get(&shot.page).is_some_and(|d| d.shot == shot)
        };
        let in_view = open.layout.within(area);
        for &page in &in_view {
            let shot = self.page_shot(page);
            if !has(&open.drawn, shot) {
                jobs.push(Job::Page(shot));
            }
            if !open.pages.contains_key(&page) {
                jobs.push(Job::Text(page));
            }
        }
        for &page in &in_view {
            if let Some(shot) = self.detail_shot(page)
                && !has(&open.details, shot)
            {
                jobs.push(Job::Page(shot));
            }
        }
        let thumbs = self
            .thumbs_in_view
            .iter()
            .filter(|_| self.panel == Some(Panel::Thumbnails));
        for &page in thumbs {
            let shot = self.thumb_shot(page);
            if !has(&open.thumbs, shot) {
                jobs.push(Job::Thumbnail(shot));
            }
        }
        // Then the pages the user is likely to turn to.
        let (first, last) = (in_view.first().copied(), in_view.last().copied());
        let next = last.map(|p| p + 1).filter(|p| *p < open.doc.page_count());
        let previous = first.and_then(|p| p.checked_sub(1));
        for page in next
            .into_iter()
            .chain(previous)
            .chain(open.mounted.iter().copied())
        {
            let shot = self.page_shot(page);
            let kept = Some(page) == next || Some(page) == previous;
            if kept && !has(&open.drawn, shot) {
                jobs.push(Job::Page(shot));
            }
            if !open.pages.contains_key(&page) {
                jobs.push(Job::Text(page));
            }
        }
        if self.find.is_active() || open.copying {
            let count = open.doc.page_count();
            let from = open.current;
            jobs.extend(
                (0..count)
                    .map(|i| (from + i) % count)
                    .filter(|p| !open.pages.contains_key(p))
                    .map(Job::Text),
            );
        }
        self.pool.want(jobs);
    }

    pub fn set_thumbs_in_view(&mut self, pages: Vec<usize>) {
        if self.thumbs_in_view != pages {
            self.thumbs_in_view = pages;
            self.request_work();
        }
    }

    /// Takes in finished background work. Returns whether anything changed.
    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        while let Ok(message) = self.inbox.try_recv() {
            changed |= self.receive(message, tx);
        }
        if self.applied_colors != self.colors() {
            self.applied_colors = self.colors();
            changed = true;
        }
        if changed {
            self.refresh(tx);
        }
        self.finish_copy(tx);
        let started = Instant::now();
        while let Some(found) = self.advance_find() {
            changed = true;
            if let Found::Match = found {
                self.show_match(tx);
            }
            if started.elapsed() > Duration::from_millis(6) {
                // Leave time to draw, then carry on.
                tx.wake_after(Duration::ZERO);
                break;
            }
        }
        changed
    }

    fn receive(&mut self, message: Message, tx: &mut Tx) -> bool {
        match message {
            Message::Opened {
                ticket,
                name,
                bytes,
                result,
            } if ticket == self.ticket => {
                self.opening = false;
                match result {
                    Ok(doc) => self.opened(doc, name, tx),
                    Err(OpenError::PasswordNeeded | OpenError::WrongPassword) => {
                        let path = self.pending_path.take();
                        self.ask_for_password(name, Purpose::Open { bytes, path }, tx);
                    }
                    Err(e) => self.fail(&name, &e.to_string()),
                }
            }
            Message::Unreadable { ticket, error } if ticket == self.ticket => {
                self.opening = false;
                let name = self.pending_path.take();
                let name = name
                    .as_deref()
                    .and_then(Path::file_name)
                    .unwrap_or_default();
                self.fail(&name.to_string_lossy(), &error);
            }
            Message::Drawn {
                ticket,
                job,
                bitmap,
            } if ticket == self.ticket => {
                self.drawn(job, bitmap);
            }
            Message::Read {
                ticket,
                page,
                contents,
                access,
            } if ticket == self.ticket => {
                let layer = self.text_layer(page, &contents);
                if let Some(open) = &mut self.doc {
                    open.pages.insert(
                        page,
                        Page {
                            contents,
                            access,
                            layer,
                        },
                    );
                }
            }
            Message::Unlocked {
                ticket,
                index,
                result,
            } if ticket == self.ticket => self.unlocked(index, result, tx),
            // For a document that has since been replaced.
            _ => return false,
        }
        true
    }

    fn fail(&mut self, name: &str, error: &str) {
        self.password = None;
        self.notice = Some(format!("Can’t open {name}: {error}."));
        // The threads still hold the old document, under the old ticket.
        if let Some(open) = &mut self.doc {
            self.pool.set_document(self.ticket, Some(open.doc.clone()));
        }
    }

    fn drawn(&mut self, job: Job, bitmap: Option<pdf_core::Bitmap>) {
        let area = self.view_area();
        let Some(open) = &mut self.doc else { return };
        let pixels = match bitmap {
            Some(b) => Pixels::from_rgba(b.width, b.height, b.rgba),
            // Show a blank page rather than trying again for ever.
            None => Pixels::from_rgba(1, 1, vec![255; 4]),
        };
        let map = |open: &mut Open, shot: Shot, thumbnail: bool| {
            let map = match (thumbnail, shot.region) {
                (true, _) => &mut open.thumbs,
                (false, None) => &mut open.drawn,
                (false, Some(_)) => &mut open.details,
            };
            map.insert(shot.page, Drawn { shot, pixels });
        };
        match job {
            Job::Page(shot) => map(open, shot, false),
            Job::Thumbnail(shot) => map(open, shot, true),
            Job::Text(_) => {}
        }
        // Forget images far from here; they are quick to draw again.
        let (current, in_view) = (open.current, open.layout.within(area));
        open.details.retain(|page, _| in_view.contains(page));
        while open.drawn.len() > in_view.len() + KEPT_PAGES {
            let far = open.drawn.keys().copied().filter(|p| !in_view.contains(p));
            let Some(far) = far.max_by_key(|p| p.abs_diff(current)) else {
                break;
            };
            open.drawn.remove(&far);
        }
    }

    fn text_layer(&self, page: usize, contents: &Contents) -> PositionedText {
        let info = self.doc.as_ref().and_then(|d| d.doc.page(page));
        let size = info.map_or((612.0, 792.0), |p| (p.width, p.height));
        let rects: Vec<_> = contents
            .text
            .rects()
            .iter()
            .map(|r| [r.x, r.y, r.w, r.h])
            .collect();
        let (w, h) = size;
        PositionedText::new(contents.text.text(), rects).view_box(w, h)
    }

    /// A page's rectangle, as `[x, y, w, h]` in points on screen from the page's corner.
    pub fn on_page(&self, page: usize, rect: Rect) -> [f32; 4] {
        let info = self.doc.as_ref().and_then(|d| d.doc.page(page));
        let size = info.map_or((612.0, 792.0), |p| (p.width, p.height));
        let r = self.rotation.rect(size, rect);
        let k = self.scale * CSS_UNITS;
        [r.x * k, r.y * k, r.w * k, r.h * k]
    }

    // Moving around

    /// Goes to a page's top, remembering where the user was.
    pub fn go_to_page(&mut self, page: usize, tx: &mut Tx) {
        let page = page.min(self.page_count().saturating_sub(1));
        self.remember();
        self.jump(Destination { page, kind: TOP }, tx);
        self.remember();
    }

    /// Goes to the next or previous page, or spread. Unlike a jump, this isn't history.
    pub fn turn_page(&mut self, by: i32, tx: &mut Tx) -> bool {
        let Some(open) = &self.doc else { return false };
        let groups = crate::layout::spreads(open.doc.page_count(), self.spread);
        let Some(here) = groups.iter().position(|g| g.contains(&open.current)) else {
            return false;
        };
        let Some(there) = here
            .checked_add_signed(by as isize)
            .and_then(|i| groups.get(i))
        else {
            return false;
        };
        let page = there.start;
        self.jump(Destination { page, kind: TOP }, tx);
        // A short last page can't scroll to the top, so say which one was asked for.
        if let Some(open) = &mut self.doc {
            open.current = page;
        }
        self.page_input = TextEdit::new(self.page_label(page));
        true
    }

    pub fn go_to_typed_page(&mut self, tx: &mut Tx) {
        let typed = self.page_input.text.trim().to_owned();
        let by_label = self
            .doc
            .as_ref()
            .and_then(|d| d.labels.as_ref()?.iter().position(|l| *l == typed));
        let by_number = typed
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=self.page_count()).contains(n));
        tx.blur();
        self.page_input.focused = false;
        match by_label.or(by_number.map(|n| n - 1)) {
            Some(page) => self.go_to_page(page, tx),
            None => self.page_input = TextEdit::new(self.page_label(self.current())),
        }
    }

    fn jump(&mut self, to: Destination, tx: &mut Tx) {
        let page = to.page.min(self.page_count().saturating_sub(1));
        let Some(info) = self.doc.as_ref().and_then(|d| d.doc.page(page)) else {
            return;
        };
        let size = (info.width, info.height);
        if let Some(open) = &mut self.doc {
            open.current = page;
        }
        let zoom = match to.kind {
            DestKind::Point { zoom, .. } => zoom.filter(|z| *z > 0.0).map(Zoom::Scale),
            DestKind::Page => Some(Zoom::PageFit),
            DestKind::Width { .. } => Some(Zoom::PageWidth),
            DestKind::Height { .. } => Some(Zoom::PageHeight),
            DestKind::Area(area) => {
                let (w, h) = self.rotation.size((area.w.max(1.0), area.h.max(1.0)));
                let fit = (self.viewport[0] / w).min(self.viewport[1] / h) / CSS_UNITS;
                Some(Zoom::Scale(fit.clamp(MIN_ZOOM, MAX_ZOOM)))
            }
        };
        if let Some(zoom) = zoom.filter(|_| self.presenting.is_none()) {
            self.zoom = zoom;
        }
        if zoom.is_some() || self.scroll == Scroll::Page {
            self.lay_out();
        }
        let (x, y) = match to.kind {
            DestKind::Point { x, y, .. } => (x, y),
            DestKind::Page => (None, None),
            DestKind::Width { y } => (None, y),
            DestKind::Height { x } => (x, None),
            DestKind::Area(a) => (Some(a.x), Some(a.y)),
        };
        let whole = x.is_none() && y.is_none();
        let (px, py) = self
            .rotation
            .point(size, (x.unwrap_or(0.0), y.unwrap_or(0.0)));
        let (w, h) = self.rotation.size(size);
        let mut place = Place {
            page,
            x: px / w,
            y: py / h,
        };
        if whole {
            (place.x, place.y) = (0.0, 0.0);
        }
        // Keep the page centred unless the destination asks for a spot across it.
        let left = match x {
            Some(_) => 0.0,
            None => {
                let rect = self.doc.as_ref().and_then(|d| *d.layout.pages.get(page)?);
                rect.map_or(0.0, |r| {
                    (r[0] - self.offset[0]).clamp(0.0, self.viewport[0])
                })
            }
        };
        let gap = if whole { crate::layout::GAP } else { 0.0 };
        self.put(place, [left, gap], tx);
    }

    /// Records the position now showing, so that Back can return to it.
    fn remember(&mut self) {
        let Some(place) = self.place_at([0.0, 0.0]) else {
            return;
        };
        let Some(open) = &mut self.doc else { return };
        if open.history.get(open.at) == Some(&place) {
            return;
        }
        open.history.truncate(open.at + 1);
        open.history.push(place);
        open.at = open.history.len() - 1;
    }

    pub fn can_go(&self, by: isize) -> bool {
        self.doc.as_ref().is_some_and(|d| {
            d.at.checked_add_signed(by)
                .is_some_and(|i| i < d.history.len())
        })
    }

    /// Back or forward through the places jumped between.
    pub fn go(&mut self, by: isize, tx: &mut Tx) {
        if !self.can_go(by) {
            return;
        }
        let here = self.place_at([0.0, 0.0]);
        let Some(open) = &mut self.doc else { return };
        if let (Some(here), Some(entry)) = (here, open.history.get_mut(open.at)) {
            *entry = here;
        }
        open.at = open.at.saturating_add_signed(by);
        let place = open.history[open.at];
        open.current = place.page;
        self.put(place, [0.0, 0.0], tx);
    }

    pub fn follow(&mut self, action: &Action, tx: &mut Tx) {
        match action {
            Action::GoTo(to) => {
                self.remember();
                self.jump(*to, tx);
                self.remember();
            }
            Action::Uri(url) => {
                if tx.open_url(url).is_err() {
                    self.notice = Some(format!("Can’t open {url}"));
                }
            }
            Action::RemoteFile(name) => {
                self.notice = Some(format!("This link opens another file: {name}"));
            }
            Action::Named(named) => match named {
                NamedAction::NextPage => _ = self.turn_page(1, tx),
                NamedAction::PreviousPage => _ = self.turn_page(-1, tx),
                NamedAction::FirstPage => self.go_to_page(0, tx),
                NamedAction::LastPage => self.go_to_page(usize::MAX, tx),
                NamedAction::Back => self.go(-1, tx),
                NamedAction::Forward => self.go(1, tx),
                NamedAction::Find => self.open_find(tx),
                NamedAction::Print => self.print(),
                NamedAction::SaveAs => self.save_copy(tx),
            },
        }
    }

    // How pages are shown

    /// Zooms while keeping the document point under `anchor`, a point of the window, in place.
    pub fn set_zoom(&mut self, zoom: Zoom, anchor: Option<[f32; 2]>, tx: &mut Tx) {
        if self.presenting.is_some() {
            return;
        }
        self.zoom = zoom;
        self.rearrange(anchor, tx);
    }

    pub fn zoom_by(&mut self, steps: i32, tx: &mut Tx) {
        self.set_zoom(Zoom::Scale(step_zoom(self.scale, steps)), None, tx);
    }

    pub fn pinch(&mut self, factor: f32, at: [f32; 2], tx: &mut Tx) {
        let scale = (self.scale * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.set_zoom(Zoom::Scale(scale), Some(at), tx);
    }

    fn rearrange(&mut self, anchor: Option<[f32; 2]>, tx: &mut Tx) {
        let anchor = anchor.unwrap_or([self.viewport[0] / 2.0, 0.0]);
        let place = self.place_at(anchor);
        self.lay_out();
        if let Some(place) = place {
            self.put(place, anchor, tx);
        }
        tx.instant();
        self.refresh(tx);
    }

    pub fn rotate(&mut self, clockwise: bool, tx: &mut Tx) {
        let page = self.current();
        self.rotation = if clockwise {
            self.rotation.clockwise()
        } else {
            self.rotation.counter_clockwise()
        };
        self.lay_out();
        self.jump(Destination { page, kind: TOP }, tx);
        tx.instant();
    }

    pub fn set_scroll(&mut self, scroll: Scroll, tx: &mut Tx) {
        let page = self.current();
        self.scroll = scroll;
        self.lay_out();
        self.jump(Destination { page, kind: TOP }, tx);
        tx.instant();
    }

    pub fn set_spread(&mut self, spread: Spread, tx: &mut Tx) {
        let page = self.current();
        self.spread = spread;
        self.lay_out();
        self.jump(Destination { page, kind: TOP }, tx);
        tx.instant();
    }

    pub fn toggle_presentation(&mut self, tx: &mut Tx) {
        let page = self.current();
        match self.presenting.take() {
            Some((zoom, scroll, spread, _)) => {
                (self.zoom, self.scroll, self.spread) = (zoom, scroll, spread);
                tx.set_full_screen(false);
            }
            None if self.doc.is_some() => {
                self.presenting = Some((self.zoom, self.scroll, self.spread, page));
                (self.zoom, self.scroll, self.spread) = (Zoom::PageFit, Scroll::Page, Spread::None);
                self.popup = None;
                self.find.open = false;
                tx.clear_text_selection();
                tx.set_full_screen(true);
            }
            None => return,
        }
        self.lay_out();
        self.jump(Destination { page, kind: TOP }, tx);
        tx.instant();
    }

    pub fn colors(&self) -> Option<PageColors> {
        let (black, white) = ([0; 3], [255; 3]);
        let (text, background) = match self.page_colors {
            ColorChoice::Automatic => return self.system_colors.get(),
            ColorChoice::BlackOnWhite => (black, white),
            ColorChoice::WhiteOnBlack => (white, black),
            ColorChoice::YellowOnBlack => ([255, 255, 0], black),
        };
        Some(PageColors { text, background })
    }

    pub fn set_colors(&mut self, choice: ColorChoice) {
        self.page_colors = choice;
        self.applied_colors = self.colors();
        self.request_work();
    }

    /// Turns caret browsing on or off: a text cursor on the pages that the arrow keys move.
    pub fn toggle_caret(&mut self, tx: &mut Tx) {
        self.caret = !self.caret;
        if self.caret {
            self.hand_tool = false;
            tx.focus_when_shown(SHEET, true);
        }
        let state = if self.caret { "on" } else { "off" };
        tx.announce(format!("Caret browsing {state}"), LiveRegion::Polite);
    }

    pub fn toggle_layer(&mut self, id: (u32, i32)) {
        let Some(open) = &mut self.doc else { return };
        if !open.shown_layers.remove(&id) {
            open.shown_layers.insert(id);
        }
        match open.doc.with_layers(&open.shown_layers) {
            Some(doc) => {
                self.ticket += 1;
                // Keep the old images up until the new ones replace them.
                for image in open.drawn.values_mut().chain(open.thumbs.values_mut()) {
                    image.shot.scale = 0.0;
                }
                open.details.clear();
                open.pages.clear();
                self.pool.set_document(self.ticket, Some(doc));
                self.find.clear_results();
                self.request_work();
            }
            None => self.notice = Some("Can’t change the layers of this document.".into()),
        }
    }

    // Selecting and copying

    pub fn select_all(&mut self, tx: &mut Tx) {
        tx.clear_text_selection();
        if let Some(open) = &mut self.doc {
            open.all_selected = true;
            open.selection = None;
        }
    }

    /// Copies the whole document once the text of every page has been read.
    pub fn copy_all(&mut self) {
        if let Some(open) = &mut self.doc {
            open.copying = true;
        }
        self.request_work();
    }

    fn finish_copy(&mut self, tx: &mut Tx) {
        let Some(open) = &mut self.doc else { return };
        let count = open.doc.page_count();
        if !open.copying || open.pages.len() < count {
            return;
        }
        open.copying = false;
        let texts: Vec<&str> = (0..count)
            .filter_map(|p| Some(open.pages.get(&p)?.contents.text.text()))
            .collect();
        tx.copy(texts.join("\n"));
    }

    // Searching

    pub fn open_find(&mut self, tx: &mut Tx) {
        if self.presenting.is_some() || self.doc.is_none() {
            return;
        }
        // Search for what is selected, if it's a phrase.
        let selected = tx.text_selection().map(|s| s.text().trim().to_owned());
        if let Some(text) = selected.filter(|t| !t.is_empty() && !t.contains('\n') && t.len() < 200)
        {
            self.find.query = TextEdit::new(text);
            self.query_changed();
        }
        self.find.open = true;
        let end = self.find.query.text.len();
        self.find.query.set_selection(0, end);
        tx.focus(FIND_INPUT, false);
        self.request_work();
    }

    pub fn close_find(&mut self, tx: &mut Tx) {
        self.find.open = false;
        tx.blur();
        self.request_work();
    }

    pub fn query_changed(&mut self) {
        let page = self.current();
        self.find.restart(page);
        self.request_work();
    }

    pub fn find_next(&mut self, back: bool, tx: &mut Tx) {
        if self.find.query.text.is_empty() {
            return self.open_find(tx);
        }
        self.find.step(back, self.current());
        self.request_work();
        tx.request_poll();
    }

    /// Does a little searching. `None` when there is nothing to do for now.
    fn advance_find(&mut self) -> Option<Found> {
        let open = self.doc.as_ref()?;
        let text = |page: usize| Some(&open.pages.get(&page)?.contents.search);
        self.find.advance(open.doc.page_count(), text)
    }

    fn show_match(&mut self, tx: &mut Tx) {
        let Some((page, range)) = self.find.current_match() else {
            return;
        };
        self.show_spread_of(page);
        let Some(open) = &self.doc else { return };
        let (Some(content), Some(Some([px, py, ..]))) =
            (open.pages.get(&page), open.layout.pages.get(page))
        else {
            return;
        };
        let Some(first) = content.contents.text.range_rects(range).first().copied() else {
            return;
        };
        let [x, y, w, h] = self.on_page(page, first);
        let target = [px + x, py + y, w, h];
        let [ax, ay, aw, ah] = self.view_area();
        // The find bar covers the top of the window.
        let clear = [ax, ay + 48.0, aw, (ah - 48.0).max(1.0)];
        if overlap(target, clear) < target[2] * target[3] * 0.99 {
            let left = if x + px + w > ax + aw || x + px < ax {
                target[0] - aw / 3.0
            } else {
                ax
            };
            self.scroll_to([left, target[1] - ah / 3.0], tx);
        }
    }

    /// Where matches are on a page, with whether each is the current one.
    pub fn match_rects(&self, page: usize) -> Vec<([f32; 4], bool)> {
        let Some(content) = self.doc.as_ref().and_then(|d| d.pages.get(&page)) else {
            return Vec::new();
        };
        self.find
            .shown_on(page)
            .flat_map(|(range, current)| {
                let rects = content.contents.text.range_rects(range);
                rects.into_iter().map(move |r| (r, current))
            })
            .map(|(r, current)| (self.on_page(page, r), current))
            .collect()
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.pool.close();
    }
}

fn save(tx: &mut Tx, name: String, bytes: impl FnOnce() -> Vec<u8> + 'static) {
    let options = FileDialogOptions {
        file_name: Some(name),
        ..FileDialogOptions::new()
    };
    tx.save_file(options, move |s: &mut Viewer, chosen, _| match chosen {
        Ok(Some(path)) => {
            if let Err(e) = std::fs::write(&path, bytes()) {
                s.notice = Some(format!("Can’t save {}: {e}", path.display()));
            }
        }
        Ok(None) => {}
        Err(e) => s.notice = Some(format!("Can’t show the file dialog: {e}")),
    });
}

//! The viewer's state and what the user can do to it.

use std::cell::{Cell, RefCell, RefMut};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use pdf_core::{
    Action, Attachment, DestKind, Destination, Document, Info, InitialView, Layer, LayerChange,
    NamedAction, OpenError, OutlineItem, PageLayout, Rect, Region, Rotation, SearchText, SetLayers,
    SidebarMode,
};
use rune::{
    FileDialogOptions, GesturePhase, LiveRegion, Pixels, PointerMode, PositionedText, ScrollPos,
    ScrollSource, TextEdit, Tx, WakeKey, Waker, WheelEvent,
};

use crate::access;
use crate::bars::{self, Bar, Go, Of, Place as BarPlace};
use crate::find::{Find, Found};
use crate::glide::{self, Glide};
use crate::layout::{
    CSS_UNITS, GAP, Layout, MAX_ZOOM, MIN_ZOOM, SIDE_PADDING, Scroll, Spread, Zoom, overlap,
    step_zoom,
};
use crate::places::{self, View};
use crate::sidebar;
use crate::worker::{Contents, Job, LayerId, Loaded, Message, PageColors, Pool, Shot, add_files};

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
/// Pages whose contents are kept, for links and selecting. Of others only the text to search is.
const KEPT_CONTENTS: usize = 40;
/// Pages to have searched next, asked for in one go.
const SEARCH_AHEAD: usize = 32;
pub const THUMB_WIDTH: f32 = 126.0;
pub const THUMBS: &str = "thumbs";
pub const OUTLINE: &str = "outline";
pub const ATTACHMENTS: &str = "attachments";
pub const LAYERS: &str = "layers";

/// A page that takes longer than this to draw isn't drawn again at each step of zooming, only
/// once that has [settled](SETTLE).
const SLOW: Duration = Duration::from_millis(50);
const SETTLE: Duration = Duration::from_millis(250);
/// How long to wait before saying that something is loading.
const PATIENCE: Duration = Duration::from_millis(400);
/// How long the pointer shows after moving during a presentation.
const POINTER_SHOWS: Duration = Duration::from_secs(3);
/// How long the reader has to stay in a place for it to be written down.
const SAVE_AFTER: Duration = Duration::from_secs(1);

const WAKE_ZOOM: WakeKey = WakeKey::new(1);
const WAKE_BUSY: WakeKey = WakeKey::new(2);
const WAKE_POINTER: WakeKey = WakeKey::new(3);
const WAKE_SAVE: WakeKey = WakeKey::new(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Thumbnails,
    Outline,
    Attachments,
    Layers,
}

impl Panel {
    /// The key of what scrolls in it.
    pub fn list(self) -> &'static str {
        match self {
            Self::Thumbnails => THUMBS,
            Self::Outline => OUTLINE,
            Self::Attachments => ATTACHMENTS,
            Self::Layers => LAYERS,
        }
    }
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
    /// The number last given to a document or a request.
    last_ticket: u64,
    /// That of the work on the open document. Results with another are out of date.
    ticket: u64,

    pub doc: Option<Open>,
    /// The file being opened, while the document before it stays open.
    pub opening: Option<Opening>,
    /// That of the attempt to unlock attachments.
    unlocking: Option<u64>,
    /// Hands a file and its name to the system for printing.
    pub printer: fn(Vec<u8>, String) -> Result<(), String>,
    /// Where to keep [`places`], if anywhere.
    pub places: Option<PathBuf>,
    /// What was last written there, or is about to be, and when.
    left: Option<View>,
    save_at: Option<Instant>,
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
    pub presenting: Option<(Zoom, Scroll, Spread)>,
    wheel: Wheel,
    /// When the pointer last moved during a presentation, until it's hidden.
    pointer_moved: Option<Instant>,
    pub page_input: TextEdit,
    pub find: Find,

    pub offset: [f32; 2],
    pub viewport: [f32; 2],
    device_scale: f32,
    /// When the zoom last changed, until pages that are slow to draw have been asked for again.
    zoomed: Option<Instant>,
    /// Since when a page in view has had nothing to show.
    blank_since: Option<Instant>,
    /// It has been long enough to say so.
    pub loading: bool,
    thumbs_in_view: Vec<usize>,
    /// Offset and height of the thumbnail list.
    pub thumbs_scroll: [f32; 2],
    /// Offset and height of the outline.
    pub outline_scroll: [f32; 2],
    /// Whether to scroll by trackpad ourselves, as Preview does.
    pub glides: bool,
    pub glide: Glide,
    /// That of the list in the side panel, and where that list is.
    pub side_glide: Glide,
    side_at: ScrollPos,
    /// Noted by the view, which is what can ask for it.
    pub reduced_motion: Cell<bool>,
    /// The scroll bars of the pages, down and across, and of the side panel.
    bars: RefCell<[Bar; 3]>,
    pub bar_look: Cell<bars::Look>,
    /// The room at the right and below that scroll bars need, and what they had when the size of
    /// the viewport was last heard.
    bar_rooms: [f32; 2],
    rooms_heard: [f32; 2],
    /// Bring the current page's thumbnail into view once the size of the list is known.
    follow_thumbs: bool,
}

/// A file being opened.
pub struct Opening {
    ticket: u64,
    pub name: String,
    path: Option<PathBuf>,
    since: Instant,
    /// It has been long enough to say so.
    pub slow: bool,
}

/// Turning the wheel during a presentation, as `#mouseWheel` of pdf.js's
/// `web/pdf_presentation_mode.js`.
#[derive(Default)]
struct Wheel {
    turned: Option<Instant>,
    sum: f32,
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
    /// Save an attachment, by its key. The document itself is open already.
    Attachment(String),
}

/// A document and everything worked out about it so far.
pub struct Open {
    pub doc: Document,
    /// The document as drawn, which may be a copy with other layers.
    shown: Document,
    pub name: String,
    pub info: Info,
    fingerprint: String,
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
    pub shown_layers: HashSet<LayerId>,
    first_layers: HashSet<LayerId>,
    /// Those the user has switched, which are to be printed as they are.
    switched_layers: HashSet<LayerId>,
    radio_groups: Vec<Vec<LayerId>>,
    /// The outline item for the page in view, when last asked for.
    pub outline_at: Option<Vec<usize>>,

    pub layout: Layout,
    pub current: usize,
    /// The page the thumbnails were last scrolled for.
    followed: usize,
    pub pages: HashMap<usize, Page>,
    /// What to search, for every page read so far.
    pub words: HashMap<usize, SearchText>,
    pub drawn: HashMap<usize, Drawn>,
    pub details: HashMap<usize, Drawn>,
    pub thumbs: HashMap<usize, Drawn>,
    /// Pages in the tree, which includes those holding a selection that scrolled away.
    pub mounted: Vec<usize>,
    /// First and last page of the text selection.
    pub selection: Option<(usize, usize)>,
    /// The whole document is selected, drawn or not.
    pub all_selected: bool,
    /// The text of each page, while collecting it to copy.
    copying: Option<Vec<Option<String>>>,
    /// Pages that can't be drawn.
    failed: HashSet<usize>,
    /// Go to the current match once its page has been read.
    match_waits: bool,
    /// Print once the first page shows.
    print: bool,

    /// Where to go once the size of the window is known.
    start: Option<Start>,
    history: Vec<Place>,
    /// Index of the entry in `history` that the user is at.
    at: usize,
}

/// Where to begin.
enum Start {
    At(Destination),
    /// Where the reader left off.
    Back(Place),
}

pub struct Page {
    pub contents: Box<Contents>,
    pub access: Box<access::Page>,
    /// The selectable text, for the page upright.
    pub layer: PositionedText,
    /// Its text may differ now that other layers show.
    pub stale: bool,
}

pub struct Drawn {
    pub shot: Shot,
    pub pixels: Pixels,
    /// How long it took.
    took: Duration,
}

/// A point of the document, to return to: a page and how far across and down it, in page sizes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub page: usize,
    pub x: f32,
    pub y: f32,
}

/// Moves `glide` by an event, over an area at an offset out of its most, of some size. Returns
/// whether that can have scrolled it, or nothing if the event is left to Rune.
fn follow(
    glide: &mut Glide,
    e: &WheelEvent,
    (offset, max, view): ([f32; 2], [f32; 2], [f32; 2]),
    tx: &mut Tx,
) -> Option<bool> {
    let is_wheel = !e.precise || e.touch;
    if is_wheel && glide.is_moving() {
        // The scroll that the last frame asked for would undo one that Rune begins now.
        glide.stop();
        let turned = !e.touch && !e.mods.shift;
        if turned {
            glide.nudge([e.dx, e.dy]);
        }
        return turned.then_some(true);
    }
    let time = e.time.unwrap_or_else(|| tx.clock());
    if !is_wheel {
        if e.phase == GesturePhase::Began && e.momentum && glide.is_prompt(time) {
            glide.coast();
        }
        // Rune tells of quick swipes as if they were the system's coasting, too.
        let is_new = e.phase == GesturePhase::Began && !glide.is_prompt(time);
        if !is_new && glide.system_moves([e.dx, e.dy], e.phase == GesturePhase::Ended) {
            return Some(false);
        }
    }
    if e.phase == GesturePhase::Began && !is_wheel
        // Something else, as a key, scrolled in the middle of a swipe.
        || glide.fingers && !glide.is_active()
    {
        glide.begin(offset, max, view, time);
    }
    if is_wheel || !glide.fingers {
        // Some mice are as precise, but don't tell of fingers.
        glide.stop();
        return None;
    }
    if e.dx != 0.0 || e.dy != 0.0 {
        glide.drag([e.dx, e.dy], time);
    }
    if e.phase == GesturePhase::Ended {
        if e.cancelled {
            glide.rest();
        }
        glide.lift(time, tx.clock());
        if glide.is_moving() {
            tx.wake_after(Duration::ZERO);
        }
    }
    Some(true)
}

/// Whether fingers moving by `delta` bring back what is stretched past `0..=end`. The notches of a
/// mouse wheel end a bounce by themselves.
fn returns(offset: f32, end: f32, delta: f32, e: &WheelEvent) -> bool {
    e.precise
        && !e.momentum
        && (offset < 0.0 && delta < 0.0 || offset > end.max(0.0) && delta > 0.0)
}

impl Viewer {
    pub fn new() -> Self {
        let (send, inbox) = channel();
        Self {
            waker: None,
            pool: Pool::new(send),
            inbox,
            last_ticket: 0,
            ticket: 0,
            doc: None,
            opening: None,
            unlocking: None,
            // Tests must neither print nor touch what the user's own viewer has written down.
            printer: if cfg!(test) { |_, _| Ok(()) } else { print },
            places: if cfg!(test) { None } else { places::file() },
            left: None,
            save_at: None,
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
            wheel: Wheel::default(),
            pointer_moved: None,
            page_input: TextEdit::new("1"),
            find: Find::default(),
            offset: [0.0; 2],
            viewport: [0.0; 2],
            device_scale: 1.0,
            zoomed: None,
            blank_since: None,
            loading: false,
            thumbs_in_view: Vec::new(),
            thumbs_scroll: [0.0; 2],
            outline_scroll: [0.0; 2],
            glides: glide::is_needed(),
            glide: Glide::new(),
            side_glide: Glide::new(),
            side_at: ScrollPos::default(),
            reduced_motion: Cell::new(false),
            bars: RefCell::new([Of::Pages, Of::PagesAcross, Of::Side].map(Bar::new)),
            bar_look: Cell::default(),
            bar_rooms: [bars::ROOM, 0.0],
            rooms_heard: [0.0; 2],
            follow_thumbs: false,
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
        self.password = None;
        let ticket = self.begin_opening(name.clone(), Some(path.clone()));
        self.pool.open(ticket, name, None, move || {
            std::fs::read(path).map(Arc::new)
        });
    }

    fn next_ticket(&mut self) -> u64 {
        self.last_ticket += 1;
        self.last_ticket
    }

    pub fn ask_for_file(&mut self, tx: &mut Tx) {
        let options = FileDialogOptions::new().filter("PDF", &["pdf"]);
        tx.open_file(options, |s: &mut Self, chosen, _| match chosen {
            Ok(Some(path)) => s.open_path(&path),
            Ok(None) => {}
            Err(e) => s.notice = Some(format!("Can’t show the file dialog: {e}")),
        });
    }

    fn begin_opening(&mut self, name: String, path: Option<PathBuf>) -> u64 {
        let ticket = self.next_ticket();
        self.opening = Some(Opening {
            ticket,
            name,
            path,
            since: Instant::now(),
            slow: false,
        });
        self.notice = None;
        self.popup = None;
        ticket
    }

    pub fn submit_password(&mut self) {
        let Some(prompt) = &mut self.password else {
            return;
        };
        let name = prompt.name.clone();
        let password = prompt.edit.text.to_string();
        match &mut prompt.purpose {
            Purpose::Open { bytes, path } => {
                let (bytes, path) = (bytes.clone(), path.clone());
                let ticket = self.begin_opening(name.clone(), path);
                self.pool
                    .open(ticket, name, Some(password), move || Ok(bytes));
            }
            Purpose::Attachment(_) => {
                let ticket = self.next_ticket();
                if let Some(open) = &self.doc {
                    self.unlocking = Some(ticket);
                    let with_files = |(page, p): (&usize, &Page)| {
                        (!p.contents.files.is_empty()).then_some(*page)
                    };
                    let pages = open.pages.iter().filter_map(with_files).collect();
                    self.pool.unlock(ticket, open.doc.clone(), pages, password);
                }
            }
        }
    }

    /// Gives up on what needed the password. A document that was open stays so.
    pub fn cancel_password(&mut self) {
        self.password = None;
        self.opening = None;
        self.unlocking = None;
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

    fn opened(&mut self, loaded: Loaded, name: String, path: Option<PathBuf>, tx: &mut Tx) {
        self.save_place();
        if self.presenting.is_some() {
            self.toggle_presentation(tx);
        }
        let Loaded {
            doc,
            shown,
            info,
            view,
            labels,
            lang,
            outline,
            attachments,
            layers,
            visible_layers,
            radio_groups,
            fingerprint,
        } = loaded;
        let title = match info.title.as_deref().map(str::trim) {
            Some(title) if !title.is_empty() => format!("{title} – {name}"),
            _ => name.clone(),
        };
        tx.set_title(title);
        tx.set_represented_file(path);

        self.password = None;
        self.unlocking = None;
        self.zoomed = None;
        self.find.clear_results();
        self.thumbs_in_view.clear();
        self.outline_scroll = [0.0; 2];
        self.glide.stop();
        self.side_glide.stop();
        self.ticket = self.next_ticket();
        self.pool
            .set_document(self.ticket, doc.clone(), shown.clone());
        self.doc = Some(Open {
            labels,
            lang,
            outline,
            locked: doc.attachments_locked(),
            attachments,
            layers,
            first_layers: visible_layers.clone(),
            shown_layers: visible_layers,
            switched_layers: HashSet::new(),
            radio_groups,
            outline_at: None,
            name,
            info,
            fingerprint,
            toggled: HashSet::new(),
            layout: Layout::default(),
            current: 0,
            followed: 0,
            pages: HashMap::new(),
            words: HashMap::new(),
            drawn: HashMap::new(),
            details: HashMap::new(),
            thumbs: HashMap::new(),
            mounted: Vec::new(),
            selection: None,
            all_selected: false,
            copying: None,
            failed: HashSet::new(),
            match_waits: false,
            print: view.print,
            start: None,
            history: Vec::new(),
            at: 0,
            shown,
            doc,
        });
        self.begin_at(&view);
        self.go_to_start(tx);
        if self.find.open {
            self.find.restart(self.current());
        } else {
            self.find.active = false;
        }
    }

    /// Shows the document as the reader left it, or else as it asks to be shown. As
    /// `_initializePageLabels` and what follows it in pdf.js's `web/app.js`.
    fn begin_at(&mut self, view: &InitialView) {
        let Some(open) = &mut self.doc else { return };
        self.left = self
            .places
            .as_deref()
            .and_then(|file| places::load(file, &open.fingerprint));
        let panel_was_open = self.panel.is_some();
        let panel = if let Some(left) = &self.left {
            (self.zoom, self.rotation) = (left.zoom, left.rotation);
            (self.scroll, self.spread) = (left.scroll, left.spread);
            open.start = Some(Start::Back(left.place));
            left.panel
        } else {
            (self.zoom, self.rotation) = (Zoom::Auto, Rotation::None);
            // Whatever the layout, pages scroll. A reader who only has one page to scroll could
            // think that it's the only one.
            self.scroll = Scroll::Vertical;
            self.spread = match view.layout {
                Some(PageLayout::TwoColumnLeft | PageLayout::TwoPageLeft) => Spread::Odd,
                Some(PageLayout::TwoColumnRight | PageLayout::TwoPageRight) => Spread::Even,
                Some(PageLayout::SinglePage | PageLayout::OneColumn) | None => Spread::None,
            };
            let top = Destination { page: 0, kind: TOP };
            open.start = Some(Start::At(view.destination.unwrap_or(top)));
            match view.sidebar {
                SidebarMode::Outline => Some(Panel::Outline),
                SidebarMode::Thumbnails => Some(Panel::Thumbnails),
                SidebarMode::Attachments => Some(Panel::Attachments),
                SidebarMode::Layers => Some(Panel::Layers),
                // Keep the user's sidebar open.
                SidebarMode::Closed => panel_was_open.then_some(Panel::Thumbnails),
            }
        };
        let is_empty = match panel {
            None | Some(Panel::Thumbnails) => false,
            Some(Panel::Outline) => open.outline.is_empty(),
            Some(Panel::Attachments) => open.attachments.is_empty(),
            Some(Panel::Layers) => open.layers.is_empty(),
        };
        self.show_panel(if is_empty {
            panel_was_open.then_some(Panel::Thumbnails)
        } else {
            panel
        });
    }

    pub fn show_panel(&mut self, panel: Option<Panel>) {
        self.panel = panel;
        self.follow_thumbs = true;
        self.side_glide.stop();
        self.side_at = ScrollPos::default();
    }

    fn go_to_start(&mut self, tx: &mut Tx) {
        if self.viewport[0] <= 0.0 {
            return;
        }
        let Some(start) = self.doc.as_mut().and_then(|d| d.start.take()) else {
            return;
        };
        match start {
            Start::At(to) => {
                self.lay_out();
                self.jump(to, tx);
            }
            Start::Back(mut place) => {
                place.page = place.page.min(self.page_count().saturating_sub(1));
                if let Some(open) = &mut self.doc {
                    open.current = place.page;
                }
                self.lay_out();
                self.put(place, [0.0, 0.0], tx);
            }
        }
        if let Some(open) = &mut self.doc {
            open.history.clear();
            open.at = 0;
        }
        self.refresh(tx);
    }

    pub fn save_copy(&mut self, tx: &mut Tx) {
        let Some(open) = &self.doc else { return };
        save(tx, open.name.clone(), open.doc.data());
    }

    /// Saves an attachment, once it has been decrypted if need be.
    pub fn save_attachment(&mut self, file: &Attachment, tx: &mut Tx) {
        let Some(open) = &self.doc else { return };
        let name = file.name.clone();
        // One found on a page before the password was given is in the list by now.
        let known = || {
            open.attachments
                .iter()
                .find(|a| a.key == file.key)?
                .data
                .clone()
        };
        match file.data.clone().or_else(known) {
            Some(data) => save(tx, name, data),
            None if open.locked => {
                self.ask_for_password(name, Purpose::Attachment(file.key.clone()), tx);
            }
            None => self.notice = Some(format!("Can’t decrypt {name}.")),
        }
    }

    fn unlocked(&mut self, result: Result<(Document, Vec<Attachment>), OpenError>, tx: &mut Tx) {
        // Nobody is waiting any more if the prompt was cancelled.
        let Some(prompt) = &self.password else { return };
        let (Purpose::Attachment(key), name) = (&prompt.purpose, prompt.name.clone()) else {
            return;
        };
        let key = key.clone();
        match result {
            Ok((doc, attachments)) => {
                self.password = None;
                let ticket = self.next_ticket();
                let Some(open) = &mut self.doc else { return };
                self.ticket = ticket;
                self.pool
                    .set_document(ticket, doc.clone(), open.shown.clone());
                let file = attachments.iter().find(|a| a.key == key).cloned();
                open.attachments = attachments;
                open.locked = false;
                open.doc = doc;
                if let Some(file) = file {
                    self.save_attachment(&file, tx);
                }
            }
            Err(OpenError::PasswordNeeded | OpenError::WrongPassword) => {
                self.ask_for_password(name, Purpose::Attachment(key), tx);
            }
            Err(e) => {
                self.password = None;
                self.notice = Some(format!("Can’t open {name}: {e}."));
            }
        }
    }

    pub fn print(&mut self) {
        let Some(open) = &self.doc else { return };
        let layers = open
            .doc
            .printed_layers(&open.shown_layers, &open.switched_layers);
        if let Err(e) = (self.printer)(open.doc.printable(&layers), open.name.clone()) {
            self.notice = Some(format!("Can’t print: {e}"));
        }
    }

    // Remembering the place

    /// How the document would be shown again.
    fn view_now(&self) -> Option<View> {
        let open = self.doc.as_ref().filter(|d| d.start.is_none())?;
        let mut place = self.place_at([0.0, 0.0])?;
        let (zoom, scroll, spread) = match self.presenting {
            Some(before) => {
                place = Place {
                    page: open.current,
                    x: 0.0,
                    y: 0.0,
                };
                before
            }
            None => (self.zoom, self.scroll, self.spread),
        };
        Some(View {
            place,
            zoom,
            rotation: self.rotation,
            panel: self.panel,
            scroll,
            spread,
        })
    }

    /// Writes down the place where the reader is, if it has changed.
    pub fn save_place(&mut self) {
        self.save_at = None;
        let (Some(file), Some(view)) = (&self.places, self.view_now()) else {
            return;
        };
        if self.left.as_ref() == Some(&view) {
            return;
        }
        if let Some(open) = &self.doc {
            // Not worth bothering the reader with if it fails.
            let _ = places::save(file, &open.fingerprint, &view);
        }
        self.left = Some(view);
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
        self.scale = self.zoom.resolve(
            self.page_size(current),
            self.viewport,
            self.scroll,
            self.spread,
        );
        let sizes: Vec<_> = (0..count)
            .map(|i| {
                let (w, h) = self.page_size(i);
                (w * self.scale, h * self.scale)
            })
            .collect();
        let layout = Layout::new(&sizes, self.scroll, self.spread, self.viewport, current);
        if self.presenting.is_none() {
            let gap = [SIDE_PADDING, 2.0 * GAP];
            let grow = (!matches!(self.zoom, Zoom::Scale(_))).then_some(gap);
            self.bar_rooms = bars::rooms(self.rooms_heard, self.viewport, layout.needs, grow);
        }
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

    /// Scrolls the pages. Returns whether anything else on screen has to change.
    pub fn scroll_to(&mut self, to: [f32; 2], tx: &mut Tx) -> bool {
        self.glide.stop();
        self.move_to(to, tx)
    }

    fn move_to(&mut self, [x, y]: [f32; 2], tx: &mut Tx) -> bool {
        let Some(open) = &self.doc else { return false };
        let limit = |v: f32, size: f32, view: f32| v.clamp(0.0, (size - view).max(0.0));
        self.offset = [
            limit(x, open.layout.size[0], self.viewport[0]),
            limit(y, open.layout.size[1], self.viewport[1]),
        ];
        tx.scroll_to_instant(PAGES, self.offset[0], self.offset[1]);
        self.follow_bars(Some(tx.clock()));
        self.refresh(tx)
    }

    /// Scrolls in answer to the user, which most of the time leaves what is on the pages alone.
    pub fn scroll_by_hand(&mut self, to: [f32; 2], tx: &mut Tx) {
        if !self.scroll_to(to, tx) {
            tx.live_only();
        }
    }

    /// Scrolls the pages by trackpad. Returns whether that is done, or left to Rune.
    pub fn wheel_over_pages(&mut self, e: &WheelEvent, tx: &mut Tx) -> bool {
        if !self.glides {
            self.swipe_begins(e, tx);
            return false;
        }
        let Some(open) = &self.doc else { return false };
        let [w, h] = open.layout.size;
        let max = [w - self.viewport[0], h - self.viewport[1]];
        self.glide.bounces = !self.reduced_motion.get();
        let taken = follow(&mut self.glide, e, (self.offset, max, self.viewport), tx);
        self.follow_bars(Some(tx.clock()));
        if taken != Some(true) || !self.move_to(self.glide.offset(), tx) {
            tx.live_only();
        }
        taken.is_some()
    }

    /// The same for the list in the side panel.
    pub fn wheel_over_side(&mut self, key: &'static str, e: &WheelEvent, tx: &mut Tx) -> bool {
        if !self.glides {
            if key == THUMBS {
                self.thumbs_swipe_begins(e, tx);
            }
            return false;
        }
        let at = &self.side_at;
        self.side_glide.bounces = !self.reduced_motion.get();
        let place = (at.offset, at.max, at.viewport);
        let taken = follow(&mut self.side_glide, e, place, tx);
        if taken == Some(true) {
            tx.scroll_to_instant(key, 0.0, self.side_glide.offset()[1]);
        }
        self.follow_bars(Some(tx.clock()));
        tx.live_only();
        taken.is_some()
    }

    /// The list in the side panel scrolled or changed size.
    pub fn side_scrolled(&mut self, at: ScrollPos, now: f64) {
        if at.source == ScrollSource::Direct {
            self.side_glide.stop();
        }
        self.side_at = at;
        self.follow_bars(Some(now));
    }

    // Scroll bars

    pub fn bar(&self, of: Of) -> RefMut<'_, Bar> {
        RefMut::map(self.bars.borrow_mut(), |bars| &mut bars[of as usize])
    }

    /// The room that the bars of the pages take at the right and below.
    pub fn bar_rooms(&self) -> [f32; 2] {
        if self.bar_look.get().over || self.presenting.is_some() {
            [0.0; 2]
        } else {
            self.bar_rooms
        }
    }

    /// The room for the one in the side panel, which is there even when nothing overflows.
    pub fn side_room(&self) -> f32 {
        if self.bar_look.get().over {
            0.0
        } else {
            bars::ROOM
        }
    }

    /// Moves the bars to where things are. Those that show only then do if something has moved by
    /// the time `now`.
    pub fn follow_bars(&self, now: Option<f64>) {
        let follow = |of: Of, offset: f32, view: f32, content: f32, shift: f32| {
            let end = (content - view).max(0.0);
            let place = BarPlace {
                offset: offset.clamp(0.0, end),
                view,
                content,
                // Of a stretch either Rune or the glide knows.
                past: offset - offset.clamp(0.0, end) - shift,
            };
            self.bar(of).follow(place, now);
        };
        if let Some(open) = &self.doc {
            let shift = self.glide.shift.get();
            for of in [Of::Pages, Of::PagesAcross] {
                let i = of.axis();
                follow(
                    of,
                    self.offset[i],
                    self.viewport[i],
                    open.layout.size[i],
                    shift[i],
                );
            }
        }
        let (at, glide) = (&self.side_at, &self.side_glide);
        let from = if glide.is_active() {
            glide.offset()
        } else {
            at.offset
        };
        follow(
            Of::Side,
            from[1],
            at.viewport[1],
            at.max[1] + at.viewport[1],
            glide.shift.get()[1],
        );
    }

    /// Scrolls as a scroll bar asks.
    pub fn scroll_by_bar(&mut self, of: Of, go: Go, tx: &mut Tx) {
        match (of, go) {
            (Of::Side, _) => {
                self.side_glide.stop();
                if let Some(panel) = self.panel {
                    match go {
                        Go::To(y) => tx.scroll_to_instant(panel.list(), 0.0, y),
                        Go::Page(by) => tx.scroll_page(panel.list(), by),
                    }
                }
                tx.live_only();
            }
            (_, Go::To(to)) => {
                let mut offset = self.offset;
                offset[of.axis()] = to;
                self.scroll_by_hand(offset, tx);
            }
            (Of::PagesAcross, Go::Page(by)) => {
                let [x, y] = self.offset;
                self.scroll_by_hand([x + 0.9 * self.viewport[0] * by as f32, y], tx);
            }
            (Of::Pages, Go::Page(by)) => {
                self.glide.stop();
                tx.scroll_page(PAGES, by);
                tx.live_only();
            }
        }
    }

    pub fn wheel_over_bar(&mut self, of: Of, e: &WheelEvent, tx: &mut Tx) -> bool {
        match (of, self.panel) {
            (Of::Side, Some(panel)) => self.wheel_over_side(panel.list(), e, tx),
            (Of::Side, None) => false,
            _ => self.wheel_over_pages(e, tx),
        }
    }

    /// Moves on what coasts or springs back. Returns whether anything else has to change.
    fn step_glides(&mut self, tx: &mut Tx) -> bool {
        let now = tx.clock();
        let mut changed = false;
        if self.glide.is_moving() {
            self.glide.step(now);
            // Asking for the same place again would undo a scroll that has just begun.
            if self.glide.offset() != self.offset {
                changed = self.move_to(self.glide.offset(), tx);
            }
        }
        if self.side_glide.is_moving() {
            let from = self.side_glide.offset();
            self.side_glide.step(now);
            let to = self.side_glide.offset();
            if let Some(panel) = self.panel
                && to != from
            {
                tx.scroll_to_instant(panel.list(), 0.0, to[1]);
            }
        }
        if self.glide.is_moving() || self.side_glide.is_moving() {
            self.follow_bars(Some(now));
            tx.wake_after(Duration::ZERO);
        }
        changed
    }

    /// Hears how each swipe over the pages begins. Rune would have one that starts during a bounce
    /// first undo the stretch, at twenty times its length, before anything scrolls. One that heads
    /// back into the document ends the bounce instead.
    pub fn swipe_begins(&mut self, e: &WheelEvent, tx: &mut Tx) {
        let Some(open) = &self.doc else { return };
        let [w, h] = open.layout.size;
        if returns(self.offset[0], w - self.viewport[0], e.dx, e)
            || returns(self.offset[1], h - self.viewport[1], e.dy, e)
        {
            self.scroll_by_hand(self.offset, tx);
        } else {
            tx.live_only();
        }
    }

    /// The scrolled area moved or changed size.
    pub fn on_scroll(&mut self, at: ScrollPos, tx: &mut Tx) {
        self.device_scale = tx.scale();
        let resized = self.viewport != at.viewport;
        if resized {
            let anchor = [at.viewport[0] / 2.0, 0.0];
            let place = self.place_at(anchor);
            self.viewport = at.viewport;
            self.rooms_heard = self.bar_rooms();
            if self.doc.as_ref().is_some_and(|d| d.start.is_some()) {
                return self.go_to_start(tx);
            }
            let scale = self.scale;
            self.lay_out();
            if self.scale != scale {
                self.zooming(tx);
            }
            if let Some(place) = place {
                self.put(place, anchor, tx);
            }
            return;
        }
        // This tells of the last frame, which the glide is already past.
        let glides = self.glide.is_active() && at.source != ScrollSource::Direct;
        if self.offset == at.offset || glides {
            return tx.live_only();
        }
        self.glide.stop();
        self.offset = at.offset;
        self.follow_bars(Some(tx.clock()));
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
        self.follow_page(tx);
        if !self.page_input.focused {
            let label = self.page_label(self.current());
            if self.page_input.text != label {
                self.page_input = TextEdit::new(label);
                changed = true;
            }
        }
        self.request_work();
        changed |= self.note_waiting(tx);
        if self.places.is_some() && self.save_at.is_none() {
            self.save_at = Some(Instant::now() + SAVE_AFTER);
            tx.wake_after_key(WAKE_SAVE, SAVE_AFTER);
        }
        changed
    }

    /// Notes what the reader is waiting for. Returns whether there is something new to say.
    fn note_waiting(&mut self, tx: &mut Tx) -> bool {
        let area = self.view_area();
        let is_blank = self.doc.as_ref().is_some_and(|open| {
            let in_view = open.layout.within(area);
            in_view.iter().any(|p| !open.drawn.contains_key(p))
        });
        self.blank_since = is_blank.then(|| self.blank_since.unwrap_or_else(Instant::now));
        let mut soonest = None;
        let mut is_late = |since: Instant| {
            let left = PATIENCE.saturating_sub(since.elapsed());
            if !left.is_zero() {
                soonest = Some(soonest.map_or(left, |s: Duration| s.min(left)));
            }
            left.is_zero()
        };
        let loading = self.blank_since.is_some_and(&mut is_late);
        let mut changed = std::mem::replace(&mut self.loading, loading) != loading;
        if let Some(opening) = &mut self.opening {
            let slow = is_late(opening.since);
            changed |= std::mem::replace(&mut opening.slow, slow) != slow;
        }
        if let Some(left) = soonest {
            tx.wake_after_key(WAKE_BUSY, left);
        }
        changed
    }

    /// Keeps the thumbnails in step with the pages.
    fn follow_page(&mut self, tx: &mut Tx) {
        if let Some(open) = &mut self.doc
            && open.followed != open.current
        {
            open.followed = open.current;
            self.follow_thumb(tx);
        }
    }

    /// Scrolls the thumbnails so that the current page's is among them.
    fn follow_thumb(&mut self, tx: &mut Tx) {
        if self.panel != Some(Panel::Thumbnails) {
            return;
        }
        let [top, height] = self.thumbs_scroll;
        let Some(open) = self.doc.as_ref().filter(|_| height > 0.0) else {
            self.follow_thumbs = true;
            return;
        };
        let rows = sidebar::ThumbRows::new(self, open);
        let row = open.current / rows.across;
        let (from, size) = (rows.tops[row], rows.heights[row]);
        // Leave part of the next one showing.
        let margin = (size / 3.0).min(((height - size) / 2.0).max(0.0));
        let to = if from < top {
            from - margin
        } else if from + size > top + height {
            from + size + margin - height
        } else {
            return;
        };
        let to = to.clamp(0.0, (rows.total - height).max(0.0));
        self.thumbs_scroll[0] = to;
        self.side_glide.stop();
        tx.scroll_to_instant(THUMBS, 0.0, to);
    }

    /// As [`Self::swipe_begins`], over the thumbnails.
    pub fn thumbs_swipe_begins(&mut self, e: &WheelEvent, tx: &mut Tx) {
        let Some(open) = &self.doc else { return };
        let [top, height] = self.thumbs_scroll;
        let end = (sidebar::ThumbRows::new(self, open).total - height).max(0.0);
        if returns(top, end, e.dy, e) {
            self.thumbs_scroll[0] = top.clamp(0.0, end);
            tx.scroll_to_instant(THUMBS, 0.0, self.thumbs_scroll[0]);
        }
        tx.live_only();
    }

    /// The thumbnail list scrolled or changed size.
    pub fn thumbs_scrolled(&mut self, at: ScrollPos, tx: &mut Tx) {
        self.side_scrolled(at, tx.clock());
        self.thumbs_scroll = [at.offset[1], at.viewport[1]];
        if std::mem::take(&mut self.follow_thumbs) {
            self.follow_thumb(tx);
        }
        let [top, height] = self.thumbs_scroll;
        let Some(open) = &self.doc else { return };
        let pages = sidebar::ThumbRows::new(self, open).pages_within(top, top + height);
        if self.thumbs_in_view != pages {
            self.thumbs_in_view = pages;
            self.request_work();
        }
        tx.instant();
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
        // Drawing at every size on the way to another zoom would hold up the one that counts.
        let settling = self.zoomed.is_some();
        let wait = |page: usize| {
            let before = open.drawn.get(&page).filter(|d| d.shot.scale > 0.0);
            settling && before.is_some_and(|d| d.took > SLOW)
        };
        let unread = |page: usize| open.pages.get(&page).is_none_or(|p| p.stale);
        if open.match_waits
            && let Some((page, _)) = self.find.current_match()
            && unread(page)
        {
            jobs.push(Job::Contents(page));
        }
        let in_view = open.layout.within(area);
        for &page in &in_view {
            let shot = self.page_shot(page);
            if !has(&open.drawn, shot) && !wait(page) {
                jobs.push(Job::Page(shot));
            }
            if unread(page) {
                jobs.push(Job::Contents(page));
            }
        }
        for &page in &in_view {
            if let Some(shot) = self.detail_shot(page)
                && !has(&open.details, shot)
                && !wait(page)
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
            if kept && !has(&open.drawn, shot) && !wait(page) {
                jobs.push(Job::Page(shot));
            }
            if unread(page) {
                jobs.push(Job::Contents(page));
            }
        }
        let searching = self.find.is_active();
        if searching || open.copying.is_some() {
            let needed = |page: usize| {
                let to_copy = open.copying.as_ref().is_some_and(|c| c[page].is_none());
                to_copy || searching && !open.words.contains_key(&page)
            };
            let count = open.doc.page_count();
            let from = open.current;
            jobs.extend(
                (0..count)
                    .map(|i| (from + i) % count)
                    .filter(|p| needed(*p))
                    .take(SEARCH_AHEAD)
                    .map(Job::Text),
            );
        }
        self.pool.want(jobs);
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
        if self.zoomed.is_some_and(|at| at.elapsed() >= SETTLE) {
            self.zoomed = None;
            self.request_work();
        }
        changed |= if changed {
            self.refresh(tx)
        } else {
            self.note_waiting(tx)
        };
        changed |= self.step_glides(tx);
        self.hide_pointer(tx);
        if self.save_at.is_some_and(|at| at <= Instant::now()) {
            self.save_place();
        }
        self.finish_copy(tx);
        if let Some(open) = &mut self.doc
            && open.print
            && open.drawn.contains_key(&open.current)
        {
            open.print = false;
            self.print();
        }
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
            } => {
                let Some(opening) = self.opening.take_if(|o| o.ticket == ticket) else {
                    return false;
                };
                match result {
                    Ok(loaded) => self.opened(*loaded, name, opening.path, tx),
                    Err(OpenError::PasswordNeeded | OpenError::WrongPassword) => {
                        let path = opening.path;
                        self.ask_for_password(name, Purpose::Open { bytes, path }, tx);
                    }
                    Err(e) => self.fail(&name, &e.to_string()),
                }
            }
            Message::Unreadable { ticket, error } => {
                let Some(opening) = self.opening.take_if(|o| o.ticket == ticket) else {
                    return false;
                };
                self.fail(&opening.name, &error);
            }
            Message::Drawn {
                ticket,
                job,
                bitmap,
                took,
            } => {
                self.pool.received(ticket, job);
                if ticket != self.ticket {
                    return false;
                }
                self.drawn(job, bitmap, took);
            }
            Message::Read {
                ticket,
                page,
                contents,
                access,
            } => {
                self.pool.received(ticket, Job::Contents(page));
                if ticket != self.ticket {
                    return false;
                }
                self.read(page, contents, access, tx);
            }
            Message::Text {
                ticket,
                page,
                text,
                search,
            } => {
                self.pool.received(ticket, Job::Text(page));
                let Some(open) = self.doc.as_mut().filter(|_| ticket == self.ticket) else {
                    return false;
                };
                open.words.insert(page, search);
                if let Some(copying) = &mut open.copying {
                    copying[page] = Some(text);
                }
            }
            Message::Unlocked { ticket, result } if self.unlocking == Some(ticket) => {
                self.unlocking = None;
                self.unlocked(result, tx);
            }
            Message::Layered {
                ticket,
                visible,
                shown,
            } if ticket == self.ticket => self.layered(&visible, shown),
            // For a document that has since been replaced.
            _ => return false,
        }
        true
    }

    fn fail(&mut self, name: &str, error: &str) {
        self.password = None;
        self.notice = Some(format!("Can’t open {name}: {error}."));
    }

    /// Takes in the contents of a page.
    fn read(
        &mut self,
        page: usize,
        mut contents: Box<Contents>,
        access: Box<access::Page>,
        tx: &mut Tx,
    ) {
        let layer = self.text_layer(page, &contents);
        let Some(open) = &mut self.doc else { return };
        if let Some(copying) = &mut open.copying {
            copying[page] = Some(contents.text.text().to_owned());
        }
        add_files(&mut open.attachments, &contents.files);
        open.words
            .insert(page, std::mem::take(&mut contents.search));
        open.pages.insert(
            page,
            Page {
                contents,
                access,
                layer,
                stale: false,
            },
        );
        // Forget pages far from here. Selected ones stay mounted, and so aren't forgotten.
        while open.pages.len() > open.mounted.len() + KEPT_CONTENTS {
            let current = open.current;
            let far = open.pages.keys().copied();
            let far = far.filter(|p| *p != page && !open.mounted.contains(p));
            let Some(far) = far.max_by_key(|p| p.abs_diff(current)) else {
                break;
            };
            open.pages.remove(&far);
        }
        if open.match_waits && self.find.current_match().is_some_and(|(p, _)| p == page) {
            self.show_match(tx);
        }
    }

    fn drawn(&mut self, job: Job, bitmap: Option<pdf_core::Bitmap>, took: Duration) {
        let area = self.view_area();
        let Some(open) = &mut self.doc else { return };
        if let (Job::Page(shot), None) = (job, &bitmap)
            && open.failed.insert(shot.page)
        {
            self.notice = Some("An error occurred while rendering the page.".into());
        }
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
            map.insert(shot.page, Drawn { shot, pixels, took });
        };
        match job {
            Job::Page(shot) => map(open, shot, false),
            Job::Thumbnail(shot) => map(open, shot, true),
            Job::Contents(_) | Job::Text(_) => {}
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

    #[cfg(test)]
    pub fn drawing_failed(&mut self, page: usize) {
        let job = Job::Page(self.page_shot(page));
        self.drawn(job, None, Duration::ZERO);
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
        self.follow_page(tx);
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
        let here = self.place_at([0.0, 0.0]);
        if let Some(open) = &mut self.doc {
            open.current = page;
        }
        let zoom = match to.kind {
            DestKind::Point { zoom, .. } => zoom.filter(|z| *z > 0.0).map(Zoom::Scale),
            DestKind::Page => Some(Zoom::PageFit),
            DestKind::Width { .. } | DestKind::WidthHere => Some(Zoom::PageWidth),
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
            DestKind::WidthHere => {
                if let Some(here) = here {
                    self.put(Place { page, ..here }, [0.0, 0.0], tx);
                }
                return;
            }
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
            Action::Attachment(name) => {
                let files = self.doc.as_ref().map_or(&[][..], |d| &d.attachments);
                let file = files.iter().find(|a| a.key == *name || a.name == *name);
                match file.cloned() {
                    Some(file) => self.save_attachment(&file, tx),
                    None => {
                        self.notice = Some(format!("This document has no attachment named {name}"));
                    }
                }
            }
            Action::SetLayers(change) => self.set_layers(change),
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
        self.zooming(tx);
        self.rearrange(anchor, tx);
    }

    /// Puts off drawing pages that are slow to draw until the zoom settles.
    fn zooming(&mut self, tx: &mut Tx) {
        self.zoomed = Some(Instant::now());
        tx.wake_after_key(WAKE_ZOOM, SETTLE);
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
            Some((zoom, scroll, spread)) => {
                (self.zoom, self.scroll, self.spread) = (zoom, scroll, spread);
                self.pointer_moved = None;
                tx.set_pointer_mode(PointerMode::FREE);
                tx.set_full_screen(false);
            }
            None if self.doc.is_some() => {
                self.presenting = Some((self.zoom, self.scroll, self.spread));
                (self.zoom, self.scroll, self.spread) = (Zoom::PageFit, Scroll::Page, Spread::None);
                self.popup = None;
                (self.find.open, self.find.active) = (false, false);
                self.wheel = Wheel::default();
                self.pointer_moves(tx);
                tx.clear_text_selection();
                tx.set_full_screen(true);
            }
            None => return,
        }
        self.lay_out();
        self.jump(Destination { page, kind: TOP }, tx);
        tx.instant();
    }

    /// The pointer shows for a while each time it moves during a presentation.
    pub fn pointer_moves(&mut self, tx: &mut Tx) {
        if self.presenting.is_none() {
            return;
        }
        if self.pointer_moved.replace(Instant::now()).is_none() {
            tx.set_pointer_mode(PointerMode::FREE);
        }
        tx.wake_after_key(WAKE_POINTER, POINTER_SHOWS);
    }

    fn hide_pointer(&mut self, tx: &mut Tx) {
        if self.presenting.is_some()
            && self
                .pointer_moved
                .take_if(|at| at.elapsed() >= POINTER_SHOWS)
                .is_some()
        {
            tx.set_pointer_mode(PointerMode::hidden());
        }
    }

    #[cfg(test)]
    pub fn pointer_hidden(&self) -> bool {
        self.presenting.is_some() && self.pointer_moved.is_none()
    }

    /// Turns pages with the wheel during a presentation.
    pub fn wheel_turns(&mut self, e: &WheelEvent, tx: &mut Tx) {
        const COOLDOWN: Duration = Duration::from_millis(50);
        /// Points to scroll for one page, or one notch of a wheel.
        const PER_PAGE: f32 = 90.0;
        // Pages would go on turning after the fingers have left the trackpad.
        let cooling = self.wheel.turned.is_some_and(|at| at.elapsed() < COOLDOWN);
        if e.momentum || cooling {
            return;
        }
        let main = |x: f32, y: f32| if x.abs() > y.abs() { x } else { y };
        let delta = match e.ticks {
            Some(ticks) => main(e.ticks_x.unwrap_or(0.0), ticks),
            None => main(e.dx, e.dy) / PER_PAGE,
        };
        if self.wheel.sum * delta < 0.0 {
            self.wheel.sum = 0.0;
        }
        self.wheel.sum += delta;
        if self.wheel.sum.abs() >= 0.999 {
            let by = if self.wheel.sum > 0.0 { -1 } else { 1 };
            self.wheel.sum = 0.0;
            if self.turn_page(by, tx) {
                self.wheel.turned = Some(Instant::now());
            }
        }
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

    pub fn toggle_layer(&mut self, layer: LayerId) {
        self.set_layers(&SetLayers {
            changes: vec![(LayerChange::Toggle, layer)],
            keep_radio_groups: true,
        });
    }

    /// As `setOCGState` of pdf.js's `src/display/optional_content_config.js`.
    fn set_layers(&mut self, to: &SetLayers) {
        let Some(open) = &mut self.doc else { return };
        let mut layers = open.shown_layers.clone();
        for (change, layer) in &to.changes {
            let show = match change {
                LayerChange::Show => true,
                LayerChange::Hide => false,
                LayerChange::Toggle => !layers.contains(layer),
            };
            if show && to.keep_radio_groups {
                for group in open.radio_groups.iter().filter(|g| g.contains(layer)) {
                    layers.retain(|l| !group.contains(l));
                }
            }
            if show {
                layers.insert(*layer);
            } else {
                layers.remove(layer);
            }
        }
        open.switched_layers
            .extend(layers.symmetric_difference(&open.shown_layers));
        self.show_layers(layers);
    }

    pub fn can_reset_layers(&self) -> bool {
        self.doc
            .as_ref()
            .is_some_and(|d| d.shown_layers != d.first_layers)
    }

    /// Goes back to the layers the document showed at first.
    pub fn reset_layers(&mut self) {
        let Some(open) = &mut self.doc else { return };
        open.switched_layers.clear();
        let layers = open.first_layers.clone();
        self.show_layers(layers);
    }

    fn show_layers(&mut self, layers: HashSet<LayerId>) {
        let Some(open) = self.doc.as_mut().filter(|d| d.shown_layers != layers) else {
            return;
        };
        open.shown_layers = layers.clone();
        self.pool.show_layers(self.ticket, open.doc.clone(), layers);
    }

    /// The document is ready to be drawn with other layers.
    fn layered(&mut self, visible: &HashSet<LayerId>, shown: Option<Document>) {
        let ticket = self.next_ticket();
        // The user may have switched another one since.
        let Some(open) = self.doc.as_mut().filter(|d| d.shown_layers == *visible) else {
            return;
        };
        let Some(shown) = shown else {
            self.notice = Some("Can’t change the layers of this document.".into());
            return;
        };
        self.ticket = ticket;
        self.pool
            .set_document(ticket, open.doc.clone(), shown.clone());
        open.shown = shown;
        // Keep the old images and contents until the new ones replace them.
        for image in open.drawn.values_mut().chain(open.thumbs.values_mut()) {
            image.shot.scale = 0.0;
        }
        for page in open.pages.values_mut() {
            page.stale = true;
        }
        open.details.clear();
        open.words.clear();
        open.match_waits = false;
        if let Some(copying) = &mut open.copying {
            copying.fill(None);
        }
        let current = open.current;
        self.find.refresh(current);
        self.request_work();
    }

    // The outline

    /// Whether the children of an outline item show.
    pub fn is_expanded(open: &Open, path: &[usize], item: &OutlineItem) -> bool {
        item.open != open.toggled.contains(path)
    }

    /// Expands or collapses an outline item, or everything under it as well.
    pub fn toggle_outline(&mut self, path: &[usize], all: bool) {
        let Some(open) = &mut self.doc else { return };
        let Some(item) = item_at(&open.outline, path) else {
            return;
        };
        let to = !Self::is_expanded(open, path, item);
        let mut flips = HashSet::new();
        if all {
            expand(item, &mut path.to_vec(), to, &mut flips);
            open.toggled.retain(|p| !p.starts_with(path));
        } else if item.open != to {
            flips.insert(path.to_vec());
        }
        open.toggled.remove(path);
        open.toggled.extend(flips);
    }

    /// Expands or collapses the whole outline.
    pub fn expand_outline(&mut self, to: bool) {
        let Some(open) = &mut self.doc else { return };
        let mut flips = HashSet::new();
        for (i, item) in open.outline.iter().enumerate() {
            expand(item, &mut vec![i], to, &mut flips);
        }
        open.toggled = flips;
    }

    /// Finds the outline item that the page in view belongs to: the first of those that lead to
    /// the nearest page not after it.
    pub fn find_in_outline(&mut self, tx: &mut Tx) {
        let Some(open) = &mut self.doc else { return };
        let mut best: Option<(usize, Vec<usize>)> = None;
        let mut level: Vec<(Vec<usize>, &OutlineItem)> = open
            .outline
            .iter()
            .enumerate()
            .map(|(i, item)| (vec![i], item))
            .collect();
        while !level.is_empty() {
            for (path, item) in &level {
                if let Some(Action::GoTo(to)) = &item.action
                    && to.page <= open.current
                    && best.as_ref().is_none_or(|(page, _)| to.page > *page)
                {
                    best = Some((to.page, path.clone()));
                }
            }
            level = level
                .iter()
                .flat_map(|(path, item)| {
                    let children = item.children.iter().enumerate();
                    children.map(|(i, child)| ([&path[..], &[i]].concat(), child))
                })
                .collect();
        }
        let Some((_, path)) = best else { return };
        for depth in 1..path.len() {
            let above = &path[..depth];
            let shut = item_at(&open.outline, above)
                .is_some_and(|item| !Self::is_expanded(open, above, item));
            // Its state is the other way round from now on.
            if shut && !open.toggled.remove(above) {
                open.toggled.insert(above.to_vec());
            }
        }
        let row = sidebar::outline_rows(open)
            .iter()
            .position(|r| r.path == path);
        open.outline_at = Some(path);
        let [top, height] = self.outline_scroll;
        let y = row.unwrap_or(0) as f32 * sidebar::ROW;
        if y < top || y + sidebar::ROW > top + height {
            self.side_glide.stop();
            tx.scroll_to_instant(OUTLINE, 0.0, (y - height / 3.0).max(0.0));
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
            let text = |page: usize| {
                let page = open.pages.get(&page).filter(|p| !p.stale)?;
                Some(page.contents.text.text().to_owned())
            };
            open.copying = Some((0..open.doc.page_count()).map(text).collect());
        }
        self.request_work();
        // Every page may have been there already.
        if let Some(wake) = &self.waker {
            wake();
        }
    }

    fn finish_copy(&mut self, tx: &mut Tx) {
        let Some(open) = &mut self.doc else { return };
        let all = |texts: &mut Vec<Option<String>>| texts.iter().all(Option::is_some);
        if let Some(texts) = open.copying.take_if(all) {
            let texts: Vec<String> = texts.into_iter().flatten().collect();
            tx.copy(texts.join("\n"));
        }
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
        (self.find.open, self.find.active) = (true, true);
        let end = self.find.query.text.len();
        self.find.query.set_selection(0, end);
        tx.focus(FIND_INPUT, false);
        self.request_work();
    }

    pub fn close_find(&mut self, tx: &mut Tx) {
        (self.find.open, self.find.active) = (false, false);
        tx.blur();
        self.request_work();
    }

    pub fn query_changed(&mut self) {
        let page = self.current();
        self.find.active = true;
        self.find.restart(page);
        self.request_work();
    }

    pub fn find_next(&mut self, back: bool, tx: &mut Tx) {
        if self.find.query.text.is_empty() {
            return self.open_find(tx);
        }
        self.find.active = true;
        // From a match that has been scrolled away from, carry on from the page in view instead.
        if let (Some((page, _)), Some(open)) = (self.find.current_match(), &self.doc)
            && page != open.current
            && !(open.match_waits || self.find.is_arriving())
            && !open.layout.within(self.view_area()).contains(&page)
        {
            self.find.let_go();
        }
        self.find.step(back, self.current());
        self.request_work();
        tx.request_poll();
    }

    /// Does a little searching. `None` when there is nothing to do for now.
    fn advance_find(&mut self) -> Option<Found> {
        let open = self.doc.as_ref()?;
        self.find
            .advance(open.doc.page_count(), |page| open.words.get(&page))
    }

    fn show_match(&mut self, tx: &mut Tx) {
        let Some((page, range)) = self.find.current_match() else {
            return;
        };
        self.show_spread_of(page);
        let Some(open) = &mut self.doc else { return };
        // Where exactly it is shows once the whole page has been read.
        open.match_waits = open.pages.get(&page).is_none_or(|p| p.stale);
        if open.match_waits {
            let area = [
                self.offset[0],
                self.offset[1],
                self.viewport[0],
                self.viewport[1],
            ];
            // Go to the page meanwhile.
            if let Some(Some(rect)) = open.layout.pages.get(page).copied()
                && overlap(rect, area) <= 0.0
            {
                self.scroll_to([self.offset[0], rect[1] - crate::layout::GAP], tx);
            }
            return self.request_work();
        }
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

fn item_at<'a>(items: &'a [OutlineItem], path: &[usize]) -> Option<&'a OutlineItem> {
    let (last, above) = path.split_last()?;
    let items = above
        .iter()
        .try_fold(items, |items, i| Some(&items.get(*i)?.children[..]))?;
    items.get(*last)
}

/// Notes which items have to be flipped for an item and all under it to be expanded, or not.
fn expand(item: &OutlineItem, path: &mut Vec<usize>, to: bool, flips: &mut HashSet<Vec<usize>>) {
    if item.children.is_empty() {
        return;
    }
    if item.open != to {
        flips.insert(path.clone());
    }
    for (i, child) in item.children.iter().enumerate() {
        path.push(i);
        expand(child, path, to, flips);
        path.pop();
    }
}

/// Shows the system's own print dialog, so nothing is printed without the user agreeing to it.
fn print(file: Vec<u8>, name: String) -> Result<(), String> {
    let job = rune::print::PrintJob::pdf(file).job_name(name);
    job.print().map(|_| ()).map_err(|e| e.to_string())
}

fn save(tx: &mut Tx, name: String, bytes: Arc<Vec<u8>>) {
    let options = FileDialogOptions {
        file_name: Some(name),
        ..FileDialogOptions::new()
    };
    tx.save_file(options, move |s: &mut Viewer, chosen, _| match chosen {
        Ok(Some(path)) => {
            if let Err(e) = std::fs::write(&path, bytes.as_slice()) {
                s.notice = Some(format!("Can’t save {}: {e}", path.display()));
            }
        }
        Ok(None) => {}
        Err(e) => s.notice = Some(format!("Can’t show the file dialog: {e}")),
    });
}

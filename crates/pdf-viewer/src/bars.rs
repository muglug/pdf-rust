//! Scroll bars, made and moved as those of macOS 27 are.
//!
//! The sizes are those that AppKit's `NSScroller` gives, and the greys those it draws. Bars that
//! always show stand beside what they scroll. Others lie over it while it scrolls, thinner until
//! the pointer is on them.

use std::time::Duration;

use rune::{Color, Drag, El, Live, Phase, Spring, SystemContrast, WheelEvent, el};
use rune_kit::Kit;

use crate::app::Viewer;

/// The room that a bar takes, or lies in.
pub const ROOM: f32 = 17.0;
const WIDE: f32 = 11.0;
const THIN: f32 = 6.0;
/// The gap around a bar.
const EDGE: f32 = 3.0;
/// How much sooner a bar stops at a rounded corner of the window.
const CORNER: f32 = 7.5;
/// How long one that lies over the content stays after the last scroll, and then fades.
const HOLD: Duration = Duration::from_millis(750);
const FADE: f64 = 0.35;
const APPEAR: Spring = Spring::new(0.14, 0.0);
const VANISH: Spring = Spring::new(0.28, 0.0);
const WIDEN: Spring = Spring::new(0.12, 0.0);
/// How long a press beside the thumb waits before it moves on again, and then how often.
const REPEAT_AFTER: Duration = Duration::from_millis(300);
const REPEAT_EVERY: Duration = Duration::from_millis(60);

/// What a bar scrolls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Of {
    Pages,
    PagesAcross,
    Side,
}

impl Of {
    pub fn axis(self) -> usize {
        usize::from(self != Self::PagesAcross)
    }

    fn key(self) -> &'static str {
        if self == Self::PagesAcross {
            "scroll-bar-x"
        } else {
            "scroll-bar"
        }
    }
}

/// How bars look now.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    /// Whether they show only while scrolling, over the content.
    pub over: bool,
    /// Whether the window has rounded corners at the bottom.
    pub rounded: bool,
    pub contrast: Option<SystemContrast>,
}

/// Where a scrolled area is, along one axis.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub offset: f32,
    pub view: f32,
    pub content: f32,
    /// How far it's pulled past an end.
    pub past: f32,
}

impl Place {
    fn max(&self) -> f32 {
        (self.content - self.view).max(0.0)
    }

    fn overflows(&self) -> bool {
        self.max() > 0.5
    }

    /// The thumb's start and length in a track `run` long.
    fn thumb(&self, run: f32, least: f32) -> (f32, f32) {
        // Pulled past an end it's shorter, by as much less of the content as there is to see.
        let seen = (self.view - self.past.abs()).max(0.0);
        let long = (run * seen / self.content.max(1.0)).max(least).min(run);
        let at = (self.offset / self.max().max(1.0)).clamp(0.0, 1.0);
        ((run - long) * at, long)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Grip {
    /// On the thumb, this far from its start.
    Thumb(f32),
    /// Beside it, before or after.
    Beside(i32),
}

pub struct Bar {
    of: Of,
    /// Where the thumb runs in its strip, and the thumb across that.
    slot: Live<[f32; 4]>,
    thumb: Live<[f32; 4]>,
    fill: Live<Color>,
    groove: Live<f32>,
    shown: Live<f32>,
    place: Place,
    /// What is kept free at each end.
    ends: [f32; 2],
    look: Look,
    dark: bool,
    hovered: bool,
    grip: Option<Grip>,
    /// Whether the pointer was on it since it last appeared, if over the content.
    widened: bool,
    /// Until when it shows, if over the content.
    until: f64,
}

impl Bar {
    pub fn new(of: Of) -> Self {
        Self {
            of,
            slot: Live::new([0.0; 4]),
            thumb: Live::new([0.0; 4]),
            fill: Live::new(Color::TRANSPARENT),
            groove: Live::new(0.0),
            // As `Look::default` has it.
            shown: Live::new(1.0),
            place: Place::default(),
            ends: [EDGE; 2],
            look: Look::default(),
            dark: false,
            hovered: false,
            grip: None,
            widened: false,
            until: 0.0,
        }
    }

    pub fn overflows(&self) -> bool {
        self.place.overflows()
    }

    fn is_held(&self) -> bool {
        self.hovered || self.grip.is_some()
    }

    fn is_wide(&self) -> bool {
        !self.look.over || self.widened || self.is_held()
    }

    fn run(&self) -> f32 {
        (self.place.view - self.ends[0] - self.ends[1]).max(0.0)
    }

    fn at(&self) -> (f32, f32) {
        // AppKit's own.
        let least = if self.look.over { 26.0 } else { 20.0 };
        self.place.thumb(self.run(), least)
    }

    /// A rect from lengths along and across the bar.
    fn turned(&self, along: f32, across: f32, long: f32, wide: f32) -> [f32; 4] {
        if self.of.axis() == 1 {
            [across, along, wide, long]
        } else {
            [along, across, long, wide]
        }
    }

    /// Moves the thumb to where the content is.
    pub fn follow(&mut self, place: Place, now: Option<f64>) {
        let was = std::mem::replace(&mut self.place, place);
        self.draw(false);
        if let Some(now) = now
            && (was.offset, was.past) != (place.offset, place.past)
        {
            self.show(now);
        }
    }

    /// Takes on how bars look now, and the corners this one runs into.
    pub fn restyle(&mut self, look: Look, dark: bool, corners: [f32; 2]) {
        self.ends = corners.map(|c| EDGE + c);
        self.dark = dark;
        if look.over != self.look.over || !self.overflows() {
            (self.hovered, self.grip, self.widened) = (false, None, false);
            self.until = 0.0;
            self.shown.snap(if look.over { 0.0 } else { 1.0 });
        }
        self.look = look;
        self.draw(false);
    }

    fn draw(&self, eased: bool) {
        let (start, long) = self.at();
        self.slot
            .snap(self.turned(self.ends[0] + start, EDGE, long, WIDE));
        let wide = if self.is_wide() { WIDE } else { THIN };
        let to = self.turned(0.0, WIDE - wide, long, wide);
        let (fill, groove) = self.colors();
        self.fill.set(fill);
        self.groove.set(groove);
        if eased {
            self.thumb.set(to);
        } else if self.thumb.get() != to {
            self.thumb.snap(to);
        }
    }

    fn colors(&self) -> (Color, f32) {
        let groove = if self.is_wide() && self.look.contrast.is_none() {
            1.0
        } else {
            0.0
        };
        let fill = match (self.look.contrast, self.look.over) {
            (Some(c), _) if self.hovered || self.grip.is_some() => c.highlight,
            (Some(c), _) => c.button_text,
            (None, false) if self.dark => Color::srgb_u8(255, 255, 255).alpha(0.5),
            (None, false) => Color::srgb_u8(0, 0, 0).alpha(0.5),
            // These have to show on a white page and on dark surroundings alike.
            (None, true) if self.dark => Color::srgb_u8(143, 143, 143),
            (None, true) if self.is_wide() => Color::srgb_u8(119, 119, 119),
            (None, true) => Color::srgb_u8(126, 126, 126),
        };
        (fill, groove)
    }

    /// Shows a bar that lies over the content, for a while.
    pub fn show(&mut self, now: f64) {
        if !self.look.over || !self.place.overflows() {
            return;
        }
        if self.is_held() {
            self.widened = true;
            self.until = f64::INFINITY;
            self.shown.set(1.0);
        } else {
            if self.widened && now >= self.until {
                // It has faded since, and is thin again.
                self.widened = false;
                self.draw(false);
                let (fill, groove) = self.colors();
                self.fill.snap(fill);
                self.groove.snap(groove);
            }
            self.until = now + HOLD.as_secs_f64() + FADE;
            self.shown.pulse(1.0, 0.0, HOLD);
        }
    }

    fn hover(&mut self, on: bool, now: f64) {
        // One that has faded stays so.
        let on = on && (!self.look.over || now < self.until);
        if on == self.hovered {
            return;
        }
        self.hovered = on;
        self.show(now);
        self.draw(true);
    }

    /// Takes a press, a move or a release on the bar. Returns where to scroll to, or by how many
    /// screenfuls.
    fn drag(&mut self, d: &Drag, repeats: bool, jumps: bool, now: f64) -> Option<Go> {
        let pointer = if self.of.axis() == 1 { d.y } else { d.x } - self.ends[0];
        let (start, long) = self.at();
        let to = |grip: f32| {
            let spare = (self.run() - long).max(1.0);
            Go::To(((pointer - grip) / spare).clamp(0.0, 1.0) * self.place.max())
        };
        let go = match (d.phase, self.grip) {
            (Phase::Down, _) => {
                let (grip, go) = if (start..=start + long).contains(&pointer) {
                    (Grip::Thumb(pointer - start), None)
                } else if jumps {
                    (Grip::Thumb(long / 2.0), Some(to(long / 2.0)))
                } else {
                    let by = if pointer < start { -1 } else { 1 };
                    (Grip::Beside(by), Some(Go::Page(by)))
                };
                self.grip = Some(grip);
                go
            }
            (Phase::Move, Some(Grip::Thumb(grip))) => Some(to(grip)),
            // Until the thumb is under the pointer.
            (Phase::Move, Some(Grip::Beside(by))) if repeats => {
                let ahead = if by < 0 {
                    pointer < start
                } else {
                    pointer > start + long
                };
                ahead.then_some(Go::Page(by))
            }
            (Phase::Move, _) => return None,
            (Phase::Up, _) => {
                self.grip = None;
                None
            }
        };
        self.show(now);
        self.draw(true);
        go
    }

    /// The bar of the area `target`, which takes all of its length but the room of an `other` one.
    pub fn view(&self, target: &str, other: f32, k: &Kit) -> El {
        let of = self.of;
        let groove = if self.dark { k.c.white } else { k.c.black };
        let strong = match (self.dark, self.look.over) {
            (true, true) => 0.12,
            (true, false) => 0.06,
            (false, _) => 0.055,
        };
        let run = self.turned(self.ends[0], EDGE, self.run(), WIDE);
        let strip = if of.axis() == 1 {
            el().w(ROOM).pin(None, Some(0.0), Some(0.0), Some(other))
        } else {
            el().h(ROOM).pin(Some(0.0), None, Some(other), Some(0.0))
        };
        strip
            .key(of.key())
            .a11y_hidden()
            .live_opacity(self.shown.smooth(APPEAR).rest(VANISH))
            .on_wheel(move |s: &mut Viewer, e: WheelEvent, tx| s.wheel_over_bar(of, &e, tx))
            .wheel_scrolls(target)
            .on_hover_change(move |s: &mut Viewer, on, tx| {
                let now = tx.clock();
                s.bar(of).hover(on, now);
                tx.live_only();
            })
            .on_drag(move |s: &mut Viewer, d, tx| {
                let jumps = rune::system_scroller_jumps() != d.press_mods().alt;
                let go = s.bar(of).drag(d, tx.drag_repeat(), jumps, tx.clock());
                if s.bar(of).pages() {
                    let first = d.phase == Phase::Down;
                    if first || tx.drag_repeat() {
                        tx.drag_repeat_after(if first { REPEAT_AFTER } else { REPEAT_EVERY });
                    }
                }
                match go {
                    Some(go) => s.scroll_by_bar(of, go, tx),
                    None => tx.live_only(),
                }
            })
            .child(
                el().key("groove")
                    .absolute(run[0], run[1])
                    .size(run[2], run[3])
                    .radius(WIDE / 2.0)
                    .fill(groove.alpha(strong))
                    .live_opacity(self.groove.smooth(WIDEN)),
            )
            .child(
                el().key("slot")
                    .absolute(0.0, 0.0)
                    .live_rect(&self.slot)
                    .child(
                        el().key("thumb")
                            .absolute(0.0, 0.0)
                            .live_rect(self.thumb.smooth(WIDEN))
                            .radius(WIDE / 2.0)
                            .live_fill(self.fill.smooth(WIDEN)),
                    ),
            )
    }

    fn pages(&self) -> bool {
        matches!(self.grip, Some(Grip::Beside(_)))
    }
}

/// Where a bar asks to go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Go {
    To(f32),
    Page(i32),
}

/// What a bar keeps free at an end that is in a corner of the window.
pub fn corner(look: Look) -> f32 {
    if look.rounded { CORNER } else { 0.0 }
}

/// The room to leave at the right and below for bars that always show, given the room `now` left,
/// the area `view` that this leaves, and the size of the pages in it. The pages `grow` with it if
/// that sets the zoom, by the gap around them that doesn't.
pub fn rooms(now: [f32; 2], view: [f32; 2], pages: [f32; 2], grow: Option<[f32; 2]>) -> [f32; 2] {
    let full = [view[0] + now[0], view[1] + now[1]];
    // How much larger the pages could get without the bars. Bars that would come right back stay.
    let more = grow.map_or(1.0, |gap| {
        let by = |i: usize| (full[i] - gap[i]).max(1.0) / (view[i] - gap[i]).max(1.0);
        by(0).max(by(1))
    });
    let most = pages.map(|size| size * more);
    if most[0] <= full[0] + 0.5 && most[1] <= full[1] + 0.5 {
        return [0.0; 2];
    }
    // The bar for one axis takes from the other.
    let needs = |i: usize| {
        let size = if now[1 - i] > 0.0 { most[i] } else { pages[i] };
        size > full[i] - now[i] + 0.5
    };
    [1, 0].map(|i| if needs(i) { ROOM } else { 0.0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Place = Place {
        offset: 0.0,
        view: 1000.0,
        content: 20_000.0,
        past: 0.0,
    };

    #[test]
    fn a_thumb_shrinks_when_pulled_past_an_end() {
        let (_, long) = LONG.thumb(990.0, 20.0);
        assert!((long - 49.5).abs() < 0.01);
        // As in Preview: a tenth of the window further shortens it by a tenth.
        let pulled = Place {
            offset: 19_000.0,
            past: 100.0,
            ..LONG
        };
        let (start, long) = pulled.thumb(990.0, 20.0);
        assert!((long - 44.55).abs() < 0.01);
        assert!((start + long - 990.0).abs() < 0.01);
        assert_eq!(LONG.thumb(200.0, 20.0).1, 20.0);
    }

    #[test]
    fn bars_take_room_only_where_pages_overflow() {
        let v = [1000.0, 800.0];
        assert_eq!(rooms([0.0; 2], v, [900.0, 700.0], None), [0.0; 2]);
        assert_eq!(rooms([0.0; 2], v, [900.0, 9000.0], None), [ROOM, 0.0]);
        assert_eq!(rooms([0.0; 2], v, [1200.0, 700.0], None), [0.0, ROOM]);
        // The one needs the other, once it's there.
        let v = [1000.0 - ROOM, 800.0];
        assert_eq!(rooms([ROOM, 0.0], v, [990.0, 9000.0], None), [ROOM; 2]);
        // Neither would, without the other.
        let v = [1000.0 - ROOM, 800.0 - ROOM];
        assert_eq!(rooms([ROOM; 2], v, [990.0, 790.0], None), [0.0; 2]);
    }

    #[test]
    fn bars_settle_whatever_the_window() {
        // Pages as wide as the window, less 40, and so taller the wider it is.
        for h in 300..900 {
            let full = [700.0, h as f32];
            let (mut now, mut changes) = ([ROOM, 0.0], 0);
            for _ in 0..10 {
                let view = [full[0] - now[0], full[1] - now[1]];
                let scale = (view[0] - 40.0) / 612.0;
                let pages = [612.0 * scale + 20.0, 792.0 * scale + 20.0];
                let next = rooms(now, view, pages, Some([40.0, 20.0]));
                changes += usize::from(next != now);
                now = next;
            }
            assert!(changes <= 2, "{h}: {changes}");
        }
    }
}

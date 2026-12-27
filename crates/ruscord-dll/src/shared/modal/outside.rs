//! `Draw` for what does not stand in a window: the caller says where the
//! colours are, and hosts what it drew in a tree of its own (see `tree`). What
//! is clicked there comes to that tree's listener; `heard` makes our data of it
//! again.
//!
//! Such a part can also ask to be told about the pointer: `Draw::watched`.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use super::{bytes, click_with, data_of, key_of, safely, same_type, vtable, Act, Color, Discord, Draw, El, Shared, Slid, Vtable};
use super::{BUTTON, DISCORD, DOWN, DRAGGED, MOVED, NOTHING, ONES, PLACED};
use crate::shared::icon::Icon;

/// What `f` draws, or `None` before `init`.
///
/// # Safety
///
/// Only while Discord draws, on its UI thread. `theme` must be where the
/// colours of its theme start.
pub unsafe fn draw(theme: *const u8, f: impl FnOnce(&Draw) -> El) -> Option<El> {
    Some(f(&Draw { discord: DISCORD.get()?, theme, raw: false, scrolled: None }))
}

/// The data of `Draw::press`, or `[name, word]` of `Draw::watched`.
///
/// # Safety
///
/// It must be a message that Discord gives a listener.
pub unsafe fn heard((message, table): (*const c_void, *const c_void)) -> Option<[u64; 2]> {
    if !same_type(table, DISCORD.get()?.act as *const c_void) {
        return None;
    }
    let said = &raw const (*(message as *const Act)).said;
    let id = ((*said)[0] == BUTTON).then(|| bytes(said.cast::<u8>().add(8))).flatten()?;
    if id == NOTHING.as_bytes() { None } else { data_of(id) }
}

/// What a watched element has to tell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seen {
    /// The pointer is on it, or no longer.
    Over(bool),
    /// It has another place or width than before.
    Placed,
    /// The pointer drags it, so far from its left to its right: 0 to 1.
    Dragged(f32),
}

const LEFT: u64 = 0;
const CAME: u64 = 1;
const PLACE: u64 = 2;
/// From here on, how far it is dragged.
const DRAG: u64 = 0x1_0000;
/// In so many steps, as each message is kept forever.
const STEPS: u64 = 1000;

impl Seen {
    fn word(self) -> u64 {
        match self {
            Seen::Over(over) => if over { CAME } else { LEFT },
            Seen::Placed => PLACE,
            Seen::Dragged(to) => DRAG + (to.clamp(0.0, 1.0) * STEPS as f32).round() as u64,
        }
    }

    /// Of the second word that `heard` gives.
    pub fn of(word: u64) -> Option<Seen> {
        match word {
            LEFT | CAME => Some(Seen::Over(word == CAME)),
            PLACE => Some(Seen::Placed),
            _ => word.checked_sub(DRAG).filter(|&n| n <= STEPS).map(|n| Seen::Dragged(n as f32 / STEPS as f32)),
        }
    }
}

/// In a message, that the pointer came or went. The next byte says which.
const HOVERED: u8 = 3;

/// One watched element, as an `RcBox`. Never freed: Discord counts from the one
/// that is ours.
#[repr(C)]
struct Watch {
    strong: Cell<usize>,
    weak: Cell<usize>,
    inner: Watching,
}

struct Watching {
    name: u64,
    /// Left and width, as Discord tells only when they change.
    across: Cell<Option<(f32, f32)>>,
}

impl Watch {
    fn named(name: u64) -> &'static Watch {
        thread_local!(static ALL: RefCell<Vec<&'static Watch>> = const { RefCell::new(Vec::new()) });
        ALL.with_borrow_mut(|all| {
            if let Some(known) = all.iter().find(|w| w.inner.name == name) {
                return *known;
            }
            let inner = Watching { name, across: Cell::new(None) };
            let new: &'static Watch = Box::leak(Box::new(Watch { strong: Cell::new(1), weak: Cell::new(1), inner }));
            all.push(new);
            new
        })
    }
}

impl Watching {
    unsafe fn sees(&self, event: *const Slid) -> Option<Seen> {
        let what = &raw const (*event).what;
        if what.read() == HOVERED {
            return Some(Seen::Over(what.add(1).read() == 1));
        }
        let [first, x, width, _] = (*event).place.map(f32::from_bits);
        match (what.read(), (*event).place[0]) {
            (PLACED, _) => {
                let now = (first.is_finite() && width.is_finite() && width > 0.0).then_some((first, width));
                (self.across.replace(now) != now).then_some(Seen::Placed)
            }
            (DRAGGED, DOWN | MOVED) if x.is_finite() => self.across.get().map(|(left, width)| Seen::Dragged((x - left) / width)),
            _ => None,
        }
    }
}

static WATCHES: Vtable = vtable(watched as *const ());

/// The name of the watched element that this is for, if it is for one.
#[cfg(test)]
pub(super) unsafe fn name_of(map: *const Shared) -> Option<u64> {
    ((*map).1 == (&raw const WATCHES).cast()).then(|| (*((*map).0 as *const Watch)).inner.name)
}

/// Makes a click of what an element tells, as `slid` does for sliders.
unsafe fn watched(inner: *const Watching, message: *const Shared) -> Shared {
    let (said, table) = *message;
    let d = DISCORD.get();
    let event = d.and_then(|d| d.slides.as_ref()).map_or(0, |s| s.event) as *const c_void;
    if event.is_null() || !same_type(table, event) {
        // From something inside of it: it goes on as it is.
        let strong = said as *mut usize;
        strong.write(strong.read() + 1);
        return (said, table);
    }
    let click = safely("a watched part", || {
        let seen = (*inner).sees(said as *const Slid)?;
        Some(click_with([(*inner).name, seen.word()]).act)
    });
    let act = click.unwrap_or_else(|| ONES.with(|ones| ones[0]));
    (act.hand_over().cast(), d.map_or(0, |d| d.act) as *const c_void)
}

/// How a button with only an icon looks. Colours are `0xRRGGBBAA`.
pub struct IconButton {
    pub file: &'static str,
    /// The sides of the icon and of the button around it.
    pub icon: f32,
    pub side: f32,
    pub color: u32,
    pub background: Option<u32>,
    pub corners: f32,
}

// SAFETY, for all below: as for the rest of `Draw`.
impl Draw<'_> {
    /// `inside`, across the whole width, telling what the pointer does there.
    /// Only one element at a time has this `name`. Without what Discord's
    /// sliders use, nothing is told.
    pub fn watched(&self, inside: El, name: u64, drags: bool) -> El {
        let d = self.discord;
        let id = key_of(&format!("watched-{name}"));
        unsafe {
            let el = (d.min_w_0)((d.full_width)((d.id)(self.stack(), id.as_ptr(), id.len())));
            self.watch((d.child)(el, inside), name, drags)
        }
    }

    unsafe fn watch(&self, el: El, name: u64, drags: bool) -> El {
        let d = self.discord;
        let Some(slides) = &d.slides else { return el };
        let el = (slides.on_bounds)(el);
        let el = slides.on_hover.map_or(el, |on_hover| on_hover(el));
        let el = if drags { (slides.on_drag)((d.cursor_pointer)(el)) } else { el };
        let watch: *const Watch = Watch::named(name);
        (d.map_clicks)(&(watch.cast(), (&raw const WATCHES).cast()), el)
    }

    /// How wide the watched element was when it was last drawn, in the window's
    /// own pixels.
    pub fn width_of(&self, name: u64) -> Option<f32> {
        Watch::named(name).inner.across.get().map(|(_, width)| width)
    }

    /// Discord's pixels before its zoom, for a length in the window's.
    pub fn unzoomed(&self, length: f32) -> f32 {
        length / self.px(1.0)
    }

    /// `left` with the rest of the width, and `right` as wide as it is.
    pub fn apart(&self, left: El, right: El) -> El {
        let d = self.discord;
        unsafe { self.holding((d.full_width)((d.flex)((d.el)())), vec![self.filling(left), (d.flex_none)(right)]) }
    }

    /// Exactly so high: `left` as it is, and `right` with the rest of the
    /// width, both in the middle of the height.
    pub fn strip(&self, height: f32, gap: f32, left: Option<El>, right: El) -> El {
        let d = self.discord;
        unsafe {
            let row = (d.flex_none)((d.height)((d.items_center)((d.full_width)((d.flex)((d.el)()))), self.px(height)));
            let inside = left.map(|left| (d.flex_none)(left)).into_iter().chain([self.filling(right)]).collect();
            self.holding((d.gap)(row, self.px(gap)), inside)
        }
    }

    /// A track of which the first `part`, 0 to 1, is filled, in a `room` that is
    /// as high as the knob. `width` is that of all of it, in the window's pixels.
    pub fn track(&self, height: f32, room: f32, width: f32, part: f32, colors: [Color; 2], knob: bool) -> El {
        let d = self.discord;
        let size = self.px(room);
        let part = if part.is_finite() { part.clamp(0.0, 1.0) } else { 0.0 };
        let bar = |el, color| unsafe { (d.background)((d.rounded)((d.height)(el, self.px(height)), self.px(height / 2.0)), self.color(color)) };
        unsafe {
            let filled = if knob { (width * part - size / 2.0).clamp(0.0, (width - size).max(0.0)) } else { (width * part).max(0.0) };
            let mut inside = vec![bar((d.flex_none)((d.width)((d.el)(), filled)), colors[0])];
            if knob {
                inside.push(self.tile(colors[0], room, room, room / 2.0, None));
            }
            inside.push(bar((d.min_w_0)((d.full_width)((d.el)())), colors[1]));
            let row = (d.height)((d.items_center)((d.full_width)((d.flex)((d.el)()))), size);
            self.holding(row, inside)
        }
    }

    /// A button with only an icon, which tells as `watched` whether the pointer
    /// is on it. `None` if Discord's way to draw icons is not known.
    pub fn icon_button(&self, look: &IconButton, name: u64, data: [u64; 2]) -> Option<El> {
        let d: &Discord = self.discord;
        let put = d.icon?;
        let click = click_with(data);
        unsafe {
            let el = (d.justify_center)((d.items_center)((d.flex)((d.flex_none)((d.id)((d.el)(), click.id.as_ptr(), click.id.len())))));
            let el = (d.height)((d.width)((d.cursor_pointer)(el), self.px(look.side)), self.px(look.side));
            let el = (d.rounded)(el, self.px(look.corners));
            let el = look.background.map_or(el, |color| (d.background)(el, color));
            let icon = put((d.flex_none)((d.el)()), &mut Icon::new(look.file, look.color, self.px(look.icon)));
            let el = (d.on_click)((d.child)(el, icon), click.act.hand_over(), d.act as *const c_void);
            Some(self.watch(el, name, false))
        }
    }

    /// A picture that is not from Discord's server, but our own bytes in the
    /// address itself. Discord's previews of streams come to it like that, too.
    pub fn own_picture(&self, address: &str, width: f32, height: f32, corners: f32) -> Option<El> {
        address.starts_with("data:image/").then(|| self.any_picture(address, width, height, corners))
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use crate::shared::modal::tests::{message, message_table};

    /// What the listener hears when this happens to a watched element.
    pub fn tell(name: u64, what: u8, flag: u8, place: [u32; 4]) -> Option<[u64; 2]> {
        let event = message(what, flag, place);
        let watch: *const Watching = &Watch::named(name).inner;
        unsafe { heard(watched(watch, &((&raw const event).cast(), message_table()))) }
    }

    /// As if it was drawn there.
    pub fn place(name: u64, left: f32, width: f32) -> Option<[u64; 2]> {
        tell(name, PLACED, 0, [left, 0.0, width, 9.0].map(f32::to_bits))
    }

    pub fn hover(name: u64, over: bool) -> Option<[u64; 2]> {
        tell(name, HOVERED, over as u8, [0; 4])
    }

    /// `how` is 0 for the start and 1 for each step.
    pub fn drag(name: u64, how: u32, x: f32) -> Option<[u64; 2]> {
        tell(name, DRAGGED, 0, [how, x.to_bits(), 0, 0])
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{drag, hover, place};
    use super::*;
    use crate::shared::modal::tests::shown;
    use crate::shared::modal::Style;

    #[test]
    fn a_watched_part_tells_where_the_pointer_is() {
        shown(|d| d.space(1.0));
        let seen = |heard: Option<[u64; 2]>| heard.map(|[name, word]| (name, Seen::of(word).unwrap()));
        assert_eq!(seen(hover(70, true)), Some((70, Seen::Over(true))));
        assert_eq!(seen(hover(70, false)), Some((70, Seen::Over(false))));
        assert_eq!(seen(drag(70, 1, 5.0)), None, "nobody knows yet where it is");
        assert_eq!(seen(place(70, 100.0, 200.0)), Some((70, Seen::Placed)));
        assert_eq!(seen(place(70, 100.0, 200.0)), None, "as before");
        for (x, to) in [(100.0, 0.0), (150.0, 0.25), (299.0, 0.995), (90.0, 0.0), (900.0, 1.0)] {
            assert_eq!(seen(drag(70, 0, x)), Some((70, Seen::Dragged(to))), "{x}");
        }
        assert_eq!(seen(drag(70, 2, 150.0)), None, "let go");
        assert_eq!(seen(drag(70, 1, f32::NAN)), None);
        assert_eq!([3, DRAG - 1, DRAG + STEPS + 1].map(Seen::of), [None; 3]);
        shown(|d| {
            assert_eq!((d.width_of(70), d.width_of(71)), (Some(200.0), None));
            assert_eq!(d.unzoomed(200.0), 100.0);
            d.space(1.0)
        });
    }

    #[test]
    fn it_is_drawn_with_all_that_it_needs() {
        let el = shown(|d| d.watched(d.text(Style::Tiny, Color::Default, "Hi"), 72, true));
        assert!(el.starts_with("el flex col #ruscord-watched-72 full min0 ["), "{el}");
        assert!(el.ends_with("] bounds hover pointer drag watch:72"), "{el}");
        let el = shown(|d| d.watched(d.space(1.0), 72, false));
        assert!(el.ends_with("] bounds hover watch:72"), "{el}");
    }

    #[test]
    fn a_track_is_filled_as_far_as_it_should_be() {
        let track = |part, knob| shown(|d| d.track(3.0, 16.0, 200.0, part, [Color::Strong, Color::Line], knob));
        // The zoom is 2, so the knob is 32 wide.
        for (part, knob, filled) in [(0.25, false, "50"), (0.25, true, "34"), (0.0, true, "0"), (1.0, true, "168"), (7.0, false, "200"), (f32::NAN, false, "0")] {
            let el = track(part, knob);
            assert!(el.contains(&format!("[el w={filled} fixed h=6")), "{part}: {el}");
            assert_eq!(el.contains("round=16"), knob, "{el}");
        }
    }

    #[test]
    fn only_our_own_bytes_are_an_own_picture() {
        let el = shown(|d| d.own_picture("data:image/jpeg;base64,AA", 10.0, 20.0, 3.0).unwrap());
        assert!(el.contains("<data:image/jpeg;base64,AA 20x40 r6>"), "{el}");
        for other in ["https://cdn.discordapp.com/a.png", "https://x/a.png", "file:///a.png", "data:text/html,a", ""] {
            shown(|d| {
                assert!(d.own_picture(other, 1.0, 1.0, 0.0).is_none(), "{other}");
                d.space(1.0)
            });
        }
    }
}

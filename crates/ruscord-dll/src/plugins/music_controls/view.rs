//! The look of the player and what its parts do, as Vencord has them. Lengths
//! are its CSS pixels.

use std::time::{Duration, Instant};

use super::players::{Clock, Command, Key, Repeat, Shown};
use crate::shared::modal::outside::{IconButton, Seen};
use crate::shared::modal::{Color, Draw, El, Style};
use crate::shared::own_icons;

/// Spotify's green, and the same with a tenth and a fifth of its strength.
const GREEN: Color = Color::Own(0x1DB954);
const GREEN_10: u32 = 0x1DB9_541A;
const GREEN_20: u32 = 0x1DB9_5433;

const PADDING: f32 = 12.0;
const INFO: f32 = 48.0;
/// 90 % of that.
const COVER: f32 = 43.0;
const CORNERS: f32 = 3.0;
const BAR: f32 = 3.0;
const KNOB: f32 = 16.0;
const BUTTON: f32 = 32.0;

/// First words of a message. The parts that are watched and those that are
/// clicked have different ones.
const PLAYER: u64 = 0x4D55_5349_4300;
const SEEK: u64 = PLAYER + 1;
const CLICK: u64 = PLAYER + 2;
const POINTED: u64 = PLAYER + 0x10;

/// Second words of a click.
const EXPAND: u64 = 0;
const SHUFFLE: u64 = 1;
const PREVIOUS: u64 = 2;
const PLAY: u64 = 3;
const NEXT: u64 = 4;
const REPEAT: u64 = 5;

/// So long after the last movement the player is told, as in the original.
const REST: Duration = Duration::from_millis(300);
/// So long the bar stays where it was dragged to, if the player says nothing.
const ANSWER: Duration = Duration::from_secs(2);
/// The previous button starts the song again after this, in milliseconds.
const AGAIN: u64 = 3000;

#[derive(Clone, Copy)]
pub struct Wants {
    pub hover_controls: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Done {
    pub redraw: bool,
    pub send: Option<Command>,
}

/// Where the person has put the bar.
struct Put {
    song: (Key, String),
    clock: Clock,
    when: Instant,
    /// Whether the player knows.
    sent: bool,
    /// What it said before that.
    before: Clock,
}

#[derive(Default)]
pub struct View {
    expanded: bool,
    /// The pointer is on the player, on the bar, on one of the buttons.
    on_player: bool,
    on_bar: bool,
    on_button: Option<u64>,
    put: Option<Put>,
    /// What was drawn last: the count of changes and the second.
    drawn: Option<(u64, Option<u64>)>,
}

impl View {
    /// Where the song is, for the eye.
    fn clock(&self, shown: &Shown) -> Option<Clock> {
        let own = self.put.as_ref().filter(|put| is(&put.song, shown)).map(|put| put.clock);
        own.or(shown.clock)
    }

    /// Whether anything is new since the last time.
    pub fn look(&mut self, shown: Option<&Shown>, changes: u64, now: Instant) -> Done {
        let mut send = None;
        let (clock, there) = (shown.and_then(|s| s.clock), shown);
        self.put = self.put.take().and_then(|mut put| {
            let shown = there.filter(|shown| is(&put.song, shown))?;
            if !put.sent && now.saturating_duration_since(put.when) >= REST {
                put.sent = true;
                put.when = now;
                send = shown.may.seek.then(|| Command::Seek(put.clock.position(now)));
            }
            let answered = put.sent && (clock != Some(put.before) || now.saturating_duration_since(put.when) >= ANSWER);
            (!answered).then_some(put)
        });
        if shown.is_none() {
            (self.on_player, self.on_bar, self.on_button) = (false, false, None);
        }
        let second = shown.and_then(|shown| self.clock(shown)).map(|clock| clock.position(now) / 1000);
        let new = (changes, second);
        Done { redraw: self.drawn.replace(new) != Some(new), send }
    }

    pub fn on(&mut self, [part, word]: [u64; 2], shown: &Shown, restarts: bool, now: Instant) -> Done {
        let redraw = Done { redraw: true, send: None };
        if part == CLICK {
            return self.click(word, shown, restarts, now);
        }
        match (part, Seen::of(word)) {
            (PLAYER, Some(Seen::Over(on))) => self.on_player = on,
            (SEEK, Some(Seen::Over(on))) => self.on_bar = on,
            (SEEK, Some(Seen::Dragged(to))) => {
                let Some(before) = shown.clock.filter(|_| shown.may.seek) else { return Done::default() };
                let to = (f64::from(to) * before.length as f64) as u64;
                // Another movement before the player has answered.
                let before = self.put.take().filter(|put| put.sent && is(&put.song, shown)).map_or(before, |put| put.before);
                self.put = Some(Put { song: (shown.key.clone(), shown.title.clone()), clock: before.moved(to, now), when: now, sent: false, before });
            }
            (PLAYER | SEEK, Some(Seen::Placed)) => {
                // Discord says this while it draws, and would not draw again now.
                self.drawn = None;
                return Done::default();
            }
            (_, Some(Seen::Over(on))) => match part.checked_sub(POINTED) {
                Some(button) if on => self.on_button = Some(button),
                // The next one may have said so before.
                Some(button) if self.on_button == Some(button) => self.on_button = None,
                _ => return Done::default(),
            },
            _ => return Done::default(),
        }
        redraw
    }

    fn click(&mut self, what: u64, shown: &Shown, restarts: bool, now: Instant) -> Done {
        let may = shown.may;
        let command = match what {
            EXPAND => {
                self.expanded = !self.expanded;
                return Done { redraw: true, send: None };
            }
            SHUFFLE => Command::Shuffle(!shown.shuffle),
            PREVIOUS if restarts && may.seek && self.clock(shown).is_some_and(|clock| clock.position(now) > AGAIN) => Command::Seek(0),
            PREVIOUS if may.previous => Command::Previous,
            PLAY => Command::PlayPause,
            NEXT => Command::Next,
            REPEAT => Command::Repeat(match shown.repeat {
                Repeat::Off => Repeat::All,
                Repeat::All => Repeat::One,
                Repeat::One => Repeat::Off,
            }),
            _ => return Done::default(),
        };
        self.put = None;
        Done { redraw: false, send: Some(command) }
    }

    /// `pointed` is the colour of an icon with the pointer on it.
    pub fn draw(&mut self, d: &Draw, shown: &Shown, pointed: u32, wants: Wants, now: Instant) -> El {
        let mut parts = vec![self.info(d, shown)];
        if let Some(clock) = self.clock(shown) {
            parts.push(self.bar(d, shown, &clock, now));
        }
        if !wants.hover_controls || self.on_player {
            // Without the times above, they keep the original's distance.
            parts.extend(shown.clock.is_none().then(|| d.space(14.0)));
            parts.push(self.buttons(d, shown, pointed));
        }
        let player = d.card(None, PADDING, 0.0, d.column(0.0, parts));
        d.watched(d.column(0.0, vec![player, d.line(1.0, Color::Line)]), PLAYER, false)
    }

    fn info(&self, d: &Draw, shown: &Shown) -> El {
        let cover = |width: f32| {
            let picture = d.own_picture(shown.cover.as_deref()?, width, width, CORNERS)?;
            Some(d.press(picture, [CLICK, EXPAND]))
        };
        let inside = d.width_of(PLAYER).map(|width| d.unzoomed(width) - 2.0 * PADDING).filter(|width| *width > COVER);
        if let Some(large) = inside.filter(|_| self.expanded).and_then(cover) {
            return large;
        }
        let mut names = vec![d.one_line(Style::SmallBold, Color::Strong, &shown.title)];
        for (before, name) in [("by", &shown.artist), ("on", &shown.album)] {
            names.extend((!name.is_empty()).then(|| d.one_line(Style::Tiny, Color::Strong, &format!("{before} {name}"))));
        }
        d.strip(INFO, 8.0, cover(COVER), d.column(0.0, names))
    }

    fn bar(&self, d: &Draw, shown: &Shown, clock: &Clock, now: Instant) -> El {
        let position = clock.position(now);
        let moves = shown.may.seek;
        let on = self.on_bar && moves;
        let fill = if on { GREEN } else { Color::OpenTab };
        let part = position as f32 / clock.length as f32;
        let track = d.track(BAR, KNOB, d.width_of(SEEK).unwrap_or(0.0), part, [fill, Color::ThickLine], on);
        let time = |ms| d.text(Style::TinyMedium, Color::Default, &length(ms));
        d.column(0.0, vec![d.space(2.0), d.watched(track, SEEK, moves), d.apart(time(position), time(clock.length))])
    }

    fn buttons(&self, d: &Draw, shown: &Shown, pointed: u32) -> El {
        let may = shown.may;
        let play = if shown.playing { own_icons::PAUSE } else { own_icons::PLAY };
        let repeat = if shown.repeat == Repeat::One { own_icons::REPEAT_ONE } else { own_icons::REPEAT };
        let all = [
            (may.shuffle, SHUFFLE, own_icons::SHUFFLE, 22.0, shown.shuffle),
            (may.previous, PREVIOUS, own_icons::PREVIOUS, 24.0, false),
            (may.toggle || may.play || may.pause, PLAY, play, 24.0, false),
            (may.next, NEXT, own_icons::NEXT, 24.0, false),
            (may.repeat, REPEAT, repeat, 22.0, shown.repeat != Repeat::Off),
        ];
        let button = |(_, data, file, icon, lit): (bool, u64, own_icons::File, f32, bool)| {
            let on = self.on_button == Some(data);
            let background = match (lit, on) {
                (true, true) => Some(GREEN_20),
                (true, false) => Some(GREEN_10),
                (false, true) => Some(d.color(Color::Chosen)),
                (false, false) => None,
            };
            let color = if on { pointed } else { d.color(Color::Tab) };
            let look = IconButton { file: file.0, icon, side: BUTTON, color, background, corners: 8.0 };
            d.icon_button(&look, POINTED + data, [CLICK, data])
        };
        d.centred(d.row(4.0, all.into_iter().filter(|b| b.0).filter_map(button).collect()))
    }
}

fn is(song: &(Key, String), shown: &Shown) -> bool {
    song.0 == shown.key && song.1 == shown.title
}

/// As in the original: minutes and seconds, and hours if there are any.
fn length(ms: u64) -> String {
    let all = ms / 1000;
    let (hours, minutes, seconds) = (all / 3600, all / 60 % 60, all % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

#[cfg(test)]
mod tests;

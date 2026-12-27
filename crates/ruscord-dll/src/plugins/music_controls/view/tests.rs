use super::*;
use crate::plugins::music_controls::players::May;
use crate::shared::modal::outside::testing::{drag, hover, place};
use crate::shared::modal::testing::{drawing, shown as drawn};

const POINTER: u32 = 0xABCD_EF01;
const YOUTUBE: May = May { toggle: true, play: false, pause: true, next: true, previous: true, seek: true, shuffle: false, repeat: false };

fn song(now: Instant) -> Shown {
    Shown {
        key: ("player".into(), 0),
        playing: true,
        title: "Title".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        cover: Some("data:image/jpeg;base64,AA".into()),
        may: YOUTUBE,
        shuffle: false,
        repeat: Repeat::Off,
        clock: Some(Clock::new(12_000, 1.0, 272_000, now)),
    }
}

fn see(view: &mut View, shown: &Shown, now: Instant) -> String {
    drawn(|d| view.draw(d, shown, POINTER, Wants { hover_controls: false }, now))
}
fn texts(shown: &Shown, now: Instant) -> Vec<String> {
    drawing(|d| View::default().draw(d, shown, POINTER, Wants { hover_controls: false }, now)).texts
}
fn icons(all: &str) -> Vec<&str> {
    all.split("icon:icons/ruscord-").skip(1).map(|i| i.split('.').next().unwrap()).collect()
}
fn after(now: Instant, ms: u64) -> Instant {
    now + Duration::from_millis(ms)
}
fn tell(view: &mut View, data: Option<[u64; 2]>, shown: &Shown, now: Instant) -> Done {
    view.on(data.unwrap(), shown, true, now)
}
/// The first time for the bar, as on this thread nobody has told its place.
fn at_home(view: &mut View, shown: &Shown, now: Instant) {
    for name in [PLAYER, SEEK] {
        assert_eq!(tell(view, place(name, 0.0, if name == PLAYER { 600.0 } else { 552.0 }), shown, now), Done::default(), "not while it is drawn");
    }
}

#[test]
fn the_bar_is_filled_as_soon_as_its_place_is_known() {
    let (now, mut view) = (Instant::now(), View::default());
    let one = Shown { playing: false, clock: Some(Clock::new(68_000, 0.0, 272_000, now)), ..song(now) };
    assert!(view.look(Some(&one), 1, now).redraw && !view.look(Some(&one), 1, now).redraw);
    assert!(see(&mut view, &one, now).contains("w=0 fixed h=6"));
    at_home(&mut view, &one, now);
    assert!(view.look(Some(&one), 1, now).redraw && !view.look(Some(&one), 1, now).redraw, "once more, though it is paused");
    assert!(see(&mut view, &one, now).contains("w=138 fixed h=6"));
}

#[test]
fn it_shows_what_the_original_shows() {
    let now = Instant::now();
    let mut one = song(now);
    assert_eq!(texts(&one, now), ["Title", "by Artist", "on Album", "0:12", "4:32"]);
    let all = see(&mut View::default(), &one, now);
    assert!(all.contains("<data:image/jpeg;base64,AA 86x86 r6>"), "{all}");
    assert_eq!(icons(&all), ["previous", "pause", "next"], "only what the player allows");
    one.album.clear();
    one.playing = false;
    one.may = May { shuffle: true, repeat: true, ..YOUTUBE };
    one.cover = None;
    assert_eq!(texts(&one, now), ["Title", "by Artist", "0:12", "4:32"]);
    let all = see(&mut View::default(), &one, now);
    assert!(!all.contains('<'));
    assert_eq!(icons(&all), ["shuffle", "previous", "play", "next", "repeat"]);
    assert!(!all.contains("bg=1db954"));
    (one.shuffle, one.repeat) = (true, Repeat::One);
    let all = see(&mut View::default(), &one, now);
    assert_eq!(icons(&all)[4], "repeat-one");
    assert_eq!(all.matches("bg=1db9541a").count(), 2);
    one.artist.clear();
    one.clock = None;
    assert_eq!(texts(&one, now), ["Title"], "a live stream has no bar");
}

#[test]
fn a_long_title_stays_on_one_line_and_is_not_changed() {
    let now = Instant::now();
    let title = "\u{5E9}\u{5DC}\u{5D5}\u{5DD} ".repeat(40);
    let one = Shown { title: title.clone(), ..song(now) };
    assert_eq!(texts(&one, now)[0], title);
    let all = see(&mut View::default(), &one, now);
    assert_eq!(all.matches(" dots").count(), 3, "title, artist and album");
}

#[test]
fn times_are_written_as_in_the_original() {
    assert_eq!([0, 999, 12_000, 272_000, 3_600_000, 36_061_000].map(length), ["0:00", "0:00", "0:12", "4:32", "1:00:00", "10:01:01"]);
}

#[test]
fn the_cover_gets_large_and_small_again() {
    let (now, mut view) = (Instant::now(), View::default());
    let one = song(now);
    at_home(&mut view, &one, now);
    assert_eq!(view.on([CLICK, EXPAND], &one, true, now), Done { redraw: true, send: None });
    let all = see(&mut view, &one, now);
    // The zoom is 2: 600 wide with 12 at each side.
    assert!(all.contains("AA 552x552 r6>") && !all.contains("Title"), "{all}");
    let bare = Shown { cover: None, ..song(now) };
    assert!(see(&mut view, &bare, now).contains("Title"), "the next song has none");
    view.on([CLICK, EXPAND], &one, true, now);
    assert!(see(&mut view, &one, now).contains("Title"));
}

#[test]
fn each_button_does_its_own() {
    let (now, mut view) = (Instant::now(), View::default());
    let mut one = song(now);
    let mut click = |one: &Shown, what, restarts, at| view.on([CLICK, what], one, restarts, at).send;
    assert_eq!(click(&one, PLAY, true, now), Some(Command::PlayPause));
    assert_eq!(click(&one, NEXT, true, now), Some(Command::Next));
    assert_eq!(click(&one, SHUFFLE, true, now), Some(Command::Shuffle(true)));
    for (from, to) in [(Repeat::Off, Repeat::All), (Repeat::All, Repeat::One), (Repeat::One, Repeat::Off)] {
        one.repeat = from;
        assert_eq!(click(&one, REPEAT, true, now), Some(Command::Repeat(to)));
    }
    assert_eq!(click(&one, 99, true, now), None);
    // It is at 0:12.
    assert_eq!(click(&one, PREVIOUS, true, now), Some(Command::Seek(0)));
    assert_eq!(click(&one, PREVIOUS, false, now), Some(Command::Previous));
    one.clock = Some(Clock::new(2000, 1.0, 272_000, now));
    assert_eq!(click(&one, PREVIOUS, true, after(now, 1000)), Some(Command::Previous));
    assert_eq!(click(&one, PREVIOUS, true, after(now, 1001)), Some(Command::Seek(0)));
    one.may.seek = false;
    assert_eq!(click(&one, PREVIOUS, true, after(now, 5000)), Some(Command::Previous));
    one.may.previous = false;
    assert_eq!(click(&one, PREVIOUS, true, now), None);
}

#[test]
fn dragging_the_bar_seeks_once_it_rests() {
    let (now, mut view) = (Instant::now(), View::default());
    let mut one = song(now);
    at_home(&mut view, &one, now);
    assert_eq!(view.look(Some(&one), 1, now), Done { redraw: true, send: None });
    assert!(tell(&mut view, drag(SEEK, 0, 138.0), &one, now).redraw);
    assert!(tell(&mut view, drag(SEEK, 1, 276.0), &one, after(now, 200)).redraw);
    assert_eq!(view.look(Some(&one), 1, after(now, 400)).send, None, "it has just moved");
    let done = view.look(Some(&one), 1, after(now, 500));
    assert_eq!(done.send, Some(Command::Seek(136_300)));
    assert_eq!(view.look(Some(&one), 1, after(now, 600)).send, None, "only once");
    let at = |view: &View, one: &Shown, ms| view.clock(one).unwrap().position(after(now, ms));
    assert_eq!(at(&view, &one, 1200), 137_000, "the player has not answered yet");
    view.look(Some(&one), 1, after(now, 2499));
    assert_eq!(at(&view, &one, 2500), 138_300);
    view.look(Some(&one), 1, after(now, 2500));
    assert_eq!(at(&view, &one, 2500), 14_500, "it never will");

    tell(&mut view, drag(SEEK, 0, 276.0), &one, after(now, 3000));
    view.look(Some(&one), 1, after(now, 3300));
    one.clock = Some(Clock::new(136_000, 1.0, 272_000, after(now, 3400)));
    view.look(Some(&one), 2, after(now, 3500));
    assert_eq!(at(&view, &one, 3500), 136_100, "it has");
}

#[test]
fn a_song_that_ends_while_it_is_dragged_is_not_sought() {
    let (now, mut view) = (Instant::now(), View::default());
    let one = song(now);
    at_home(&mut view, &one, now);
    tell(&mut view, drag(SEEK, 0, 276.0), &one, now);
    let next = Shown { title: "Next".into(), ..song(now) };
    assert_eq!(view.look(Some(&next), 2, after(now, 900)).send, None);
    tell(&mut view, drag(SEEK, 0, 276.0), &one, now);
    assert_eq!(view.look(None, 3, after(now, 900)), Done { redraw: true, send: None });
    let fixed = Shown { may: May { seek: false, ..YOUTUBE }, ..song(now) };
    assert_eq!(tell(&mut view, drag(SEEK, 0, 276.0), &fixed, now), Done::default());
    let live = Shown { clock: None, ..song(now) };
    assert_eq!(tell(&mut view, drag(SEEK, 0, 276.0), &live, now), Done::default());
}

#[test]
fn it_is_drawn_again_each_second_and_only_while_it_plays() {
    let (now, mut view) = (Instant::now(), View::default());
    let mut one = song(now);
    let mut look = |one: Option<&Shown>, n, ms| view.look(one, n, after(now, ms)).redraw;
    assert_eq!([0, 100, 999, 1000, 1100].map(|ms| look(Some(&one), 1, ms)), [true, false, false, true, false]);
    assert!(look(Some(&one), 2, 1100), "something else is new");
    one.clock = Some(Clock::new(12_000, 0.0, 272_000, now));
    look(Some(&one), 3, 1200);
    assert!(!look(Some(&one), 3, 90_000), "paused");
    assert_eq!([look(None, 4, 0), look(None, 4, 5000)], [true, false], "and nothing at all without a player");
}

#[test]
fn it_reacts_to_the_pointer_like_the_original() {
    let (now, mut view) = (Instant::now(), View::default());
    let one = song(now);
    at_home(&mut view, &one, now);
    let green = "bg=1db954ff";
    assert!(!see(&mut view, &one, now).contains(green));
    assert!(tell(&mut view, hover(SEEK, true), &one, now).redraw);
    let all = see(&mut view, &one, now);
    assert_eq!(all.matches(green).count(), 2, "the bar and its knob: {all}");
    let fixed = Shown { may: May { seek: false, ..YOUTUBE }, ..song(now) };
    assert!(!see(&mut view, &fixed, now).contains(green));
    tell(&mut view, hover(SEEK, false), &one, now);
    assert!(!see(&mut view, &one, now).contains(green));

    let lit = "icon:icons/ruscord-next.svg abcdef01";
    assert!(!see(&mut view, &one, now).contains(lit));
    tell(&mut view, hover(POINTED + PLAY, true), &one, now);
    tell(&mut view, hover(POINTED + NEXT, true), &one, now);
    tell(&mut view, hover(POINTED + PLAY, false), &one, now);
    assert!(see(&mut view, &one, now).contains(lit), "it was on the other one before");
    tell(&mut view, hover(POINTED + NEXT, false), &one, now);
    assert!(!see(&mut view, &one, now).contains("abcdef01"));
    assert_eq!(view.on([5, 5], &one, true, now), Done::default(), "not from here");

    let buttons = |view: &mut View| icons(&drawn(|d| view.draw(d, &one, POINTER, Wants { hover_controls: true }, now))).len();
    assert_eq!(buttons(&mut view), 0);
    tell(&mut view, hover(PLAYER, true), &one, now);
    assert_eq!(buttons(&mut view), 3);
    view.look(None, 1, now);
    assert_eq!(buttons(&mut view), 0, "the player went away under the pointer");
}

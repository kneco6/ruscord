use super::*;

/// A made-up Windows. No test ever tells a real player to do something.
#[derive(Default)]
struct Fake {
    sessions: Option<Vec<Session>>,
    songs: Vec<Option<[&'static str; 3]>>,
    cover: Option<&'static str>,
    covers_read: u32,
    sent: Vec<(usize, State, Command)>,
}

impl Source for Fake {
    fn sessions(&mut self) -> Option<Vec<Session>> {
        self.sessions.clone()
    }
    fn song(&mut self, which: usize) -> Option<[String; 3]> {
        self.songs[which].map(|names| names.map(Into::into))
    }
    fn cover(&mut self, _: usize) -> Option<Arc<str>> {
        self.covers_read += 1;
        self.cover.map(Into::into)
    }
    fn send(&mut self, which: usize, state: State, _: May, command: Command) -> bool {
        self.sent.push((which, state, command));
        true
    }
}

const YOUTUBE: &str = "com.github.th-ch.youtube-music";
const SPOTIFY: &str = "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify";
const CHROME: &str = "Chrome";
const ALL: May = May { toggle: true, play: true, pause: true, next: true, previous: true, seek: true, shuffle: false, repeat: false };

fn session(app: &str, state: State) -> Session {
    let timeline = Some(Timeline { start: 0, end: 200_000, position: 10_000, age: Some(2000), told: 1 });
    Session { app: app.into(), state, music: true, may: ALL, shuffle: false, repeat: Repeat::Off, rate: 1.0, timeline }
}

fn fake(sessions: &[(&str, State)]) -> Fake {
    let songs = sessions.iter().map(|_| Some(["Song", "Artist", ""])).collect();
    Fake { sessions: Some(sessions.iter().map(|(app, state)| session(app, *state)).collect()), songs, ..Fake::default() }
}

fn set(fake: &mut Fake, n: usize) -> &mut Session {
    &mut fake.sessions.as_mut().unwrap()[n]
}

struct Time(Instant);
impl Time {
    fn after(&self, seconds: u64) -> Instant {
        self.0 + Duration::from_secs(seconds)
    }
}
fn time() -> Time {
    Time(Instant::now())
}

/// The app that is shown, and whether it plays.
fn app(shown: Option<Shown>) -> Option<(String, bool)> {
    shown.map(|s| (s.key.0, s.playing))
}
fn plays(app: &str) -> Option<(String, bool)> {
    Some((app.into(), true))
}
fn rests(app: &str) -> Option<(String, bool)> {
    Some((app.into(), false))
}

use State::{Changing, Closed, Paused, Playing};

#[test]
fn music_players_are_known_and_browsers_are_not_music() {
    let is = |app: &str, music| kind(&Session { music, ..session(app, Playing) });
    let known = [
        YOUTUBE, "YouTube Music.exe", "th-ch.YouTubeMusic", "ytmdesktop.ytmdesktop", "YouTube Music Desktop App.exe", "Chrome._crx_cinhimbnkkghhklpknlkffjgod",
        "music.youtube.com-21A3E1A4_ek6v2cz6n2b3e!App", "Spotify.exe", SPOTIFY, "AppleInc.AppleMusicWin_nzyj5cx40ttqa!App", "com.squirrel.TIDAL.TIDAL",
        "com.deezer.deezer-desktop", "foobar2000.exe", "MusicBee.exe", "vlc.exe", "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic", "wmplayer.exe",
    ];
    for name in known {
        assert_eq!(is(name, false), Some(Kind::Music), "{name}");
    }
    for name in [CHROME, "MSEdge", "Firefox", "308046B0AF4A39CB", "Brave", "OperaSoftware.OperaStable", "Vivaldi.exe"] {
        assert_eq!(is(name, true), Some(Kind::Browser), "{name}");
    }
    assert_eq!((is("someone.else", true), is("someone.else", false)), (Some(Kind::Music), None), "what it says of itself counts");
    for own in ["com.squirrel.Discord.Discord", "Discord.exe", "DiscordCanary"] {
        assert_eq!(is(own, true), None, "{own}");
    }
}

#[test]
fn one_that_plays_wins_and_nobody_jumps() {
    let (t, mut w) = (time(), Watcher::default());
    let mut f = fake(&[(YOUTUBE, Paused), (SPOTIFY, Playing)]);
    assert_eq!(app(w.look(&mut f, false, t.0)), plays(SPOTIFY));
    set(&mut f, 0).state = Playing;
    assert_eq!(app(w.look(&mut f, false, t.after(1))), plays(SPOTIFY), "it goes on, so it stays");
    set(&mut f, 1).state = Paused;
    assert_eq!(app(w.look(&mut f, false, t.after(2))), plays(YOUTUBE));
    set(&mut f, 1).state = Playing;
    assert_eq!(app(w.look(&mut f, false, t.after(3))), plays(YOUTUBE));
    set(&mut f, 0).state = Changing;
    assert_eq!(app(w.look(&mut f, false, t.after(4))), plays(YOUTUBE), "the next song comes");
    set(&mut f, 0).state = Paused;
    set(&mut f, 1).state = Paused;
    assert_eq!(app(w.look(&mut f, false, t.after(5))), rests(YOUTUBE), "both are paused, so it stays, too");
}

#[test]
fn of_several_the_one_that_began_last_is_shown() {
    let (t, mut w) = (time(), Watcher::default());
    let mut f = fake(&[(SPOTIFY, Playing), (YOUTUBE, Paused), ("foobar2000.exe", Paused)]);
    w.look(&mut f, false, t.0);
    set(&mut f, 1).state = Playing;
    w.look(&mut f, false, t.after(1));
    set(&mut f, 2).state = Playing;
    w.look(&mut f, false, t.after(2));
    set(&mut f, 0).state = Closed;
    assert_eq!(app(w.look(&mut f, false, t.after(3))), plays("foobar2000.exe"));
}

#[test]
fn browsers_only_if_wanted_and_after_music_players() {
    let (t, mut w) = (time(), Watcher::default());
    let mut f = fake(&[(CHROME, Playing)]);
    assert_eq!(app(w.look(&mut f, false, t.0)), None);
    assert_eq!(app(w.look(&mut f, true, t.0)), plays(CHROME));
    let mut f = fake(&[(CHROME, Playing), (YOUTUBE, Playing)]);
    assert_eq!(app(Watcher::default().look(&mut f, true, t.0)), plays(YOUTUBE));
    let mut f = fake(&[(CHROME, Playing), (YOUTUBE, Paused)]);
    assert_eq!(app(Watcher::default().look(&mut f, true, t.0)), plays(CHROME));
    assert_eq!(app(Watcher::default().look(&mut f, false, t.0)), rests(YOUTUBE));
}

#[test]
fn it_disappears_with_the_player_and_five_minutes_after_the_pause() {
    let (t, mut w) = (time(), Watcher::default());
    let mut f = fake(&[(YOUTUBE, Paused)]);
    assert_eq!(app(w.look(&mut f, false, t.0)), rests(YOUTUBE));
    assert_eq!(app(w.look(&mut f, false, t.after(299))), rests(YOUTUBE));
    assert_eq!(app(w.look(&mut f, false, t.after(300))), None);
    set(&mut f, 0).state = Playing;
    assert_eq!(app(w.look(&mut f, false, t.after(301))), plays(YOUTUBE));
    f.sessions = Some(Vec::new());
    assert_eq!(app(w.look(&mut f, false, t.after(302))), None);
}

#[test]
fn a_player_that_does_not_answer_keeps_its_song_for_a_moment() {
    let (t, mut w) = (time(), Watcher::default());
    let mut f = fake(&[(YOUTUBE, Playing)]);
    assert_eq!(app(w.look(&mut f, false, t.0)), plays(YOUTUBE));
    f.songs[0] = Some(["", " \n", "x"]);
    for n in 1..=3 {
        assert_eq!(w.look(&mut f, false, t.after(n)).unwrap().title, "Song");
    }
    assert_eq!(w.look(&mut f, false, t.after(4)), None);
    f.songs[0] = Some(["", "Only an artist", ""]);
    assert_eq!(w.look(&mut f, false, t.after(5)).unwrap().artist, "Only an artist");
    let there = f.sessions.take();
    assert!(w.look(&mut f, false, t.after(6)).is_some(), "Windows did not answer");
    f.sessions = there;
    f.songs[0] = None;
    assert!(w.look(&mut f, false, t.after(7)).is_some(), "gone while it was asked");
}

fn position(shown: &Option<Shown>, now: Instant) -> u64 {
    shown.as_ref().unwrap().clock.unwrap().position(now)
}

#[test]
fn the_place_goes_on_from_when_it_was_told() {
    let (t, mut w) = (time(), Watcher::default());
    let mut f = fake(&[(YOUTUBE, Playing)]);
    let first = w.look(&mut f, false, t.0);
    assert_eq!((position(&first, t.0), position(&first, t.after(3))), (12_000, 15_000), "it was told two seconds ago");
    let later = w.look(&mut f, false, t.after(3));
    assert_eq!(later, first, "nothing new, so nothing is drawn again");
    assert_eq!(position(&later, t.after(500)), 200_000, "not beyond the end");

    set(&mut f, 0).state = Paused;
    let paused = w.look(&mut f, false, t.after(5));
    assert_eq!((position(&paused, t.after(5)), position(&paused, t.after(60))), (17_000, 17_000));
    set(&mut f, 0).state = Playing;
    let on = w.look(&mut f, false, t.after(60));
    assert_eq!(position(&on, t.after(61)), 18_000);

    set(&mut f, 0).timeline = Some(Timeline { start: 0, end: 200_000, position: 90_000, age: Some(0), told: 2 });
    assert_eq!(position(&w.look(&mut f, false, t.after(62)), t.after(62)), 90_000);
}

#[test]
fn odd_clocks_and_rates_do_no_harm() {
    let t = time();
    let first = |change: &dyn Fn(&mut Session)| {
        let mut f = fake(&[(YOUTUBE, Playing)]);
        change(set(&mut f, 0));
        Watcher::default().look(&mut f, false, t.0).unwrap().clock
    };
    let at = |clock: Option<Clock>, s| clock.unwrap().position(t.after(s));
    let line = |start, end, position, age| Some(Timeline { start, end, position, age, told: 0 });
    assert_eq!(at(first(&|s| s.timeline = line(0, 100_000, 5000, None)), 0), 5000);
    assert_eq!(at(first(&|s| s.timeline = line(0, 100_000, 5000, Some(u64::MAX))), 0), 5000, "its clock is wrong");
    assert_eq!(at(first(&|s| s.timeline = line(0, 100_000, 5000, Some(3_600_000))), 0), 100_000);
    assert_eq!(at(first(&|s| s.timeline = line(3000, 100_000, 5000, None)), 1), 3000, "it does not begin at 0");
    assert_eq!(at(first(&|s| s.rate = 2.0), 1), 16_000);
    for rate in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(at(first(&|s| s.rate = rate), 1), 13_000, "{rate}");
    }
    assert_eq!(first(&|s| s.timeline = None), None, "a live stream");
    assert_eq!(first(&|s| s.timeline = line(0, 0, 5000, Some(1))), None);
    assert_eq!(first(&|s| s.timeline = line(9, 3, 5000, Some(1))), None);
}

#[test]
fn a_new_song_starts_at_its_beginning_even_if_nobody_says_so() {
    let (t, mut w) = (time(), Watcher::default());
    let mut f = fake(&[(YOUTUBE, Playing)]);
    w.look(&mut f, false, t.0);
    f.songs[0] = Some(["Next", "Artist", ""]);
    assert_eq!(position(&w.look(&mut f, false, t.after(100)), t.after(101)), 1000);
}

#[test]
fn covers_are_asked_for_until_they_are_surely_the_right_ones() {
    let (t, mut w) = (time(), Watcher::default());
    let mut f = fake(&[(YOUTUBE, Playing)]);
    let mut cover = |f: &mut Fake, s| w.look(f, false, t.after(s)).unwrap().cover;
    assert_eq!(cover(&mut f, 0), None);
    f.cover = Some("a");
    assert_eq!(cover(&mut f, 1).as_deref(), Some("a"));
    f.cover = None;
    assert_eq!(cover(&mut f, 2).as_deref(), Some("a"), "one failure");
    f.cover = Some("b");
    assert_eq!(cover(&mut f, 3).as_deref(), Some("b"), "the first was that of the song before");
    f.covers_read = 0;
    assert_eq!((cover(&mut f, 9).as_deref(), cover(&mut f, 900).as_deref(), f.covers_read), (Some("b"), Some("b"), 0));
    f.songs[0] = Some(["Next", "Artist", ""]);
    f.cover = None;
    assert_eq!(cover(&mut f, 901), None, "never the old one for a new song");
}

#[test]
fn names_from_elsewhere_are_tidied() {
    for (name, tidied) in [
        ("  a \r\n\t b\0c ", "a b c"),
        ("\u{202E}drow\u{202C} \u{2067}x\u{2069}", "drow x"),
        ("\u{5E9}\u{5DC}\u{5D5}\u{5DD} \u{0645}", "\u{5E9}\u{5DC}\u{5D5}\u{5DD} \u{0645}"),
        ("\u{200F}", ""),
    ] {
        assert_eq!(tidy(name), tidied);
    }
    let long = tidy(&"\u{1F3B5}".repeat(5000));
    assert_eq!(long.chars().count(), LONGEST + 1);
    assert_eq!(tidy(&"a".repeat(LONGEST)).len(), LONGEST);
}

#[test]
fn a_command_goes_to_the_player_that_was_shown() {
    let (t, mut w) = (time(), Watcher::default());
    let mut f = fake(&[(SPOTIFY, Paused), (YOUTUBE, Playing), (YOUTUBE, Paused)]);
    let key = w.look(&mut f, false, t.0).unwrap().key;
    f.sessions.as_mut().unwrap().remove(0);
    obey(&w, &mut f, &key, Command::Next);
    obey(&w, &mut f, &(YOUTUBE.into(), 1), Command::Seek(5));
    obey(&w, &mut f, &(SPOTIFY.into(), 0), Command::Next);
    f.sessions = None;
    obey(&w, &mut f, &key, Command::Next);
    assert_eq!(f.sent, [(0, Playing, Command::Next), (1, Paused, Command::Seek(5))], "nothing to one that is gone");
}

/// The whole way on a thread, with a made-up Windows.
#[test]
fn the_thread_shows_and_obeys() {
    static GOT: Mutex<Vec<Command>> = Mutex::new(Vec::new());
    struct Counting(Fake);
    impl Source for Counting {
        fn sessions(&mut self) -> Option<Vec<Session>> {
            self.0.sessions()
        }
        fn song(&mut self, which: usize) -> Option<[String; 3]> {
            self.0.song(which)
        }
        fn cover(&mut self, which: usize) -> Option<Arc<str>> {
            self.0.cover(which)
        }
        fn send(&mut self, _: usize, _: State, _: May, command: Command) -> bool {
            if command == Command::Next {
                self.0.sessions = Some(Vec::new());
            }
            GOT.lock().unwrap().push(command);
            true
        }
    }
    let _one = super::super::tests::alone();
    let before = changes();
    watch(|| Counting(fake(&[(YOUTUBE, Playing)])), || false).unwrap();
    let until = |done: &dyn Fn() -> bool| (0..400).any(|_| done() || { std::thread::sleep(Duration::from_millis(10)); false });
    assert!(until(&|| shown().is_some()));
    assert!(changes() > before);
    let key = shown().unwrap().key.clone();
    send(&key, Command::Shuffle(true));
    send(&key, Command::Next);
    assert!(until(&|| shown().is_none()), "the player is gone");
    assert_eq!(*GOT.lock().unwrap(), [Command::Shuffle(true), Command::Next]);
    // Nobody can send any more, so the thread ends.
    TO.lock().unwrap().take();
}

//! Which player is shown, what it plays and how far it is. All of this runs on
//! a thread of its own, as asking Windows takes its time.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::log;

/// How often Windows is asked: while a player is shown, after a click, and else.
const EVERY: Duration = Duration::from_millis(500);
const AT_ONCE: Duration = Duration::from_millis(150);
const IDLE: Duration = Duration::from_secs(1);
/// So often after a click.
const QUICK: u32 = 8;
/// A paused player disappears after this, as in the original.
const PAUSED: Duration = Duration::from_secs(5 * 60);
/// A player that last told its place longer ago than this has a wrong clock.
const OLDEST: Duration = Duration::from_secs(24 * 60 * 60);
/// Some players tell of a song before they have its cover, or still give the
/// one before it.
const COVER_COMES: Duration = Duration::from_secs(8);
/// The longest name that is shown.
const LONGEST: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repeat {
    #[default]
    Off,
    One,
    All,
}

/// What the player lets others do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct May {
    pub toggle: bool,
    pub play: bool,
    pub pause: bool,
    pub next: bool,
    pub previous: bool,
    pub seek: bool,
    pub shuffle: bool,
    pub repeat: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    PlayPause,
    Next,
    Previous,
    /// Milliseconds from the song's start.
    Seek(u64),
    Shuffle(bool),
    Repeat(Repeat),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Playing,
    /// Or stopped.
    Paused,
    /// Between two songs: as before.
    Changing,
    Closed,
}

/// Where the player said it was. All in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeline {
    pub start: u64,
    pub end: u64,
    pub position: u64,
    /// How long ago that was, if its clock can be right. And the time itself,
    /// to tell whether it is news.
    pub age: Option<u64>,
    pub told: i64,
}

/// One player, as Windows gives it.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    /// The name of the app, from which nothing is shown or logged: it may be a
    /// path with the person's name.
    pub app: String,
    pub state: State,
    /// Whether it says that it plays music.
    pub music: bool,
    pub may: May,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub rate: f64,
    pub timeline: Option<Timeline>,
}

/// Windows, or a fake. A number is the place of a player in the last list.
pub trait Source {
    /// `None` if Windows has not answered.
    fn sessions(&mut self) -> Option<Vec<Session>>;
    /// Title, artist and album. `None` if it is gone or does not answer.
    fn song(&mut self, which: usize) -> Option<[String; 3]>;
    /// As an address for Discord's pictures.
    fn cover(&mut self, which: usize) -> Option<Arc<str>>;
    fn send(&mut self, which: usize, state: State, may: May, command: Command) -> bool;
}

/// How far a song is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clock {
    at: Instant,
    /// At that time, in milliseconds.
    position: f64,
    /// How many milliseconds go by in one.
    rate: f64,
    pub length: u64,
}

impl Clock {
    pub fn position(&self, now: Instant) -> u64 {
        let gone = now.saturating_duration_since(self.at).as_millis() as f64;
        (self.position + gone * self.rate).clamp(0.0, self.length as f64) as u64
    }

    #[cfg(test)]
    pub fn new(position: u64, rate: f64, length: u64, at: Instant) -> Clock {
        Clock { at, position: position as f64, rate, length }
    }

    /// The same from another place on.
    pub fn moved(&self, to: u64, now: Instant) -> Clock {
        Clock { at: now, position: to as f64, ..*self }
    }
}

/// What the panel shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub key: Key,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: Option<Arc<str>>,
    pub may: May,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// `None` for what has no end, such as a live stream.
    pub clock: Option<Clock>,
}

/// An app may have several players: its name, and which of them it is.
pub type Key = (String, usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Browser,
    Music,
}

/// Parts of the names of music players: the two for YouTube Music, then others.
/// In lower case. The long one is YouTube Music as an app of Chrome's.
const PLAYERS: [&str; 26] = [
    "youtube-music", "youtube music", "youtubemusic", "ytmdesktop", "ytmd", "music.youtube.com", "cinhimbnkkghhklpknlkffjgod",
    "spotify", "applemusic", "itunes", "tidal", "deezer", "foobar2000", "musicbee", "vlc", "zunemusic", "wmplayer", "winamp", "aimp",
    "qobuz", "amazonmusic", "amazon music", "plexamp", "cider", "strawberry", "mediamonkey",
];
const BROWSERS: [&str; 16] = [
    "chrome", "chromium", "msedge", "microsoftedge", "firefox", "mozilla", "opera", "brave", "vivaldi", "librewolf", "waterfox", "floorp",
    "zen", "arc.exe", "thebrowsercompany", "iexplore",
];

/// `None` for what is never shown.
fn kind(session: &Session) -> Option<Kind> {
    let app = session.app.to_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|part| app.contains(part));
    // Mozilla's browsers have the number of their folder as a name.
    let number = app.len() == 16 && app.bytes().all(|b| b.is_ascii_hexdigit());
    match () {
        _ if app.contains("discord") => None,
        _ if has(&PLAYERS) => Some(Kind::Music),
        // Before what they say: for a browser, everything is music.
        _ if number || has(&BROWSERS) => Some(Kind::Browser),
        _ if session.music => Some(Kind::Music),
        _ => None,
    }
}

/// What is known of a player from before.
struct Seen {
    key: Key,
    playing: bool,
    /// Since when it is so.
    since: Instant,
}

/// The shown player's timeline as it was told, and what was made of it.
struct Told {
    key: Key,
    line: Timeline,
    title: String,
    clock: Clock,
}

struct Cover {
    key: Key,
    song: u64,
    since: Instant,
    picture: Option<Arc<str>>,
}

#[derive(Default)]
pub struct Watcher {
    seen: Vec<Seen>,
    current: Option<Key>,
    told: Option<Told>,
    cover: Option<Cover>,
    last: Option<Shown>,
    /// How often in a row there was no answer.
    silent: u32,
}

impl Watcher {
    /// What is to be shown now.
    pub fn look(&mut self, source: &mut impl Source, browsers: bool, now: Instant) -> Option<Shown> {
        let shown = match source.sessions() {
            Some(sessions) => self.choose(&sessions, browsers, now).and_then(|which| self.read(source, which, &sessions[which.0], now)),
            None => self.once_more(),
        };
        if shown.is_none() {
            (self.current, self.told, self.cover) = (None, None, None);
        }
        self.last = shown.clone();
        shown
    }

    /// The place of the player that is shown, and whether it plays.
    fn choose(&mut self, sessions: &[Session], browsers: bool, now: Instant) -> Option<(usize, bool)> {
        let mut all: Vec<(usize, Kind)> = Vec::new();
        let mut seen: Vec<Seen> = Vec::new();
        for (n, session) in sessions.iter().enumerate() {
            let Some(kind) = kind(session).filter(|k| (*k == Kind::Music || browsers) && session.state != State::Closed) else { continue };
            let key = (session.app.clone(), seen.iter().filter(|s| s.key.0 == session.app).count());
            let before = self.seen.iter().find(|s| s.key == key);
            let playing = match session.state {
                State::Changing => before.is_some_and(|s| s.playing),
                state => state == State::Playing,
            };
            let since = before.filter(|s| s.playing == playing).map_or(now, |s| s.since);
            all.push((n, kind));
            seen.push(Seen { key, playing, since });
        }
        self.seen = seen;
        let there: Vec<_> = all.into_iter().zip(&self.seen).filter(|(_, s)| s.playing || now.saturating_duration_since(s.since) < PAUSED).collect();
        let any = there.iter().any(|(_, s)| s.playing);
        let mut there: Vec<_> = there.into_iter().filter(|(_, s)| s.playing == any).collect();
        // No jump to another one as long as this one goes on.
        let stays = there.iter().position(|(_, s)| Some(&s.key) == self.current.as_ref());
        there.sort_by_key(|((n, kind), s)| (*kind, s.since, std::cmp::Reverse(*n)));
        let stays = stays.and(self.current.as_ref()).and_then(|key| there.iter().find(|(_, s)| s.key == *key));
        let ((n, _), chosen) = stays.or(there.last())?;
        self.current = Some(chosen.key.clone());
        Some((*n, chosen.playing))
    }

    fn read(&mut self, source: &mut impl Source, (which, playing): (usize, bool), session: &Session, now: Instant) -> Option<Shown> {
        let key = self.current.clone()?;
        let song = source.song(which).map(|names| names.map(|name| tidy(&name))).filter(|[title, artist, _]| !title.is_empty() || !artist.is_empty());
        let Some([title, artist, album]) = song else {
            return self.once_more().filter(|last| last.key == key);
        };
        self.silent = 0;
        let cover = self.cover(source, which, &key, [&title, &artist, &album], now);
        let clock = self.clock(&key, session, playing, &title, now);
        let Session { may, shuffle, repeat, .. } = *session;
        Some(Shown { key, playing, title, artist, album, cover, may, shuffle, repeat, clock })
    }

    /// Nobody answered, or there is no title, as between two songs: for a moment
    /// everything stays as it was.
    fn once_more(&mut self) -> Option<Shown> {
        self.silent += 1;
        self.last.clone().filter(|_| self.silent <= 3)
    }

    fn cover(&mut self, source: &mut impl Source, which: usize, key: &Key, song: [&str; 3], now: Instant) -> Option<Arc<str>> {
        let mut hasher = DefaultHasher::new();
        song.hash(&mut hasher);
        let song = hasher.finish();
        let known = self.cover.as_ref().filter(|c| c.key == *key && c.song == song);
        if let Some(known) = known.filter(|c| now.saturating_duration_since(c.since) >= COVER_COMES) {
            return known.picture.clone();
        }
        let since = known.map_or(now, |c| c.since);
        let picture = source.cover(which).or_else(|| known.and_then(|c| c.picture.clone()));
        self.cover = Some(Cover { key: key.clone(), song, since, picture: picture.clone() });
        picture
    }

    /// Most players tell where they are only now and then, and some say nothing
    /// new when they are paused.
    fn clock(&mut self, key: &Key, session: &Session, playing: bool, title: &str, now: Instant) -> Option<Clock> {
        /// A player that starts another song has told its place by then.
        const LATE: u64 = 5000;
        let line = session.timeline.filter(|line| line.end > line.start);
        let Some(line) = line else {
            self.told = None;
            return None;
        };
        let rate = if !playing { 0.0 } else if session.rate.is_finite() && session.rate > 0.0 { session.rate } else { 1.0 };
        let length = line.end - line.start;
        let news = |told: &Told| (told.line.start, told.line.end, told.line.position, told.line.told) != (line.start, line.end, line.position, line.told);
        let clock = match self.told.as_ref().filter(|told| told.key == *key && !news(told)) {
            Some(told) => {
                let position = told.clock.position(now);
                let stale = told.title != title && position > LATE;
                match () {
                    _ if stale => Clock { at: now, position: 0.0, rate, length },
                    _ if told.clock.rate != rate => Clock { at: now, position: position as f64, rate, length },
                    _ => told.clock,
                }
            }
            None => {
                let age = line.age.filter(|&age| u128::from(age) <= OLDEST.as_millis()).unwrap_or(0);
                let position = line.position.saturating_sub(line.start) as f64 + age as f64 * rate;
                Clock { at: now, position: position.min(length as f64), rate, length }
            }
        };
        self.told = Some(Told { key: key.clone(), line, title: title.to_owned(), clock });
        Some(clock)
    }

    /// The player with this key, among those of the last `look`.
    fn place(&self, sessions: &[Session], key: &Key) -> Option<usize> {
        sessions.iter().enumerate().filter(|(_, s)| s.app == key.0).nth(key.1).map(|(n, _)| n)
    }
}

/// Any program can send any text: on one line, not too long, and without the
/// marks that turn around what follows them. Names that are written from right
/// to left need none.
fn tidy(name: &str) -> String {
    let turns = |c: &char| matches!(*c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{FEFF}');
    let line: String = name.chars().filter(|c| !turns(c)).map(|c| if c.is_control() || c.is_whitespace() { ' ' } else { c }).collect();
    let mut short: String = line.split(' ').filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    if let Some((end, _)) = short.char_indices().nth(LONGEST) {
        short.truncate(end);
        short.push('\u{2026}');
    }
    short
}

static SHOWN: Mutex<Option<Arc<Shown>>> = Mutex::new(None);
/// Counts what was shown since the start.
static CHANGES: AtomicU64 = AtomicU64::new(0);
static TO: Mutex<Option<Sender<(Key, Command)>>> = Mutex::new(None);

/// Never waits for Windows.
pub fn shown() -> Option<Arc<Shown>> {
    SHOWN.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

pub fn changes() -> u64 {
    CHANGES.load(Ordering::Acquire)
}

pub fn send(key: &Key, command: Command) {
    if let Some(to) = &*TO.lock().unwrap_or_else(PoisonError::into_inner) {
        let _ = to.send((key.clone(), command));
    }
}

pub fn show(new: Option<Shown>) {
    let mut shown = SHOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if shown.as_deref() != new.as_ref() {
        if shown.is_none() != new.is_none() {
            log::append(if new.is_some() { "MusicControls: a player is there" } else { "MusicControls: no player any more" });
        }
        *shown = new.map(Arc::new);
        CHANGES.fetch_add(1, Ordering::Release);
    }
}

/// Starts the thread. It ends with the program, which does not wait for it.
pub fn watch<S: Source + 'static>(source: fn() -> S, browsers: fn() -> bool) -> Result<(), String> {
    let (to, orders) = mpsc::channel();
    *TO.lock().unwrap_or_else(PoisonError::into_inner) = Some(to);
    let run = move || {
        log::safely("MusicControls", "watching the players", || {
            run(&mut source(), &orders, browsers);
            Some(())
        });
        show(None);
    };
    std::thread::Builder::new().name("ruscord-music".into()).spawn(run).map(drop).map_err(|e| format!("no thread for the players: {e}"))
}

fn run(source: &mut impl Source, orders: &Receiver<(Key, Command)>, browsers: fn() -> bool) {
    let mut watcher = Watcher::default();
    let mut quick = 0u32;
    loop {
        let new = watcher.look(source, browsers(), Instant::now());
        let wait = match new {
            _ if quick > 0 => AT_ONCE,
            Some(_) => EVERY,
            None => IDLE,
        };
        quick = quick.saturating_sub(1);
        show(new);
        match orders.recv_timeout(wait) {
            Ok((key, command)) => {
                quick = QUICK;
                obey(&watcher, source, &key, command);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Sends it to the player that was shown when the person clicked.
fn obey(watcher: &Watcher, source: &mut impl Source, key: &Key, command: Command) {
    let done = source.sessions().and_then(|sessions| {
        let which = watcher.place(&sessions, key)?;
        let Session { state, may, .. } = sessions[which];
        Some(source.send(which, state, may, command))
    });
    if done != Some(true) {
        log::append("MusicControls: the player did not take a command");
    }
}

#[cfg(test)]
mod tests;

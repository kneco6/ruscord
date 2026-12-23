//! VolumeBooster: the volume slider of people and streams goes up to 500 %.
//!
//! Discord cuts the volume at 200 % in several places. But its voice engine
//! has a second factor for each person, the source gain. So the volume stays
//! at 200 % and the rest is sent as gain.
//!
//! Discord's own setting, which goes to its servers, gets exactly 200 for
//! everything above. How much louder somebody is to be is only in Ruscord's
//! file, and counts only while Discord's setting is that 200.
//!
//! Inside the app, on the way from the setting to the engine's commands, the
//! 300 numbers right below 200 stand for 201 % to 500 %, and Discord hands
//! them on like any volume. The engine gets exactly 200 for them, and `set`
//! never lets one into the setting.
//!
//! The engine holds back loud peaks, but maybe not while Spatial Audio is on.
//! So nobody is louder than 200 % until Discord has said that it is off.

mod boosts;

use std::cell::Cell;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use super::pin_dms::store::write;
use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::shared::state;
use boosts::{Boosts, Key, Kind};

pub const VOLUME_BOOSTER: Plugin = Plugin {
    id: "volume-booster",
    name: "VolumeBooster",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/volumeBooster", &["Nuckyz", "sadan"]),
    description: "The volume slider in the right-click menu of people and streams goes up to 500 %. Very loud is still very loud, so turn it up slowly. While Spatial Audio is on, it stays at 200 %.",
    needs: &[
        "voice.volume_row",
        "voice.slider_range",
        "voice.to_percent",
        "voice.to_volume",
        "voice.user_volume",
        "voice.stream_volume",
        "voice.set_user_volume",
        "voice.set_stream_volume",
        "voice.run_command",
        "voice.spatial_options",
        "voice.send_volume",
        "voice.send_gain",
        // As in state::NEEDS.
        "channels.workspace",
        "channels.lock",
        "channels.unlock",
    ],
    notice: None,
    options: &[],
    start,
    status: Some(status),
};

/// Where the menu row with the slider goes, the person, whether it is a
/// stream, another flag, and the view. Returns the first.
type Row = unsafe extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize) -> usize;
/// Where the range goes, its start and end, the value. Returns the first.
type Range = unsafe extern "C-unwind" fn(usize, f32, f32, f32) -> usize;
/// Between the slider's percent and the volume that Discord stores.
type Convert = unsafe extern "C-unwind" fn(f32) -> f32;
/// The volumes in Discord's state, a person. Discord's lock is held.
type Get = unsafe extern "C-unwind" fn(*const u8, u64) -> f32;
/// The client, a flag, the person, the volume. Cuts it at 200, stores it, and
/// sends it to the voice engine, also if it is the same as before.
type Set = unsafe extern "C-unwind" fn(*const usize, usize, u64, f32);
/// The connection, the table of its functions, the command, which it uses up.
type Run = unsafe extern "C-unwind" fn(usize, *const usize, *mut Command) -> usize;
/// The engine's client, the options.
type Options = unsafe extern "C-unwind" fn(*const usize, *const u8) -> usize;
/// The connection, a person's id as text and its length, the gain. Copies
/// these into a message to the engine; any thread may call it.
type SendGain = unsafe extern "C-unwind" fn(*const Connection, *const u8, usize, f32);

/// The two commands with a value for a person look the same.
#[repr(C)]
struct Command {
    kind: u64,
    _a: u64,
    id: *const u8,
    id_len: usize,
    value: f32,
}

const SET_VOLUME: u64 = 1 << 63 | 0x12;
const SET_GAIN: u64 = 1 << 63 | 0x13;
/// Where the table has the functions for these.
const VOLUME_SLOT: usize = 0xC0 / 8;
const GAIN_SLOT: usize = 0xE8 / 8;

/// What Discord uses of a connection to send a message.
#[repr(C)]
struct Connection {
    client: usize,
    _a: usize,
    number: u32,
}

/// Discord's maximum, in percent, and ours.
const MAX: f32 = 200.0;
const MAX_BOOSTED: f32 = 500.0;
/// The slider rests at 200 up to here, so that nobody passes it by accident.
const REST: f32 = 205.0;
/// The slider's percent above `REST` go to `set` as this much more: far from
/// any volume, and just 200 to Discord if they get anywhere else.
const FROM_SLIDER: f32 = 1_000_000.0;
/// How long to wait for more changes before saving.
const SAVE_AFTER: Duration = Duration::from_millis(500);

/// An id is a number of up to 20 digits.
const MAX_ID: usize = 20;
/// More people than anybody hears in one run. Then new ones stay at 200 %.
const MAX_PEOPLE: usize = 10_000;

struct Parts {
    /// Of the engine in its own process. With another one nothing happens.
    send_volume: usize,
    send_gain: SendGain,
    /// Where the options say whether Spatial Audio is on.
    is_spatial: usize,
    /// Where the volumes are in Discord's state.
    volumes: usize,
    /// Where they say whether there are settings yet.
    known: usize,
}

static PARTS: OnceLock<Parts> = OnceLock::new();
static ROW: AtomicUsize = AtomicUsize::new(0);
static RANGE: AtomicUsize = AtomicUsize::new(0);
static TO_PERCENT: AtomicUsize = AtomicUsize::new(0);
static TO_VOLUME: AtomicUsize = AtomicUsize::new(0);
/// For voice, then for streams.
static GET: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static SET: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static RUN: AtomicUsize = AtomicUsize::new(0);
static OPTIONS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The slider of a person or a stream is being made.
    static MAKING: Cell<bool> = const { Cell::new(false) };
}

/// The percent above 200 that come from the slider.
fn from_slider(volume: f32) -> Option<f32> {
    let percent = volume - FROM_SLIDER;
    (percent > MAX && percent <= MAX_BOOSTED).then_some(percent)
}

/// The volume on the way to the engine for `percent` above 200.
fn stored(percent: f32) -> f32 {
    f32::from_bits(MAX.to_bits() - (percent.clamp(MAX + 1.0, MAX_BOOSTED) - MAX).round() as u32)
}

/// The percent above 200 that such a volume stands for.
fn boosted(volume: f32) -> Option<f32> {
    let above = MAX.to_bits().checked_sub(volume.to_bits())?;
    (1..=(MAX_BOOSTED - MAX) as u32).contains(&above).then(|| MAX + above as f32)
}

/// One person or stream in one connection.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Who {
    client: usize,
    connection: u32,
    id: String,
}

struct Person {
    /// The gain that Discord itself wants, usually 1.
    own: f32,
    /// How many times as loud as 200 %.
    boost: f32,
}

/// Everybody who is or was louder, or has a gain from Discord.
#[derive(Default)]
struct People {
    known: Option<HashMap<Who, Person>>,
    /// The engine's client, and whether Spatial Audio is on there.
    spatial: Option<(usize, bool)>,
}

static PEOPLE: Mutex<People> = Mutex::new(People { known: None, spatial: None });

fn people() -> MutexGuard<'static, People> {
    PEOPLE.lock().unwrap_or_else(PoisonError::into_inner)
}

impl People {
    fn known(&mut self) -> &mut HashMap<Who, Person> {
        self.known.get_or_insert_default()
    }

    /// Changes what is known about `who`; whether the gain is ours to send.
    fn note(&mut self, who: &Who, change: impl FnOnce(&mut Person)) -> bool {
        let known = self.known();
        let full = known.len() >= MAX_PEOPLE;
        let mut person = known.remove(who).unwrap_or(Person { own: 1.0, boost: 1.0 });
        let before = person.boost;
        change(&mut person);
        let ours = before != 1.0 || person.boost != 1.0;
        if (person.own, person.boost) != (1.0, 1.0) && !full {
            known.insert(who.clone(), person);
        }
        ours
    }

    /// The gain that `who` should have now.
    fn gain(&self, who: &Who) -> f32 {
        let allowed = self.spatial == Some((who.client, false));
        let person = self.known.as_ref().and_then(|k| k.get(who));
        person.map_or(1.0, |p| if allowed { p.own * p.boost } else { p.own })
    }

    /// Everybody who is louder there.
    fn louder(&self, client: usize) -> Vec<Who> {
        let known = self.known.iter().flatten();
        known.filter(|(who, p)| who.client == client && p.boost != 1.0).map(|(who, _)| who.clone()).collect()
    }
}

fn status() -> String {
    let people = people();
    let count = people.known.iter().flatten().filter(|(_, p)| p.boost != 1.0).count();
    let spatial = match people.spatial {
        None => "not heard of yet, so nobody is louder",
        Some((_, true)) => "on, so nobody is louder",
        Some((_, false)) => "off",
    };
    format!("{count} louder than 200 %; Spatial Audio is {spatial}")
}

static BOOSTS: Mutex<Option<Boosts>> = Mutex::new(None);

fn with_boosts<R>(f: impl FnOnce(&mut Boosts) -> R) -> Option<R> {
    BOOSTS.lock().unwrap_or_else(PoisonError::into_inner).as_mut().map(f)
}

/// Saves soon, on a thread of its own: the slider moves in many small steps.
fn save_soon() {
    static WAKE: OnceLock<Option<Sender<()>>> = OnceLock::new();
    let wake = WAKE.get_or_init(|| {
        let (send, receive) = channel::<()>();
        let run = move || {
            while receive.recv().is_ok() {
                std::thread::sleep(SAVE_AFTER);
                receive.try_iter().for_each(drop);
                if let Some((file, contents)) = with_boosts(|b| b.contents()) {
                    write(&file, &contents).unwrap_or_else(|e| not_saved(&e));
                }
            }
        };
        let thread = std::thread::Builder::new().name("ruscord volumes".into()).spawn(run);
        thread.map(|_| send).inspect_err(not_saved).ok()
    });
    if let Some(wake) = wake {
        let _ = wake.send(());
    }
}

/// Once is enough. The boosts still hold until Discord quits.
fn not_saved(e: &std::io::Error) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| log::append(&format!("plugin volume-booster: volumes above 200 % were not saved, they hold until Discord quits: {e}")));
}

fn start(host: &Host) -> Result<(), String> {
    start_in(host, &log::home())
}

/// `home`: where the boosts are saved.
fn start_in(host: &Host, home: &Path) -> Result<(), String> {
    let is_spatial = host.constant("voice.is_spatial")? as usize;
    if is_spatial > 0x200 {
        return Err(format!("voice.is_spatial is not in the options: {is_spatial:#x}"));
    }
    let (volumes, known) = (host.constant("voice.volumes")? as usize, host.constant("voice.volumes_known")? as usize);
    state::init(host)?;
    *BOOSTS.lock().unwrap_or_else(PoisonError::into_inner) = Some(Boosts::load(home)?);
    // SAFETY: the types fit, and plugins start before Discord's own code.
    unsafe {
        let parts = Parts { send_volume: host.get("voice.send_volume")?.0, send_gain: host.call("voice.send_gain")?, is_spatial, volumes, known };
        PARTS.set(parts).map_err(|_| "started twice")?;
        // In this order each step alone does no harm: without the options
        // nobody gets louder, what sets a volume comes before what makes one
        // above 200 %, and that is the last.
        host.hook("voice.spatial_options", options as Options as usize, &OPTIONS)?;
        host.hook("voice.run_command", run as Run as usize, &RUN)?;
        host.hook("voice.to_percent", to_percent as Convert as usize, &TO_PERCENT)?;
        host.hook("voice.slider_range", range as Range as usize, &RANGE)?;
        host.hook("voice.set_user_volume", set_voice as Set as usize, &SET[0])?;
        host.hook("voice.set_stream_volume", set_stream as Set as usize, &SET[1])?;
        host.hook("voice.user_volume", get_voice as Get as usize, &GET[0])?;
        host.hook("voice.stream_volume", get_stream as Get as usize, &GET[1])?;
        host.hook("voice.volume_row", row as Row as usize, &ROW)?;
        host.hook("voice.to_volume", to_volume as Convert as usize, &TO_VOLUME)?;
    }
    Ok(())
}

unsafe extern "C-unwind" fn row(out: usize, person: usize, stream: usize, flag: usize, a: usize, b: usize, c: usize) -> usize {
    /// Also when Discord panics.
    struct Made;
    impl Drop for Made {
        fn drop(&mut self) {
            MAKING.set(false);
        }
    }
    let original: Row = std::mem::transmute(ROW.load(Ordering::Acquire));
    MAKING.set(true);
    let _made = Made;
    original(out, person, stream, flag, a, b, c)
}

/// Used by every slider.
unsafe extern "C-unwind" fn range(out: usize, min: f32, max: f32, value: f32) -> usize {
    let original: Range = std::mem::transmute(RANGE.load(Ordering::Acquire));
    let ours = MAKING.get() && (min, max) == (0.0, MAX);
    original(out, min, if ours { MAX_BOOSTED } else { max }, value)
}

/// Other places that show a volume end at 200 %.
unsafe extern "C-unwind" fn to_percent(volume: f32) -> f32 {
    let original: Convert = std::mem::transmute(TO_PERCENT.load(Ordering::Acquire));
    match boosted(volume).or_else(|| from_slider(volume)) {
        Some(percent) if MAKING.get() => percent,
        Some(_) => original(MAX),
        None => original(volume),
    }
}

unsafe extern "C-unwind" fn to_volume(percent: f32) -> f32 {
    let original: Convert = std::mem::transmute(TO_VOLUME.load(Ordering::Acquire));
    match percent {
        p if p > REST => FROM_SLIDER + p.min(MAX_BOOSTED).round(),
        p if p > MAX => MAX,
        p => original(p),
    }
}

unsafe extern "C-unwind" fn set_voice(client: *const usize, flag: usize, person: u64, volume: f32) {
    set(Kind::Voice, client, flag, person, volume);
}

unsafe extern "C-unwind" fn set_stream(client: *const usize, flag: usize, person: u64, volume: f32) {
    set(Kind::Stream, client, flag, person, volume);
}

/// Everything that changes a volume comes through here: the slider, other
/// parts of Discord, and apps on this PC. What the original gets, Discord
/// saves on its servers.
unsafe fn set(kind: Kind, client: *const usize, flag: usize, person: u64, volume: f32) {
    let original: Set = std::mem::transmute(SET[kind as usize].load(Ordering::Acquire));
    // Discord takes the same lock right away, so it is free.
    let account = state::Client::of_handle(client).and_then(|c| state::account_id(c));
    let key = account.map(|account| (account, kind, person));
    ours(|| Some(before_set(key, volume)));
    original(client, flag, person, for_discord(volume));
    ours(|| with_boosts(|b| key.map(|key| b.stored(key))));
}

/// Exactly 200 for all numbers of ours; Discord's own stay as they are.
fn for_discord(volume: f32) -> f32 {
    if boosted(volume).or_else(|| from_slider(volume)).is_some() { MAX } else { volume }
}

/// Keeps or forgets the boost.
fn before_set(key: Option<Key>, volume: f32) {
    // An app has read a volume on its way to the engine and gives it back.
    if boosted(volume).is_some() {
        return;
    }
    let percent = from_slider(volume);
    let changed = key.and_then(|key| with_boosts(|b| b.set(key, percent.map(|p| p as u16))));
    if changed == Some(true) {
        save_soon();
    }
}

unsafe extern "C-unwind" fn get_voice(volumes: *const u8, person: u64) -> f32 {
    get(Kind::Voice, volumes, person)
}

unsafe extern "C-unwind" fn get_stream(volumes: *const u8, person: u64) -> f32 {
    get(Kind::Stream, volumes, person)
}

/// Everything that reads a volume comes through here.
unsafe fn get(kind: Kind, volumes: *const u8, person: u64) -> f32 {
    let original: Get = std::mem::transmute(GET[kind as usize].load(Ordering::Acquire));
    let asked = ours(|| with_boosts(|b| b.has(kind, person).then_some(b.clock()))).flatten();
    let volume = original(volumes, person);
    let boost = || {
        let (asked, parts) = (asked?, PARTS.get()?);
        // Without settings everybody has the usual volume.
        if *(volumes.add(parts.known) as *const u32) != 1 {
            return None;
        }
        let account = state::account_in(volumes as usize - parts.volumes)?;
        let (percent, forgotten) = with_boosts(|b| b.check((account, kind, person), volume, asked))?;
        if forgotten {
            save_soon();
        }
        percent.map(|p| stored(p.into()))
    };
    ours(boost).unwrap_or(volume)
}

/// Runs on the thread of Discord's voice code.
unsafe extern "C-unwind" fn run(connection: usize, table: *const usize, command: *mut Command) -> usize {
    let original: Run = std::mem::transmute(RUN.load(Ordering::Acquire));
    let after = PARTS.get().and_then(|parts| Some((parts, ours(|| before_command(parts, connection as _, table, command))?)));
    let result = original(connection, table, command);
    if let Some((parts, (who, sent))) = after {
        send_until_right(parts, connection as _, &who, sent);
    }
    result
}

/// Notes a person's volume or gain. If the gain is ours to send, who it is
/// for, and what the command itself now sends.
unsafe fn before_command(parts: &Parts, connection: *const Connection, table: *const usize, command: *mut Command) -> Option<(Who, Option<f32>)> {
    let kind = (*command).kind;
    if kind != SET_VOLUME && kind != SET_GAIN {
        return None;
    }
    let value = (*command).value;
    // Also for an engine that cannot make anybody louder.
    let percent = boosted(value).filter(|_| kind == SET_VOLUME);
    if percent.is_some() {
        (*command).value = MAX;
    }
    if (*table.add(VOLUME_SLOT), *table.add(GAIN_SLOT)) != (parts.send_volume, parts.send_gain as usize) {
        return None;
    }
    let Command { id, id_len, .. } = *command;
    if id.is_null() || !(1..=MAX_ID).contains(&id_len) {
        return None;
    }
    let id = std::str::from_utf8(std::slice::from_raw_parts(id, id_len)).ok().filter(|id| id.bytes().all(|b| b.is_ascii_digit()))?;
    let who = Who { client: (*connection).client, connection: (*connection).number, id: id.into() };
    let mut people = people();
    if kind == SET_VOLUME {
        // A muted person's volume is 0, and then the gain does not matter.
        let boost = percent.map_or(1.0, |p| p / MAX);
        return people.note(&who, |p| p.boost = boost).then_some((who, None));
    }
    if !(0.0..=1.0).contains(&value) {
        // Not known from Discord. It goes out as it is.
        return None;
    }
    people.note(&who, |p| p.own = value).then(|| {
        let gain = people.gain(&who);
        (*command).value = gain;
        (who, Some(gain))
    })
}

/// Sends the gain, and again if it changed meanwhile: Spatial Audio may have
/// been turned on from another thread.
unsafe fn send_until_right(parts: &Parts, connection: *const Connection, who: &Who, mut sent: Option<f32>) {
    loop {
        let gain = people().gain(who);
        if sent == Some(gain) {
            return;
        }
        (parts.send_gain)(connection, who.id.as_ptr(), who.id.len(), gain);
        sent = Some(gain);
    }
}

/// The options and the gains arrive in the order in which they are sent. So
/// everybody is back at 200 % before Spatial Audio starts.
unsafe extern "C-unwind" fn options(client: *const usize, options: *const u8) -> usize {
    let original: Options = std::mem::transmute(OPTIONS.load(Ordering::Acquire));
    let Some(parts) = PARTS.get() else { return original(client, options) };
    let on = *options.add(parts.is_spatial) != 0;
    if on {
        turn(parts, *client, true);
    }
    let result = original(client, options);
    if !on {
        turn(parts, *client, false);
    }
    result
}

unsafe fn turn(parts: &Parts, client: usize, on: bool) {
    let change = || {
        let mut people = people();
        let before = people.spatial.replace((client, on));
        Some(if before == Some((client, on)) { vec![] } else { people.louder(client) })
    };
    for who in ours(change).unwrap_or_default() {
        // Made anew, so that no connection of Discord's has to be kept.
        let connection = Connection { client, _a: 0, number: who.connection };
        send_until_right(parts, &connection, &who, None);
    }
}

/// Runs our own code; a bug in it must not reach Discord.
fn ours<R>(f: impl FnOnce() -> Option<R>) -> Option<R> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;

    /// The people belong to one test at a time.
    static ONE: Mutex<()> = Mutex::new(());
    static SENT: Mutex<Vec<String>> = Mutex::new(Vec::new());

    unsafe extern "C-unwind" fn send_gain(c: *const Connection, id: *const u8, len: usize, gain: f32) {
        let id = std::str::from_utf8(std::slice::from_raw_parts(id, len)).unwrap();
        SENT.lock().unwrap().push(format!("{:x}/{} {id} {gain}", (*c).client, (*c).number));
    }

    const VOLUME: usize = 0x1234;
    const CLIENT: usize = 0xC1;

    fn parts() -> Parts {
        Parts { send_volume: VOLUME, send_gain, is_spatial: 3, volumes: 0x10, known: 4 }
    }

    fn table() -> [usize; 0x40] {
        let mut t = [0; 0x40];
        t[VOLUME_SLOT] = VOLUME;
        t[GAIN_SLOT] = send_gain as SendGain as usize;
        t
    }

    fn fresh() -> MutexGuard<'static, ()> {
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        *people() = People::default();
        SENT.lock().unwrap().clear();
        one
    }

    fn sent() -> Vec<String> {
        std::mem::take(&mut SENT.lock().unwrap())
    }

    /// Discord runs a command; what it sends itself.
    fn command_with(table: &[usize], number: u32, kind: u64, id: &str, value: f32) -> f32 {
        let connection = Connection { client: CLIENT, _a: 0, number };
        let mut command = Command { kind, _a: 0, id: id.as_ptr(), id_len: id.len(), value };
        unsafe {
            let after = before_command(&parts(), &connection, table.as_ptr(), &mut command);
            if let Some((who, sent)) = after {
                send_until_right(&parts(), &connection, &who, sent);
            }
        }
        command.value
    }

    fn command(kind: u64, id: &str, value: f32) -> f32 {
        command_with(&table(), 1, kind, id, value)
    }

    fn spatial(on: bool) {
        unsafe { turn(&parts(), CLIENT, on) };
    }

    #[test]
    fn every_percent_has_its_own_number_just_below_200() {
        let mut all = Vec::new();
        for percent in 201..=500 {
            let volume = stored(percent as f32);
            assert!(volume < 200.0 && volume > 199.99, "{volume}");
            assert_eq!(boosted(volume), Some(percent as f32));
            all.push(volume.to_bits());
        }
        all.dedup();
        assert_eq!(all.len(), 300);
        assert_eq!(stored(9999.0), stored(500.0));
        // 199.526 is what Discord stores for its own slider's end.
        for other in [0.0, 18.0, 100.0, 199.526, 199.99, 200.0, 200.1, 500.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(boosted(other), None, "{other}");
        }
    }

    #[test]
    fn a_boosted_person_gets_the_rest_as_gain() {
        let _one = fresh();
        spatial(false);
        assert_eq!(command(SET_VOLUME, "42", stored(500.0)), MAX, "the engine gets no number of ours");
        assert_eq!(sent(), ["c1/1 42 2.5"]);
        command(SET_VOLUME, "42", stored(300.0));
        // Sent again each time: the person may have come back.
        command(SET_VOLUME, "42", stored(300.0));
        assert_eq!(sent(), ["c1/1 42 1.5", "c1/1 42 1.5"]);
        command(SET_VOLUME, "42", 80.0);
        assert_eq!(sent(), ["c1/1 42 1"]);
        command(SET_VOLUME, "42", 90.0);
        assert!(sent().is_empty());
        assert!(people().known().is_empty());
    }

    #[test]
    fn everybody_else_stays_as_discord_wants() {
        let _one = fresh();
        spatial(false);
        for value in [0.0, 100.0, 199.526, 200.0] {
            assert_eq!(command(SET_VOLUME, "1", value), value);
        }
        for value in [0.0, 0.4, 1.0, 7.0] {
            assert_eq!(command(SET_GAIN, "1", value), value);
        }
        assert_eq!(command(1 << 63 | 0x14, "1", stored(300.0)), stored(300.0));
        let mut other = table();
        other[GAIN_SLOT] += 1;
        assert_eq!(command_with(&other, 1, SET_VOLUME, "1", stored(300.0)), MAX);
        for id in ["", "12a", "123456789012345678901"] {
            command(SET_VOLUME, id, stored(300.0));
        }
        assert!(sent().is_empty());
    }

    #[test]
    fn discords_own_gain_is_kept() {
        let _one = fresh();
        spatial(false);
        command(SET_GAIN, "42", 0.5);
        command(SET_VOLUME, "42", stored(400.0));
        assert_eq!(sent(), ["c1/1 42 1"], "half of 2");
        assert_eq!(command(SET_GAIN, "42", 0.25), 0.5, "changed on the way, not sent twice");
        assert_eq!(command(SET_GAIN, "42", 1.0), 2.0);
        assert_eq!(command(SET_GAIN, "42", 0.5), 1.0);
        assert!(sent().is_empty());
        command(SET_VOLUME, "42", 100.0);
        assert_eq!(sent(), ["c1/1 42 0.5"]);
    }

    #[test]
    fn nobody_is_louder_while_spatial_audio_is_on_or_unknown() {
        let _one = fresh();
        command(SET_VOLUME, "42", stored(500.0));
        assert_eq!(sent(), ["c1/1 42 1"], "not heard of yet");
        assert!(status().contains("1 louder") && status().contains("not heard of"));
        command_with(&table(), 2, SET_VOLUME, "7", 100.0);
        spatial(false);
        assert_eq!(sent(), ["c1/1 42 2.5"]);
        spatial(false);
        assert!(sent().is_empty(), "nothing new");
        spatial(true);
        assert_eq!(sent(), ["c1/1 42 1"]);
        command(SET_VOLUME, "42", stored(300.0));
        assert_eq!(sent(), ["c1/1 42 1"]);
        assert_eq!(command(SET_GAIN, "42", 0.5), 0.5);
        spatial(false);
        assert_eq!(sent(), ["c1/1 42 0.75"]);
        // What another client says counts only there.
        unsafe { turn(&parts(), 0xC2, false) };
        command(SET_VOLUME, "42", stored(300.0));
        assert_eq!(sent(), ["c1/1 42 0.5"]);
    }

    const ME: u64 = 900_000_000_000_000_001;

    fn no_boosts(test: &str) {
        let home = std::env::temp_dir().join(format!("ruscord-volume-booster-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        *BOOSTS.lock().unwrap_or_else(PoisonError::into_inner) = Some(Boosts::load(&home).unwrap());
    }

    /// Discord's setters, as far as they matter: what they were given.
    static STORED: Mutex<Vec<f32>> = Mutex::new(Vec::new());
    unsafe extern "C-unwind" fn store(_: *const usize, _: usize, _: u64, volume: f32) {
        STORED.lock().unwrap().push(volume);
    }

    unsafe extern "C-unwind" fn same(volume: f32) -> f32 {
        volume
    }

    /// What Discord's setting gets if this volume is set.
    fn setting(kind: Kind, volume: f32) -> f32 {
        SET[kind as usize].store(store as Set as usize, Ordering::Release);
        unsafe { set(kind, std::ptr::null(), 0, 42, volume) };
        STORED.lock().unwrap().pop().unwrap()
    }

    #[test]
    fn discord_never_stores_more_than_200_nor_our_numbers() {
        let _one = fresh();
        no_boosts("stored");
        TO_VOLUME.store(same as Convert as usize, Ordering::Release);
        for kind in [Kind::Voice, Kind::Stream] {
            // Everywhere on the slider, and beyond.
            for step in 0..=40_000 {
                let percent = step as f32 / 40.0;
                let got = setting(kind, unsafe { to_volume(percent) });
                let expected = if percent > MAX { MAX } else { percent };
                assert_eq!(got.to_bits(), expected.to_bits(), "{percent}");
            }
            // Each number that stands for a boost, whoever sets it.
            for percent in 201..=500 {
                assert_eq!(setting(kind, stored(percent as f32)), MAX);
                assert_eq!(setting(kind, FROM_SLIDER + percent as f32), MAX);
            }
            // Anything else is not ours to change.
            for volume in [0.0, 18.0, 100.0, 199.0, 199.526, 199.99, 200.0] {
                assert_eq!(setting(kind, volume).to_bits(), volume.to_bits());
            }
        }
        // Should one get past `set`, Discord itself cuts it to exactly 200.
        assert_eq!(unsafe { to_volume(350.0) }.clamp(0.0, 200.0), MAX);
    }

    #[test]
    fn only_the_slider_makes_a_boost() {
        let _one = fresh();
        no_boosts("slider");
        let key = (ME, Kind::Voice, 42);
        let boost = || with_boosts(|b| b.check(key, MAX, b.clock()).0).unwrap();
        let after = |key: Option<Key>, volume| {
            before_set(key, volume);
            (for_discord(volume), boost())
        };
        assert_eq!(after(Some(key), FROM_SLIDER + 350.0), (MAX, Some(350)));
        assert_eq!(after(Some(key), stored(350.0)), (MAX, Some(350)), "read and given back");
        assert_eq!(after(Some(key), MAX), (MAX, None), "an app says 200");
        before_set(Some(key), FROM_SLIDER + 500.0);
        assert_eq!(after(Some(key), 80.0), (80.0, None));
        assert_eq!(after(Some(key), 350.0), (350.0, None), "Discord cuts what an app asks for");
        assert_eq!(after(None, FROM_SLIDER + 350.0), (MAX, None), "nobody is signed in");
    }

    #[test]
    fn a_boost_that_cannot_be_saved_still_holds() {
        let _one = fresh();
        // A file where the folder should be.
        let home = std::env::temp_dir().join(format!("ruscord-volume-booster-nowhere-{}", std::process::id()));
        let _ = std::fs::remove_file(&home);
        *BOOSTS.lock().unwrap() = Some(Boosts::load(&home).unwrap());
        std::fs::write(&home, "x").unwrap();
        let key = (ME, Kind::Stream, 42);
        before_set(Some(key), FROM_SLIDER + 300.0);
        std::thread::sleep(SAVE_AFTER * 3);
        assert_eq!(with_boosts(|b| b.check(key, MAX, b.clock())), Some((Some(300), false)));
        std::fs::remove_file(&home).unwrap();
    }

    #[test]
    fn all_hooks_work_together() {
        let _one = fresh();
        // Each fake shows what it was given:
        const RAX_RCX: &[u8] = &[0x48, 0x89, 0xC8]; // mov rax,rcx
        const STORE_MAX: &[u8] = &[0xF3, 0x0F, 0x11, 0x11, 0x48, 0x89, 0xC8]; // movss [rcx],xmm2; mov rax,rcx
        const SAME: &[u8] = &[0x90]; // xmm0 stays
        const GIVE: &[u8] = &[0xF3, 0x0F, 0x10, 0x01]; // movss xmm0,[rcx]
        // mov rax,[rcx]; mov rax,[rax]; movss [rax+70h],xmm3: into the state
        const TAKE: &[u8] = &[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x00, 0xF3, 0x0F, 0x11, 0x58, 0x70];
        // First, because the reader of the state is set up only once.
        state::testing::init_fakes();
        let (mut report, base) = image(&[
            ("voice.volume_row", RAX_RCX),
            ("voice.slider_range", STORE_MAX),
            ("voice.to_percent", SAME),
            ("voice.to_volume", SAME),
            ("voice.run_command", RAX_RCX),
            ("voice.spatial_options", RAX_RCX),
            ("voice.send_volume", SAME),
            ("voice.send_gain", SAME),
            ("voice.user_volume", GIVE),
            ("voice.stream_volume", GIVE),
            ("voice.set_user_volume", TAKE),
            ("voice.set_stream_volume", TAKE),
            ("channels.workspace", RAX_RCX),
            ("channels.lock", SAME),
            ("channels.unlock", SAME),
        ]);
        // The state is as in state::testing, with the volumes behind it.
        let constants = [("voice.volumes", 0x50), ("voice.volumes_known", 4), ("channels.client", 0), ("channels.state", 0), ("channels.account_tag", 0), ("channels.account_id", 8)];
        report.constants.extend(constants.map(|(name, value)| (name.to_string(), value)));
        report.constants.insert("voice.is_spatial".into(), 0x1000);
        // Of its own: the person who runs this may use Ruscord.
        let home = std::env::temp_dir().join(format!("ruscord-volume-booster-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert!(start_in(&Host { report: &report, base }, &home).unwrap_err().contains("is_spatial"));
        report.constants.insert("voice.is_spatial".into(), 3);
        start_in(&Host { report: &report, base }, &home).unwrap();
        let at = |n: usize| base + n * 32;
        unsafe {
            let range: Range = std::mem::transmute(at(1));
            let max = |making: bool, min, max| {
                MAKING.set(making);
                let mut got = 0f32;
                range(&mut got as *mut f32 as usize, min, max, 1.0);
                MAKING.set(false);
                got
            };
            assert_eq!([max(false, 0.0, 200.0), max(true, 0.0, 200.0), max(true, 0.0, 100.0), max(true, 1.0, 200.0)], [200.0, 500.0, 100.0, 200.0]);
            let row: Row = std::mem::transmute(at(0));
            assert_eq!(row(5, 0, 0, 0, 0, 0, 0), 5);
            assert!(!MAKING.get());

            let (to_percent, to_volume): (Convert, Convert) = std::mem::transmute((at(2), at(3)));
            for p in [0.0, 100.0, 200.0] {
                assert_eq!((to_percent(p), to_volume(p)), (p, p));
            }
            assert_eq!([to_volume(201.0), to_volume(205.0)], [200.0; 2]);
            assert_eq!(to_percent(to_volume(350.4)), 200.0, "in other places than the row");
            MAKING.set(true);
            assert_eq!([to_percent(to_volume(350.4)), to_percent(to_volume(1e9)), to_percent(200.0)], [350.0, 500.0, 200.0]);

            // From the slider through Discord's setting to the engine.
            #[repr(C)]
            struct State {
                _a: [u64; 8],
                signed_in: u64,
                account: u64,
                volume: f32,
                known: u32,
            }
            no_boosts("together");
            let mut discord = State { _a: [7; 8], signed_in: 0, account: ME, volume: 100.0, known: 1 };
            let volumes = (&raw mut discord.volume) as *const u8;
            let core = &raw mut discord as usize - 0x20;
            let client = &core as *const usize as usize;
            for (get, set) in [(at(8), at(10)), (at(9), at(11))] {
                let (get, set): (Get, Set) = std::mem::transmute((get, set));
                let setting = || (volumes as *const f32).read_volatile();
                set(&client, 0, 42, to_volume(350.0));
                assert_eq!(setting(), 200.0);
                assert_eq!((get(volumes, 42), to_percent(get(volumes, 42))), (stored(350.0), 350.0));
                assert_eq!(get(volumes, 43), 200.0, "somebody else at 200");
                // Changed on the phone, and back.
                (volumes as *mut f32).write_volatile(90.0);
                assert_eq!(get(volumes, 42), 90.0);
                (volumes as *mut f32).write_volatile(200.0);
                assert_eq!(get(volumes, 42), 200.0);
                // Another account, and no settings yet.
                set(&client, 0, 42, to_volume(400.0));
                (&raw mut discord.account).write_volatile(ME + 1);
                assert_eq!(get(volumes, 42), 200.0);
                (&raw mut discord.account).write_volatile(ME);
                (volumes as *mut f32).write_volatile(100.0);
                (&raw mut discord.known).write_volatile(0);
                assert_eq!(get(volumes, 42), 100.0);
                (&raw mut discord.known).write_volatile(1);
                (volumes as *mut f32).write_volatile(200.0);
                assert_eq!(get(volumes, 42), stored(400.0));
            }
            MAKING.set(false);
            assert!(to_volume(f32::NAN).is_nan());

            let options: Options = std::mem::transmute(at(5));
            let client = CLIENT;
            assert_eq!(options(&client, [1, 1, 1, 0].as_ptr()), &client as *const usize as usize);
            assert_eq!(people().spatial, Some((CLIENT, false)));
            options(&client, [0, 0, 0, 1].as_ptr());
            assert_eq!(people().spatial, Some((CLIENT, true)));

            let run: Run = std::mem::transmute(at(4));
            let mut table = [0; 0x40];
            (table[VOLUME_SLOT], table[GAIN_SLOT]) = (at(6), at(7));
            let connection = Connection { client: CLIENT, _a: 0, number: 1 };
            let c = &connection as *const Connection as usize;
            let mut command = Command { kind: SET_VOLUME, _a: 0, id: "42".as_ptr(), id_len: 2, value: stored(400.0) };
            assert_eq!(run(c, table.as_ptr(), &mut command), c);
            assert_eq!(command.value, MAX);
            assert_eq!(people().louder(CLIENT).len(), 1);
        }
    }
}

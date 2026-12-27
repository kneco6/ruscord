//! The players that Windows knows: every program that shows up with the volume
//! keys and in the quick settings. Only for the thread of `players`.
//!
//! Each question goes to another program, which may be gone or hang: nothing
//! here waits for longer than `PATIENCE`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::{Interface, RuntimeType};
use windows::Foundation::{AsyncStatus, IAsyncAction, IAsyncInfo, IAsyncOperation, TimeSpan};
use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapDecoder, BitmapEncoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform, ColorManagementMode, ExifOrientationMode,
};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Player, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Media::{MediaPlaybackAutoRepeatMode as RepeatMode, MediaPlaybackType};
use windows::Storage::Streams::{DataReader, IRandomAccessStream, InMemoryRandomAccessStream};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

use super::players::{Command, May, Repeat, Session, Source, State, Timeline};
use crate::log;
use crate::shared::site_icon::base64;

const PATIENCE: Duration = Duration::from_secs(2);
/// After Windows had no list of players.
const LATER: Duration = Duration::from_secs(10);
/// Bytes and sides of a cover that is looked at, and the sides it then has.
const LARGEST: u64 = 16 << 20;
const WIDEST: u32 = 8192;
const SIDE: u32 = 360;
/// In a millisecond, of a `TimeSpan` and a `DateTime`.
const TICKS: i64 = 10_000;
/// From 1601, where Windows starts, to 1970.
const EPOCH: i64 = 11_644_473_600_000 * TICKS;

pub struct Windows {
    manager: Option<Manager>,
    failed: Option<Instant>,
    players: Vec<Player>,
    /// The last cover, by its bytes.
    cover: Option<(u64, Option<Arc<str>>)>,
}

impl Windows {
    pub fn new() -> Windows {
        // SAFETY: the thread is ours, and it uses COM until its end.
        if let Err(e) = unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            log::append(&format!("MusicControls: no COM: {}", e.code()));
        }
        Windows { manager: None, failed: None, players: Vec::new(), cover: None }
    }

    fn manager(&mut self) -> Option<&Manager> {
        if self.manager.is_none() && self.failed.is_none_or(|at| at.elapsed() > LATER) {
            self.manager = Manager::RequestAsync().ok().and_then(wait);
            if self.manager.is_none() && self.failed.replace(Instant::now()).is_none() {
                log::append("MusicControls: Windows gives no list of players");
            }
        }
        self.manager.as_ref()
    }
}

/// Like the crate's own `get`, which would wait forever.
fn wait<T: RuntimeType + 'static>(asked: IAsyncOperation<T>) -> Option<T> {
    finished(&asked.cast().ok()?).then(|| asked.GetResults().ok()).flatten()
}

fn wait_for(asked: IAsyncAction) -> Option<()> {
    finished(&asked.cast().ok()?).then(|| asked.GetResults().ok()).flatten()
}

fn finished(asked: &IAsyncInfo) -> bool {
    let start = Instant::now();
    loop {
        match asked.Status() {
            Ok(AsyncStatus::Started) if start.elapsed() < PATIENCE => std::thread::sleep(Duration::from_millis(3)),
            Ok(AsyncStatus::Completed) => return true,
            _ => {
                let _ = asked.Cancel();
                return false;
            }
        }
    }
}

fn millis(span: TimeSpan) -> u64 {
    (span.Duration / TICKS).max(0) as u64
}

/// `None` if one of the first questions has no answer: then it is just closing.
fn session(player: &Player) -> Option<Session> {
    let info = player.GetPlaybackInfo().ok()?;
    let controls = info.Controls().ok()?;
    let state = match info.PlaybackStatus().ok()? {
        Status::Playing => State::Playing,
        Status::Changing => State::Changing,
        Status::Closed => State::Closed,
        _ => State::Paused,
    };
    let may = |answer: windows::core::Result<bool>| answer.unwrap_or(false);
    let repeat = match info.AutoRepeatMode().and_then(|mode| mode.Value()) {
        Ok(RepeatMode::Track) => Repeat::One,
        Ok(RepeatMode::List) => Repeat::All,
        _ => Repeat::Off,
    };
    Some(Session {
        app: player.SourceAppUserModelId().ok()?.to_string_lossy(),
        state,
        music: info.PlaybackType().and_then(|kind| kind.Value()).is_ok_and(|kind| kind == MediaPlaybackType::Music),
        may: May {
            toggle: may(controls.IsPlayPauseToggleEnabled()),
            play: may(controls.IsPlayEnabled()),
            pause: may(controls.IsPauseEnabled()),
            next: may(controls.IsNextEnabled()),
            previous: may(controls.IsPreviousEnabled()),
            seek: may(controls.IsPlaybackPositionEnabled()),
            shuffle: may(controls.IsShuffleEnabled()),
            repeat: may(controls.IsRepeatEnabled()),
        },
        shuffle: may(info.IsShuffleActive().and_then(|on| on.Value())),
        repeat,
        rate: info.PlaybackRate().and_then(|rate| rate.Value()).unwrap_or(1.0),
        timeline: timeline(player),
    })
}

fn timeline(player: &Player) -> Option<Timeline> {
    let line = player.GetTimelineProperties().ok()?;
    let told = line.LastUpdatedTime().ok()?.UniversalTime;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis() as i64 * TICKS + EPOCH;
    Some(Timeline {
        start: millis(line.StartTime().ok()?),
        end: millis(line.EndTime().ok()?),
        position: millis(line.Position().ok()?),
        age: u64::try_from(now.checked_sub(told)? / TICKS).ok().filter(|_| told > 0),
        told,
    })
}

impl Source for Windows {
    fn sessions(&mut self) -> Option<Vec<Session>> {
        let list = match self.manager()?.GetSessions() {
            Ok(list) => list,
            Err(_) => {
                // Its service has started anew.
                self.manager = None;
                return None;
            }
        };
        let players = (0..list.Size().ok()?).filter_map(|n| list.GetAt(n).ok());
        let (players, sessions) = players.filter_map(|player| session(&player).map(|session| (player, session))).unzip();
        self.players = players;
        Some(sessions)
    }

    fn song(&mut self, which: usize) -> Option<[String; 3]> {
        let song = wait(self.players.get(which)?.TryGetMediaPropertiesAsync().ok()?)?;
        let text = |text: windows::core::Result<windows::core::HSTRING>| text.map(|t| t.to_string_lossy()).unwrap_or_default();
        let artist = Some(text(song.Artist())).filter(|a| !a.trim().is_empty()).unwrap_or_else(|| text(song.AlbumArtist()));
        Some([text(song.Title()), artist, text(song.AlbumTitle())])
    }

    fn cover(&mut self, which: usize) -> Option<Arc<str>> {
        let song = wait(self.players.get(which)?.TryGetMediaPropertiesAsync().ok()?)?;
        let stream = wait(song.Thumbnail().ok()?.OpenReadAsync().ok()?)?;
        let stream: IRandomAccessStream = stream.cast().ok()?;
        let bytes = read(&stream)?;
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        let hash = hasher.finish();
        if let Some((_, known)) = self.cover.as_ref().filter(|c| c.0 == hash) {
            return known.clone();
        }
        let picture = shrink(&stream).map(|jpeg| format!("data:image/jpeg;base64,{}", base64(&jpeg)).into());
        self.cover = Some((hash, picture.clone()));
        picture
    }

    fn send(&mut self, which: usize, state: State, may: May, command: Command) -> bool {
        let Some(player) = self.players.get(which) else { return false };
        let asked = match command {
            // Some say that they can't play while they do, and still can toggle.
            Command::PlayPause if may.toggle => player.TryTogglePlayPauseAsync(),
            Command::PlayPause if state == State::Playing => player.TryPauseAsync(),
            Command::PlayPause => player.TryPlayAsync(),
            Command::Next => player.TrySkipNextAsync(),
            Command::Previous => player.TrySkipPreviousAsync(),
            Command::Seek(to) => {
                let start = timeline(player).map_or(0, |line| line.start);
                player.TryChangePlaybackPositionAsync((start + to) as i64 * TICKS)
            }
            Command::Shuffle(on) => player.TryChangeShuffleActiveAsync(on),
            Command::Repeat(repeat) => player.TryChangeAutoRepeatModeAsync(match repeat {
                Repeat::Off => RepeatMode::None,
                Repeat::One => RepeatMode::Track,
                Repeat::All => RepeatMode::List,
            }),
        };
        asked.ok().and_then(wait).unwrap_or(false)
    }
}

/// All of a stream from its start.
fn read(stream: &IRandomAccessStream) -> Option<Vec<u8>> {
    let size = stream.Size().ok().filter(|size| (1..=LARGEST).contains(size))? as u32;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    let got = wait(reader.LoadAsync(size).ok()?.cast::<IAsyncOperation<u32>>().ok()?)?;
    let mut bytes = vec![0; got.min(size) as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes).filter(|bytes| !bytes.is_empty())
}

/// Windows reads the picture, whatever it is, and writes a small JPEG. So
/// nothing that another program made ever gets to Discord's own readers.
fn shrink(stream: &IRandomAccessStream) -> Option<Vec<u8>> {
    let decoder = wait(BitmapDecoder::CreateAsync(stream).ok()?)?;
    let (width, height) = (decoder.PixelWidth().ok()?, decoder.PixelHeight().ok()?);
    if !(1..=WIDEST).contains(&width) || !(1..=WIDEST).contains(&height) {
        return None;
    }
    let shorter = width.min(height);
    let to = |side: u32| if shorter > SIDE { (u64::from(side) * u64::from(SIDE) / u64::from(shorter)) as u32 } else { side };
    let (width, height) = (to(width), to(height));
    let change = BitmapTransform::new().ok()?;
    change.SetScaledWidth(width).ok()?;
    change.SetScaledHeight(height).ok()?;
    change.SetInterpolationMode(BitmapInterpolationMode::Fant).ok()?;
    let pixels = decoder.GetPixelDataTransformedAsync(
        BitmapPixelFormat::Bgra8,
        BitmapAlphaMode::Ignore,
        &change,
        ExifOrientationMode::IgnoreExifOrientation,
        ColorManagementMode::DoNotColorManage,
    );
    let pixels = wait(pixels.ok()?)?.DetachPixelData().ok()?;
    let out = InMemoryRandomAccessStream::new().ok()?;
    let encoder = wait(BitmapEncoder::CreateAsync(BitmapEncoder::JpegEncoderId().ok()?, &out).ok()?)?;
    encoder.SetPixelData(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Ignore, width, height, 96.0, 96.0, &pixels).ok()?;
    wait_for(encoder.FlushAsync().ok()?)?;
    read(&out.cast().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2 x 1 pixels as a BMP.
    fn picture() -> Vec<u8> {
        let mut b = b"BM".to_vec();
        for word in [62u32, 0, 54, 40, 2, 1, 0x0018_0001, 0, 8, 2835, 2835, 0, 0] {
            b.extend(word.to_le_bytes());
        }
        b.extend([0, 0, 255, 0, 0, 255, 0, 0]);
        b
    }

    fn stream(bytes: &[u8]) -> IRandomAccessStream {
        let stream = InMemoryRandomAccessStream::new().unwrap();
        let writer = windows::Storage::Streams::DataWriter::CreateDataWriter(&stream.GetOutputStreamAt(0).unwrap()).unwrap();
        writer.WriteBytes(bytes).unwrap();
        wait(writer.StoreAsync().unwrap().cast::<IAsyncOperation<u32>>().unwrap()).unwrap();
        stream.cast().unwrap()
    }

    #[test]
    fn a_cover_becomes_a_small_jpeg_and_rubbish_becomes_nothing() {
        Windows::new();
        let from = stream(&picture());
        assert_eq!(read(&from).unwrap(), picture());
        let jpeg = shrink(&from).unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8, 0xFF]), "{:?}", &jpeg[..4]);
        assert!(shrink(&stream(b"not a picture at all")).is_none());
        assert!(read(&stream(b"")).is_none());
    }

    /// Only looks, and says nothing of what it finds. There may be no player.
    #[test]
    fn windows_answers() {
        let mut windows = Windows::new();
        let Some(sessions) = windows.sessions() else { return eprintln!("no list of players on this PC") };
        for (n, session) in sessions.iter().enumerate() {
            let song = windows.song(n);
            let cover = windows.cover(n);
            eprintln!(
                "player {n}: {:?}, {:?}, music {}, title {}, album {}, cover of {:?} bytes, timeline {}",
                session.state,
                session.may,
                session.music,
                song.as_ref().is_some_and(|s| !s[0].is_empty()),
                song.as_ref().is_some_and(|s| !s[2].is_empty()),
                cover.as_ref().map(|c| c.len()),
                session.timeline.is_some_and(|line| line.end > line.start),
            );
            assert!(cover.is_none_or(|c| c.starts_with("data:image/jpeg;base64,/9j/")));
        }
        assert!(windows.song(sessions.len()).is_none());
    }
}

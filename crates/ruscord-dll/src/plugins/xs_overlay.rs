//! XSOverlay: Discord's Windows notifications, also inside VR.
//!
//! The hook only copies title and text. A thread of ours hands them to
//! XSOverlay through its WebSocket interface, on this PC only:
//! https://xsoverlay.vercel.app/Developer/websocket-api/overview

use std::io::{Error, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::json;

use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;

pub const XS_OVERLAY: Plugin = Plugin {
    id: "xs-overlay",
    name: "XSOverlay",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/xsOverlay", &["nyako"]),
    description: "Shows Discord's Windows notifications in VR. While XSOverlay runs on this PC, it gets their title and the start of their text.",
    needs: &["presence.notify"],
    notice: None,
    options: &[],
    start,
    status: None,
};

/// XSOverlay's own port. Never anything but this PC.
const XSOVERLAY: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 42070);
/// For each step of talking to XSOverlay.
const PATIENCE: Duration = Duration::from_secs(1);
/// How many may wait, and for how long. Later ones are left out.
const WAITING: usize = 8;
const TOO_OLD: Duration = Duration::from_secs(5);
/// Seconds that XSOverlay shows one.
const SHOWN: f32 = 5.0;
/// Characters that are passed on.
const TITLE_MAX: usize = 80;
const TEXT_MAX: usize = 200;

/// Posts a notification, its second parameter, and takes it apart. Some
/// callers leave the fourth unset, so all are passed on as they are.
type Notify = unsafe extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> usize;

struct Notice {
    title: String,
    text: String,
    at: Instant,
}

struct Passing {
    /// Where Discord's notification has them.
    title: usize,
    text: usize,
    queue: SyncSender<Notice>,
}

static PASSING: OnceLock<Passing> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

fn start(host: &Host) -> Result<(), String> {
    start_with(host, XSOVERLAY)
}

fn start_with(host: &Host, to: SocketAddr) -> Result<(), String> {
    let at = |name: &str| match host.constant(name)? {
        at if at % 8 == 0 && at < 0x1000 => Ok(at as usize),
        at => Err(format!("{name} is not plausible: {at:#x}")),
    };
    let (title, text) = (at("presence.notice_title")?, at("presence.notice_text")?);
    host.get("presence.notify")?;
    let (queue, waiting) = sync_channel(WAITING);
    std::thread::Builder::new().spawn(move || pass_on(waiting, to)).map_err(|e| format!("no thread: {e}"))?;
    PASSING.set(Passing { title, text, queue }).map_err(|_| "it was started twice")?;
    // SAFETY: plugins start before Discord's own code. The hook stays in.
    unsafe { host.hook("presence.notify", notify as Notify as usize, &ORIGINAL) }.map(|_| ())
}

unsafe extern "C-unwind" fn notify(cx: usize, notice: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize) -> usize {
    let original: Notify = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    let _ = catch_unwind(AssertUnwindSafe(|| offer(notice)));
    original(cx, notice, a3, a4, a5, a6, a7, a8)
}

/// Copies the texts and leaves the rest to our thread. Never waits.
unsafe fn offer(notice: usize) {
    let Some(p) = PASSING.get().filter(|_| notice != 0) else { return };
    let read = |at: usize, max: usize| read_text((notice + at) as *const u8, max).map(|t| plain(&t, max));
    let (Some(title), Some(text)) = (read(p.title, TITLE_MAX), read(p.text, TEXT_MAX)) else { return };
    if !(title.is_empty() && text.is_empty()) {
        // If too many wait already, this one is left out.
        let _ = p.queue.try_send(Notice { title, text, at: Instant::now() });
    }
}

/// The first characters of one of Discord's strings, at least `max + 1` if it
/// has that many. `None` if it isn't one.
unsafe fn read_text(at: *const u8, max: usize) -> Option<String> {
    let word = |n: usize| (at.add(n * 8) as *const usize).read();
    let (start, len) = match *at {
        // Up to 23 bytes are in the string itself.
        len @ 0..=0x17 => (at as usize + 1, len as usize),
        // Text that is never freed, and shared text behind its two counts.
        0x18 => (word(1), word(2)),
        0x19 if word(1) != 0 => (word(1) + 16, word(2)),
        _ => return None,
    };
    if start == 0 || len > 1 << 20 {
        return None;
    }
    // No character is longer than four bytes. One that is cut here is one
    // that `plain` leaves out.
    let bytes = std::slice::from_raw_parts(start as *const u8, len.min((max + 2) * 4));
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// `text` in one line, with at most `max` characters, and without what
/// XSOverlay would take for formatting such as `<size=99>`.
fn plain(text: &str, max: usize) -> String {
    let line: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let line = line.trim();
    let mut out: String = line.chars().take(max).collect();
    if line.chars().nth(max).is_some() {
        out.pop();
        out.push('\u{2026}');
    }
    let mut next = out.chars().skip(1).collect::<Vec<_>>().into_iter();
    out.chars()
        .map(|c| match (c, next.next()) {
            ('<', Some(n)) if n.is_ascii_alphabetic() || matches!(n, '/' | '#') => '\u{2039}',
            _ => c,
        })
        .collect()
}

fn pass_on(waiting: Receiver<Notice>, to: SocketAddr) {
    let mut told = false;
    for notice in waiting {
        if notice.at.elapsed() > TOO_OLD {
            continue;
        }
        let sent = send(to, &message(&notice));
        // Usually XSOverlay just isn't running. The log never gets the text.
        if !told && sent.is_ok() {
            told = true;
            log::append("plugin xs-overlay: XSOverlay took the first notification");
        }
    }
}

fn message(notice: &Notice) -> String {
    let data = json!({ "title": notice.title, "content": notice.text, "timeout": SHOWN, "sourceApp": "Ruscord" });
    json!({ "sender": "Ruscord", "target": "xsoverlay", "command": "SendNotification", "jsonData": data.to_string(), "rawData": "" }).to_string()
}

/// The example key of the WebSocket standard (RFC 6455, 1.3), and the answer
/// that shows the other side is a WebSocket server. A new key each time would
/// only matter with a cache in between.
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
const TEXT: u8 = 0x81;
const CLOSE: u8 = 0x88;

/// Sends one message to the WebSocket server at `to`, if there is one.
fn send(to: SocketAddr, message: &str) -> std::io::Result<()> {
    let mut stream = TcpStream::connect_timeout(&to, PATIENCE)?;
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let port = to.port();
    let hello = format!(
        "GET /?client=Ruscord HTTP/1.1\r\nHost: localhost:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(hello.as_bytes())?;
    if !accepted(&read_head(&mut stream)?) {
        return Err(Error::new(ErrorKind::InvalidData, "not a WebSocket server"));
    }
    stream.write_all(&frame(TEXT, message.as_bytes())?)?;
    stream.write_all(&frame(CLOSE, &1000u16.to_be_bytes())?)?;
    // Hanging up with something unread could take the message back.
    let until = Instant::now() + PATIENCE;
    let mut rest = [0; 1024];
    while Instant::now() < until && matches!(stream.read(&mut rest), Ok(n) if n > 0) {}
    Ok(())
}

/// Everything up to the empty line, byte by byte so that nothing after it is
/// lost.
fn read_head(stream: &mut TcpStream) -> std::io::Result<String> {
    let until = Instant::now() + PATIENCE;
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 4096 || Instant::now() > until {
            return Err(ErrorKind::InvalidData.into());
        }
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

fn accepted(head: &str) -> bool {
    let mut lines = head.lines();
    let switches = lines.next().is_some_and(|l| l.starts_with("HTTP/1.1 101"));
    let accept = lines.filter_map(|l| l.split_once(':')).find(|(name, _)| name.eq_ignore_ascii_case("Sec-WebSocket-Accept"));
    switches && accept.is_some_and(|(_, value)| value.trim() == ACCEPT)
}

/// One whole WebSocket frame. The standard wants what a client sends masked;
/// here the mask hides nothing, so it is always the same.
fn frame(kind: u8, payload: &[u8]) -> std::io::Result<Vec<u8>> {
    const MASK: [u8; 4] = [0x52, 0x75, 0x73, 0x63];
    let len = u16::try_from(payload.len()).map_err(|_| Error::from(ErrorKind::InvalidInput))?;
    let mut out = vec![kind];
    match len {
        0..=125 => out.push(0x80 | len as u8),
        _ => {
            out.push(0x80 | 126);
            out.extend(len.to_be_bytes());
        }
    }
    out.extend(MASK);
    out.extend(payload.iter().zip(MASK.iter().cycle()).map(|(b, m)| b ^ m));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use serde_json::Value;
    use std::cell::Cell;
    use std::net::TcpListener;
    use std::sync::Arc;

    fn listen() -> (TcpListener, SocketAddr) {
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let at = server.local_addr().unwrap();
        (server, at)
    }

    const GOOD: &str = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";

    /// Takes one connection: what it asked for, and all bytes after `answer`.
    fn serve(server: &TcpListener, answer: &str) -> (String, Vec<u8>) {
        let (mut stream, from) = server.accept().unwrap();
        assert!(from.ip().is_loopback());
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let asked = read_head(&mut stream).unwrap();
        stream.write_all(answer.as_bytes()).unwrap();
        // As a server that hangs up when it is told to, or when it said no.
        let mut got = Vec::new();
        let mut byte = [0];
        while !got.ends_with(&frame(CLOSE, &[3, 0xE8]).unwrap()) && stream.read(&mut byte).is_ok_and(|n| n > 0) {
            got.push(byte[0]);
        }
        (asked, got)
    }

    /// The text of the first frame, read by the standard, not by our writer.
    fn unframe(got: &[u8]) -> String {
        assert_eq!(got[0], 0x81);
        assert_ne!(got[1] & 0x80, 0, "masked");
        let (len, at) = match got[1] & 0x7F {
            126 => (u16::from_be_bytes([got[2], got[3]]) as usize, 4),
            len => (len as usize, 2),
        };
        let text = got[at + 4..at + 4 + len].iter().enumerate().map(|(n, b)| b ^ got[at + n % 4]).collect();
        String::from_utf8(text).unwrap()
    }

    #[test]
    fn frames_are_as_the_standard_says() {
        for len in [0, 1, 125, 126, 65535] {
            let text = "x".repeat(len);
            assert_eq!(unframe(&frame(TEXT, text.as_bytes()).unwrap()), text);
        }
        assert!(frame(TEXT, &[0; 65536]).is_err());
    }

    #[test]
    fn nothing_is_sent_to_who_does_not_answer_as_xsoverlay_would() {
        for answer in [
            "HTTP/1.1 200 OK\r\n\r\n".to_string(),
            GOOD.replace("101", "400"),
            GOOD.replace("s3p", "S3p"),
            GOOD.replace("sec-websocket-accept", "x"),
        ] {
            let (server, at) = listen();
            let other = std::thread::spawn(move || serve(&server, &answer));
            assert!(send(at, "secret").is_err());
            assert_eq!(other.join().unwrap().1, b"");
        }
        // Says nothing at all: given up soon.
        let (_server, at) = listen();
        let t = Instant::now();
        assert!(send(at, "secret").is_err());
        assert!(t.elapsed() < Duration::from_secs(3));
        // Nobody is there.
        let (server, at) = listen();
        drop(server);
        assert!(send(at, "secret").is_err());
    }

    #[test]
    fn texts_are_shortened_and_not_formatted() {
        assert_eq!(plain(" two\r\nlines ", 20), "two  lines");
        assert_eq!(plain("12345", 5), "12345");
        assert_eq!(plain("123456", 5), "1234\u{2026}");
        assert_eq!(plain("\u{1F600}\u{1F600}\u{1F600}", 2), "\u{1F600}\u{2026}");
        assert_eq!(plain("<size=99>I <3 you</size> <#f00> 1 < 2 <", 99), "\u{2039}size=99>I <3 you\u{2039}/size> \u{2039}#f00> 1 < 2 <");
        assert_eq!(plain("", 5), "");
    }

    /// Discord's string, in each of its forms.
    fn text(tag: u8, start: usize, len: usize) -> [u8; 24] {
        let mut s = [0; 24];
        s[0] = tag;
        s[8..16].copy_from_slice(&start.to_le_bytes());
        s[16..].copy_from_slice(&len.to_le_bytes());
        s
    }

    fn inline(content: &str) -> [u8; 24] {
        let mut s = [0xEE; 24];
        s[0] = content.len() as u8;
        s[1..=content.len()].copy_from_slice(content.as_bytes());
        s
    }

    #[repr(align(8))]
    struct Aligned<const N: usize>([u8; N]);

    #[test]
    fn reads_every_form_of_string() {
        let read = |s: [u8; 24], max| unsafe { read_text(Aligned(s).0.as_ptr(), max) };
        assert_eq!(read(inline(""), 9).as_deref(), Some(""));
        assert_eq!(read(inline("exactly 23 bytes long.."), 99).as_deref(), Some("exactly 23 bytes long.."));
        let long = "\u{1F600}".repeat(300);
        assert_eq!(read(text(0x18, long.as_ptr() as usize, long.len()), 999), Some(long.clone()));
        let shared: Arc<str> = long.as_str().into();
        let counts = shared.as_ptr() as usize - 16;
        assert_eq!(read(text(0x19, counts, long.len()), 999), Some(long.clone()));
        // Enough of it to tell that there is more.
        let start = read(text(0x18, long.as_ptr() as usize + 1, long.len() - 1), 10).unwrap();
        assert!((11..20).contains(&start.chars().count()), "{start}");
        for bad in [text(0xFF, 8, 1), text(0x1A, 8, 1), text(0x18, 0, 5), text(0x19, 0, 5), text(0x18, 8, usize::MAX)] {
            assert_eq!(read(bad, 9), None);
        }
    }

    thread_local!(static SEEN: Cell<[usize; 8]> = const { Cell::new([0; 8]) });

    /// Discord takes the notification apart.
    #[rustfmt::skip]
    unsafe extern "C-unwind" fn discord(a: usize, notice: usize, c: usize, d: usize, e: usize, f: usize, g: usize, h: usize) -> usize {
        SEEN.set([a, notice, c, d, e, f, g, h]);
        if notice != 0 {
            (notice as *mut [u8; 0x188]).write([0xDD; 0x188]);
        }
        77
    }

    #[test]
    fn notifications_reach_xsoverlay_and_windows() {
        let code = [&[0x48, 0xB8][..], &(discord as Notify as usize).to_le_bytes(), &[0x0F, 0x1F, 0x40, 0, 0xFF, 0xE0]].concat();
        let (mut report, base) = image(&[("presence.notify", &code)]);
        let post = |title: [u8; 24], text: [u8; 24]| {
            let mut notice = Aligned([0xAA; 0x188]);
            notice.0[0x98..0xB0].copy_from_slice(&title);
            notice.0[0xB0..0xC8].copy_from_slice(&text);
            let args = [1, notice.0.as_mut_ptr() as usize, 0, 0xDEAD, 5, 6, 7, 8];
            let [a, b, c, d, e, f, g, h] = args;
            let posted: Notify = unsafe { std::mem::transmute(base) };
            assert_eq!(unsafe { posted(a, b, c, d, e, f, g, h) }, 77);
            assert_eq!(SEEN.get(), args);
        };

        let (server, at) = listen();
        for (title, text, why) in [(None, None, "not found"), (Some(0x98), None, "not found"), (Some(0x9C), Some(0xB0), "plausible"), (Some(0x98), Some(0x1000), "plausible")] {
            report.constants.clear();
            for (name, value) in [("presence.notice_title", title), ("presence.notice_text", text)] {
                report.constants.extend(value.map(|v| (name.to_string(), v)));
            }
            let e = start_with(&Host { report: &report, base }, at).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
        post(inline("not"), inline("hooked"));

        report.constants.insert("presence.notice_text".into(), 0xB0);
        start_with(&Host { report: &report, base }, at).unwrap();
        // None of these has anything to show.
        post(inline(""), inline(""));
        post(inline("no text"), text(0xFF, 0, 0));
        let posted: Notify = unsafe { std::mem::transmute(base) };
        assert_eq!(unsafe { posted(1, 0, 0, 0, 0, 0, 0, 0) }, 77);

        let long = format!("\"{}\"", "b".repeat(500));
        post(inline("Ann (#general)"), text(0x18, long.as_ptr() as usize, long.len()));
        let (asked, got) = serve(&server, GOOD);
        assert!(asked.starts_with("GET /?client=Ruscord HTTP/1.1\r\n"), "{asked}");
        let sent: Value = serde_json::from_str(&unframe(&got)).unwrap();
        assert_eq!((&sent["target"], &sent["command"]), (&json!("xsoverlay"), &json!("SendNotification")));
        let data: Value = serde_json::from_str(sent["jsonData"].as_str().unwrap()).unwrap();
        let want = format!("\"{}\u{2026}", "b".repeat(TEXT_MAX - 2));
        assert_eq!(data, json!({ "title": "Ann (#general)", "content": want, "timeout": 5.0, "sourceApp": "Ruscord" }));

        // XSOverlay hangs: Discord goes on at once, and what is too much is
        // left out.
        let t = Instant::now();
        for _ in 0..100 {
            post(inline("again"), inline("and again"));
        }
        assert!(t.elapsed() < Duration::from_millis(500), "{:?}", t.elapsed());
    }

    #[test]
    fn old_notifications_are_left_out() {
        let (server, at) = listen();
        let (queue, waiting) = sync_channel(2);
        let notice = |title: &str, at| Notice { title: title.into(), text: String::new(), at };
        queue.send(notice("old", Instant::now() - TOO_OLD - PATIENCE)).unwrap();
        queue.send(notice("new", Instant::now())).unwrap();
        drop(queue);
        let thread = std::thread::spawn(move || pass_on(waiting, at));
        assert!(unframe(&serve(&server, GOOD).1).contains("new"));
        thread.join().unwrap();
    }

    #[test]
    fn it_only_ever_talks_to_this_pc() {
        assert_eq!(XSOVERLAY.to_string(), "127.0.0.1:42070");
    }
}

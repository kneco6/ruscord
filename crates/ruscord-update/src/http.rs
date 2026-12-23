//! Downloads through WinHTTP: HTTPS only, from GitHub only, with an end to
//! the bytes and to the time. Sends nothing about the person.

use std::ffi::c_void;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Networking::WinHttp::*;

use crate::error::Error;

/// Where GitHub serves releases from; the files come from a subdomain of the
/// last one. A redirect to anywhere else is not followed.
const HOSTS: &[&str] = &["api.github.com", "github.com"];
const FILE_HOSTS: &str = ".githubusercontent.com";

const REDIRECTS: u32 = 5;
/// The longest silence.
const SILENCE: Duration = Duration::from_secs(20);

#[derive(Debug, PartialEq)]
struct Url<'a> {
    host: &'a str,
    /// With the leading slash, and the query.
    path: &'a str,
}

impl Url<'_> {
    fn parse(url: &str) -> Result<Url<'_>, Error> {
        let bad = || Error::Connection(format!("{url:?} is not a GitHub address"));
        let rest = url.strip_prefix("https://").ok_or_else(bad)?;
        let (host, path) = rest.split_at(rest.find('/').ok_or_else(bad)?);
        // No port, no user name, nothing that another parser would read otherwise.
        let plain = host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'));
        let files = host.strip_suffix(FILE_HOSTS).is_some_and(|h| !h.is_empty());
        if plain && (files || HOSTS.contains(&host)) && path.bytes().all(|b| b.is_ascii_graphic()) {
            Ok(Url { host, path })
        } else {
            Err(bad())
        }
    }
}

pub struct Http {
    /// The port of the test server, which then gets everything, unencrypted.
    #[cfg(test)]
    local: Option<u16>,
    #[cfg(test)]
    local_secure: bool,
    session: Handle,
}

/// Closed when dropped.
struct Handle(*mut c_void);

impl Handle {
    fn new(what: &str, h: *mut c_void) -> Result<Handle, Error> {
        match h.is_null() {
            true => Err(failed(what)),
            false => Ok(Handle(h)),
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn failed(what: &str) -> Error {
    Error::Connection(format!("{what}: {}", std::io::Error::last_os_error()))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// What one download may cost.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub bytes: u64,
    pub time: Duration,
}

impl Http {
    pub fn new() -> Result<Http, Error> {
        let agent = wide("Ruscord");
        let open = unsafe { WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0) };
        let session = Handle::new("WinHttpOpen", open)?;
        // Only the session takes this. An older Windows 10 doesn't know TLS 1.3.
        let tls = |protocols| unsafe { option(&session, WINHTTP_OPTION_SECURE_PROTOCOLS, protocols) };
        tls(WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3).or_else(|_| tls(WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2))?;
        Ok(Http {
            #[cfg(test)]
            local: None,
            #[cfg(test)]
            local_secure: false,
            session,
        })
    }

    #[cfg(test)]
    pub fn local(port: u16) -> Http {
        Http { local: Some(port), ..Http::new().unwrap() }
    }

    /// Gives the body to `out`, piece by piece. More than `limits.bytes` is an
    /// error, and `out` never gets them.
    pub fn get(&self, url: &str, limits: Limits, out: &mut dyn FnMut(&[u8]) -> Result<(), Error>) -> Result<(), Error> {
        let end = Instant::now() + limits.time;
        let mut url = url.to_owned();
        for _ in 0..=REDIRECTS {
            match self.one(&url, limits.bytes, end, out)? {
                Some(next) => url = next,
                None => return Ok(()),
            }
        }
        Err(Error::Connection("too many redirects".into()))
    }

    /// One request. `Some` is where the answer redirects to.
    fn one(&self, url: &str, max: u64, end: Instant, out: &mut dyn FnMut(&[u8]) -> Result<(), Error>) -> Result<Option<String>, Error> {
        let u = Url::parse(url)?;
        let target = (u.host.to_owned(), 443, u.path.to_owned(), WINHTTP_FLAG_SECURE);
        #[cfg(test)]
        let target = match self.local {
            Some(port) => ("127.0.0.1".into(), port, format!("/{}{}", u.host, u.path), if self.local_secure { WINHTTP_FLAG_SECURE } else { 0 }),
            None => target,
        };
        let (host, port, path, secure) = target;
        let (host, path, verb) = (wide(&host), wide(&path), wide("GET"));
        let null = std::ptr::null();
        unsafe {
            let connection = Handle::new("WinHttpConnect", WinHttpConnect(self.session.0, host.as_ptr(), port, 0))?;
            let flags = secure | WINHTTP_FLAG_REFRESH;
            let open = WinHttpOpenRequest(connection.0, verb.as_ptr(), path.as_ptr(), null, null, std::ptr::null(), flags);
            let r = Handle::new("WinHttpOpenRequest", open)?;
            end_at(r, end, |r| self.answer(r, max, end, out))
        }
    }

    unsafe fn answer(&self, r: &Handle, max: u64, end: Instant, out: &mut dyn FnMut(&[u8]) -> Result<(), Error>) -> Result<Option<String>, Error> {
        // We check redirects ourselves. No sign-in: Windows would offer
        // the person's account to a server that asks.
        option(r, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION)?;
        wait(r, end)?;
        ok("sending", WinHttpSendRequest(r.0, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0))?;
        ok("waiting for the answer", WinHttpReceiveResponse(r.0, std::ptr::null_mut()))?;

        let (mut status, mut size) = (0u32, 4u32);
        let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        ok("status", WinHttpQueryHeaders(r.0, what, std::ptr::null(), (&raw mut status).cast(), &mut size, std::ptr::null_mut()))?;
        match status {
            200 => {}
            301 | 302 | 303 | 307 | 308 => {
                let mut buf = vec![0u16; 4096];
                let mut size = (buf.len() * 2) as u32;
                ok("redirect", WinHttpQueryHeaders(r.0, WINHTTP_QUERY_LOCATION, std::ptr::null(), buf.as_mut_ptr().cast(), &mut size, std::ptr::null_mut()))?;
                return Ok(Some(String::from_utf16_lossy(&buf[..size as usize / 2])));
            }
            s => return Err(Error::Connection(format!("status {s}"))),
        }

        // Without a length, only the connection says where the body ends.
        let (mut length, mut size) = (0u64, 8u32);
        let what = WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64;
        let known = WinHttpQueryHeaders(r.0, what, std::ptr::null(), (&raw mut length).cast(), &mut size, std::ptr::null_mut()) != 0;

        let (mut buf, mut total) = (vec![0u8; 64 << 10], 0);
        loop {
            wait(r, end)?;
            // Asks first, because reading waits until the buffer is full.
            let (mut there, mut n) = (0, 0);
            ok("receiving", WinHttpQueryDataAvailable(r.0, &mut there))?;
            let want = there.min(buf.len() as u32);
            if want > 0 {
                ok("receiving", WinHttpReadData(r.0, buf.as_mut_ptr().cast(), want, &mut n))?;
            }
            if n == 0 {
                return match known && total != length {
                    true => Err(Error::Connection(format!("{total} of {length} bytes"))),
                    false => Ok(None),
                };
            }
            total += n as u64;
            if total > max {
                return Err(Error::Connection(format!("more than {max} bytes")));
            }
            out(&buf[..n as usize])?;
        }
    }

    pub fn get_all(&self, url: &str, limits: Limits) -> Result<Vec<u8>, Error> {
        let mut all = Vec::new();
        self.get(url, limits, &mut |b| {
            all.extend_from_slice(b);
            Ok(())
        })?;
        Ok(all)
    }
}

/// Runs `work`, and cancels the request if it is still busy after `end`.
/// WinHTTP's own limits only end a silence: headers that come one byte at a
/// time could take hours.
fn end_at<T>(r: Handle, end: Instant, work: impl FnOnce(&Handle) -> Result<T, Error>) -> Result<T, Error> {
    // `work` looks at the time between its steps. Later than that, it hangs in
    // a step, and closing the handle is the documented way to end that.
    let left = end.saturating_duration_since(Instant::now()) + Duration::from_secs(1);
    let (done, waiting) = mpsc::channel::<()>();
    let handle = r.0 as usize;
    let watch = std::thread::Builder::new().spawn(move || {
        let late = waiting.recv_timeout(left) == Err(mpsc::RecvTimeoutError::Timeout);
        if late {
            unsafe { WinHttpCloseHandle(handle as *mut c_void) };
        }
        late
    });
    let watch = watch.map_err(Error::io("no thread"))?;
    let result = work(&r);
    drop(done);
    if watch.join().unwrap_or(false) {
        std::mem::forget(r);
        return Err(Error::Connection("it took too long".into()));
    }
    result
}

unsafe fn option(h: &Handle, option: u32, value: u32) -> Result<(), Error> {
    ok("option", WinHttpSetOption(h.0, option, (&raw const value).cast(), 4))
}

fn ok(what: &str, r: i32) -> Result<(), Error> {
    match r {
        0 => Err(failed(what)),
        _ => Ok(()),
    }
}

/// Lets the next steps of `r` wait until `end` at the longest, in milliseconds.
unsafe fn wait(r: &Handle, end: Instant) -> Result<u32, Error> {
    let left = end.saturating_duration_since(Instant::now()).min(SILENCE).as_millis() as i32;
    // Zero would mean forever.
    if left == 0 {
        return Err(Error::Connection("it took too long".into()));
    }
    ok("timeouts", WinHttpSetTimeouts(r.0, left, left, left, left))?;
    Ok(left as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Answer, Server};

    const URL: &str = "https://api.github.com/x?per_page=1";

    fn limits(bytes: u64, ms: u64) -> Limits {
        Limits { bytes, time: Duration::from_millis(ms) }
    }

    fn get(answer: Answer, l: Limits) -> (Result<Vec<u8>, Error>, Duration, Server) {
        let s = Server::start();
        s.set(URL, answer);
        let t = Instant::now();
        (Http::local(s.port).get_all(URL, l), t.elapsed(), s)
    }

    fn text(r: Result<Vec<u8>, Error>) -> String {
        match r {
            Err(Error::Connection(e)) => e,
            r => panic!("{r:?}"),
        }
    }

    #[test]
    fn only_https_to_github() {
        let parse = |u| Url::parse(u).map(|u| (u.host, u.path));
        assert_eq!(parse("https://github.com/a/b?c=d"), Ok(("github.com", "/a/b?c=d")));
        assert!(parse("https://release-assets.githubusercontent.com/x").is_ok());
        for bad in [
            "http://github.com/x", "HTTPS://github.com/x", "ftp://github.com/x", "//github.com/x", "/x", "", "https://", "https://github.com",
            "https://github.com:444/x", "https://github.com@evil.example/x", "https://evil.example/x", "https://evilgithub.com/x",
            "https://github.com.evil.example/x", "https://evilgithubusercontent.com/x", "https://.githubusercontent.com/x",
            "https://a@b.githubusercontent.com/x", r"https://evil.example\.githubusercontent.com/x", "https://github.com\\@evil.example/x",
            "https://github.com/a b", "https://github.com/a\r\nHost: evil", "https://github.com/\u{e4}", "https://127.0.0.1/x",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn gets_a_body_and_tells_nothing() {
        let body: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
        let (r, _, s) = get(Answer::ok(body.clone()), limits(300_000, 10_000));
        assert!(r.unwrap() == body);
        let seen = s.seen();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].starts_with("GET /api.github.com/x?per_page=1 HTTP/1.1\r\n"), "{}", seen[0]);
        let names: Vec<_> = seen[0].lines().skip(1).filter_map(|l| Some(l.split_once(':')?.0.to_ascii_lowercase())).collect();
        assert!(names.iter().all(|n| ["connection", "user-agent", "host", "cache-control", "pragma"].contains(&n.as_str())), "{names:?}");
        assert!(seen[0].contains("User-Agent: Ruscord\r\n"));
    }

    #[test]
    fn too_many_bytes_stop_the_download() {
        assert!(text(get(Answer::ok(vec![0; 101]), limits(100, 10_000)).0).contains("100"));
        assert_eq!(get(Answer::ok(vec![0; 100]), limits(100, 10_000)).0.unwrap().len(), 100);
        // A body without an end, and without a length that would tell.
        let endless = Answer::Slow("HTTP/1.1 200 X\r\nConnection: close\r\n\r\n".into(), vec![vec![0; 1000]; 10_000], Duration::ZERO);
        assert!(text(get(endless, limits(100, 10_000)).0).contains("100"));
    }

    #[test]
    fn a_short_body_is_an_error() {
        let head = "HTTP/1.1 200 X\r\nContent-Length: 10\r\nConnection: close\r\n\r\n".into();
        text(get(Answer::Slow(head, vec![b"only".to_vec()], Duration::ZERO), limits(100, 5_000)).0);
    }

    #[test]
    fn a_slow_server_does_not_hold_us() {
        // One byte at a time is never silent for long, but takes too long.
        let drip = |head: &str| Answer::Slow(head.into(), vec![b"a".to_vec(); 100], Duration::from_millis(100));
        for head in ["HTTP/1.1 200 X\r\nConnection: close\r\n\r\n", "HTTP/1.1 200 X\r\nX: "] {
            let (r, took, _) = get(drip(head), limits(1000, 1000));
            text(r);
            assert!(took < Duration::from_secs(4), "{head:?} took {took:?}");
        }
        // Nothing at all.
        let (r, took, _) = get(Answer::Slow(String::new(), vec![vec![]], Duration::from_secs(30)), limits(1000, 1000));
        text(r);
        assert!(took < Duration::from_secs(4), "silence took {took:?}");
    }

    #[test]
    fn redirects_stay_with_github() {
        let s = Server::start();
        let http = Http::local(s.port);
        let there = "https://release-assets.githubusercontent.com/file?sig=1";
        s.set(URL, Answer::to(there));
        s.set(there, Answer::ok("file"));
        assert_eq!(http.get_all(URL, limits(100, 10_000)).unwrap(), b"file");
        s.seen();
        for bad in ["https://evil.example/file", "http://github.com/file", "/file"] {
            s.set(URL, Answer::to(bad));
            text(http.get_all(URL, limits(100, 10_000)));
            assert_eq!(s.seen().len(), 1, "{bad} was followed");
        }
        s.set(URL, Answer::to(URL));
        assert!(text(http.get_all(URL, limits(100, 10_000))).contains("redirects"));
        assert_eq!(s.seen().len(), REDIRECTS as usize + 1);
    }

    #[test]
    fn other_answers_are_errors() {
        for status in [204, 206, 304, 403, 404, 429, 500] {
            let e = text(get(Answer::Send(status, String::new(), vec![]), limits(100, 10_000)).0);
            assert!(e.contains(&status.to_string()), "{e}");
        }
    }

    #[test]
    fn a_failing_receiver_ends_the_download() {
        let s = Server::start();
        s.set(URL, Answer::ok("body"));
        let r = Http::local(s.port).get(URL, limits(100, 10_000), &mut |_| Err(Error::Io("full".into())));
        assert_eq!(r, Err(Error::Io("full".into())));
    }

    /// The other tests talk to their server unencrypted. This one only gets as
    /// far as sending, which shows that Windows took all settings for HTTPS.
    #[test]
    fn https_requests_can_be_set_up() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let http = Http { local: Some(port), local_secure: true, ..Http::new().unwrap() };
        let e = text(http.get_all(URL, limits(100, 10_000)));
        assert!(e.starts_with("sending: "), "{e}");
    }

    /// Needs the internet: cargo test -p ruscord-update -- --ignored github
    #[test]
    #[ignore]
    fn github_answers() {
        let zen = Http::new().unwrap().get_all("https://api.github.com/zen", limits(10_000, 20_000)).unwrap();
        assert!(!zen.is_empty());
        // A file of a release, which comes from another host.
        let file = "https://github.com/cli/cli/releases/download/v2.0.0/gh_2.0.0_checksums.txt";
        let file = Http::new().unwrap().get_all(file, limits(100_000, 20_000)).unwrap();
        assert!(String::from_utf8(file).unwrap().contains("gh_2.0.0_windows_amd64.zip"));
    }

    #[test]
    fn no_server_is_a_connection_error() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        text(Http::local(port).get_all(URL, limits(100, 10_000)));
    }
}

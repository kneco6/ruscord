//! Small downloads over HTTPS through Windows, apart from Discord's own
//! connections: without its token, cookies, a sign-in or anything else about
//! the person. It waits, so it needs a thread of its own.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows_sys::Win32::Networking::WinHttp::*;

/// For the whole download.
const TIME: Duration = Duration::from_secs(15);

/// Closed when dropped.
struct Handle(*mut c_void);

impl Handle {
    fn new(what: &str, h: *mut c_void) -> Result<Handle, String> {
        if h.is_null() { Err(failed(what)) } else { Ok(Handle(h)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn failed(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

fn ok(what: &str, r: i32) -> Result<(), String> {
    if r == 0 { Err(failed(what)) } else { Ok(()) }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

#[derive(Debug, PartialEq)]
pub struct Found {
    /// The server says there is nothing (404), and this came with that.
    pub missing: bool,
    pub bytes: Vec<u8>,
}

/// What is at `path` of `host`. More than `max` bytes, a redirect and every
/// other answer than 200 and 404 are errors.
pub fn get(host: &str, path: &str, max: usize) -> Result<Found, String> {
    request(host, 443, WINHTTP_FLAG_SECURE, path, max)
}

fn request(host: &str, port: u16, secure: u32, path: &str, max: usize) -> Result<Found, String> {
    let null = std::ptr::null();
    let (host, path, verb) = (wide(host), wide(path), wide("GET"));
    let end = Instant::now() + TIME;
    unsafe {
        let session = Handle::new("open", WinHttpOpen(null, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null, null, 0))?;
        let connection = Handle::new("connect", WinHttpConnect(session.0, host.as_ptr(), port, 0))?;
        let r = Handle::new("request", WinHttpOpenRequest(connection.0, verb.as_ptr(), path.as_ptr(), null, null, std::ptr::null(), secure))?;
        // Without the last, Windows would offer the person's account to a
        // server that asks for one.
        let off = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        ok("options", WinHttpSetOption(r.0, WINHTTP_OPTION_DISABLE_FEATURE, (&raw const off).cast(), 4))?;
        wait_until(&r, end)?;
        ok("send", WinHttpSendRequest(r.0, null, 0, std::ptr::null(), 0, 0, 0))?;
        ok("answer", WinHttpReceiveResponse(r.0, std::ptr::null_mut()))?;

        let (mut status, mut size) = (0u32, 4u32);
        let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        ok("status", WinHttpQueryHeaders(r.0, what, null, (&raw mut status).cast(), &mut size, std::ptr::null_mut()))?;
        if status != 200 && status != 404 {
            return Err(format!("status {status}"));
        }
        let (mut all, mut buf) = (Vec::new(), [0u8; 4096]);
        loop {
            wait_until(&r, end)?;
            let mut n = 0;
            ok("read", WinHttpReadData(r.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n))?;
            if n == 0 {
                return Ok(Found { missing: status == 404, bytes: all });
            }
            all.extend_from_slice(&buf[..n as usize]);
            if all.len() > max {
                return Err(format!("more than {max} bytes"));
            }
        }
    }
}

/// The next step may take until `end`.
unsafe fn wait_until(r: &Handle, end: Instant) -> Result<(), String> {
    let left = end.saturating_duration_since(Instant::now()).as_millis() as i32;
    // Zero would mean forever.
    if left == 0 {
        return Err("it took too long".into());
    }
    ok("timeouts", WinHttpSetTimeouts(r.0, left, left, left, left))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// The others talk to their server unencrypted. This one needs the
    /// internet: cargo test -p ruscord-dll -- --ignored https
    #[test]
    #[ignore]
    fn https_works() {
        let icon = get("icons.duckduckgo.com", "/ip3/imgops.com.ico", 256 << 10).unwrap();
        assert!(!icon.missing && !icon.bytes.is_empty());
    }

    /// One answer from a server on this PC, and what it was asked.
    fn answer(answer: &[u8], max: usize) -> (Result<Found, String>, String) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let (port, answer) = (server.local_addr().unwrap().port(), answer.to_vec());
        let asked = std::thread::spawn(move || {
            let (mut s, _) = server.accept().unwrap();
            let (mut asked, mut buf) = (Vec::new(), [0; 1024]);
            while !asked.ends_with(b"\r\n\r\n") {
                let n = s.read(&mut buf).unwrap();
                asked.extend_from_slice(&buf[..n]);
            }
            let _ = s.write_all(&answer);
            String::from_utf8(asked).unwrap()
        });
        let got = request("127.0.0.1", port, 0, "/ip3/x.ico", max);
        (got, asked.join().unwrap())
    }

    #[test]
    fn asks_for_the_address_and_says_nothing_else() {
        let (got, asked) = answer(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nicon", 4);
        assert_eq!(got.unwrap(), Found { missing: false, bytes: b"icon".to_vec() });
        let mut lines = asked.trim_end().lines();
        assert_eq!(lines.next(), Some("GET /ip3/x.ico HTTP/1.1"));
        let names: Vec<_> = lines.map(|l| l.split_once(':').unwrap().0.to_ascii_lowercase()).collect();
        assert!(names.iter().all(|n| ["connection", "host"].contains(&&**n)), "{names:?}");
    }

    #[test]
    fn what_comes_with_a_404_is_told_apart() {
        let (got, _) = answer(b"HTTP/1.1 404 No\r\nContent-Length: 4\r\n\r\nicon", 4);
        assert_eq!(got.unwrap(), Found { missing: true, bytes: b"icon".to_vec() });
    }

    #[test]
    fn anything_but_a_small_answer_is_an_error() {
        let error = |text: &[u8]| answer(text, 3).0.unwrap_err();
        assert!(error(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nicon").contains("more than 3"));
        assert!(error(b"HTTP/1.1 404 No\r\nContent-Length: 4\r\n\r\nicon").contains("more than 3"));
        assert!(error(b"HTTP/1.1 500 No\r\nContent-Length: 0\r\n\r\n").contains("500"));
        assert!(error(b"HTTP/1.1 302 No\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\n\r\n").contains("302"));
        assert!(error(b"HTTP/1.1 401 No\r\nWWW-Authenticate: NTLM\r\nContent-Length: 0\r\n\r\n").contains("401"));
    }
}

//! Plain HTTP/1.1 to the printer and its webcam on the local network.
//!
//! One request per connection, no encryption (Moonraker speaks plain HTTP) and
//! no proxy. Every step shares one deadline, so a printer that stops answering
//! can't leave a request hanging.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// How long to wait for the connection, and for the whole exchange. Uploading
/// a big file to a Sonic Pad over Wi-Fi takes a while.
const CONNECT: Duration = Duration::from_secs(5);
const TOTAL: Duration = Duration::from_secs(120);
/// Redirects followed for a GET before giving up.
const MAX_REDIRECTS: usize = 10;
/// Status line and headers together.
const MAX_HEAD: usize = 64 << 10;

#[derive(Debug)]
pub(crate) enum Error {
    /// The name didn't turn into an address.
    HostNotFound,
    Timeout,
    /// Something is there but nothing listens on that port.
    Refused,
    /// The connection couldn't be made for another reason.
    Unreachable(io::Error),
    /// It broke after connecting.
    Io(io::Error),
    /// The reply wasn't HTTP, or the address can't be used.
    Bad(&'static str),
    TooLarge,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::HostNotFound => write!(f, "host not found"),
            Error::Timeout => write!(f, "timed out"),
            Error::Refused => write!(f, "connection refused"),
            Error::Unreachable(e) | Error::Io(e) => write!(f, "{e}"),
            Error::Bad(why) => write!(f, "{why}"),
            Error::TooLarge => write!(f, "the reply is too large"),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Fetch `url`, following redirects. `limit` caps the size of the body.
pub(crate) fn get(url: &str, limit: usize) -> Result<Reply, Error> {
    let deadline = Instant::now() + TOTAL;
    let mut url = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let at = Url::parse(&url)?;
        let (reply, location) = exchange("GET", &at, None, limit, deadline)?;
        match location {
            Some(to) if matches!(reply.status, 301 | 302 | 303 | 307 | 308) => url = at.join(&to),
            _ => return Ok(reply),
        }
    }
    Err(Error::Bad("too many redirects"))
}

/// Send `body` of the given type to `url`. Redirects are not followed: the
/// reply says what happened.
pub(crate) fn post(url: &str, content_type: Option<&str>, body: &[u8], limit: usize) -> Result<Reply, Error> {
    let at = Url::parse(url)?;
    Ok(exchange("POST", &at, Some((content_type, body)), limit, Instant::now() + TOTAL)?.0)
}

pub(crate) fn delete(url: &str, limit: usize) -> Result<Reply, Error> {
    let at = Url::parse(url)?;
    Ok(exchange("DELETE", &at, None, limit, Instant::now() + TOTAL)?.0)
}

/// An `http://` address taken apart.
struct Url {
    /// Name or IP, without the brackets of an IPv6 address.
    host: String,
    port: u16,
    /// As sent in the Host header.
    authority: String,
    /// Path and query, safe to put in the request line.
    path: String,
}

impl Url {
    fn parse(url: &str) -> Result<Url, Error> {
        let (scheme, rest) = url.split_once("://").ok_or(Error::Bad("not a web address"))?;
        if !scheme.eq_ignore_ascii_case("http") {
            return Err(Error::Bad("only http:// is supported, not https://"));
        }
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(end);
        let authority = authority.rsplit('@').next().unwrap_or(authority);
        let (host, port) = match authority.strip_prefix('[') {
            Some(v6) => {
                let (host, after) = v6.split_once(']').ok_or(Error::Bad("unclosed [ in the address"))?;
                (host, after.strip_prefix(':'))
            }
            None => match authority.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            },
        };
        let port = match port {
            Some(p) if !p.is_empty() => p.parse().map_err(|_| Error::Bad("the port isn't a number"))?,
            _ => 80,
        };
        if host.is_empty() || !host.chars().all(|c| c.is_alphanumeric() || "-_.:%".contains(c)) {
            return Err(Error::HostNotFound);
        }
        let path = path.split('#').next().unwrap_or("");
        let mut safe = String::with_capacity(path.len() + 1);
        if !path.starts_with('/') {
            safe.push('/');
        }
        // Spaces, line ends and anything outside ASCII are escaped, so an
        // address from the printer can't add lines to the request.
        for b in path.bytes() {
            if (0x21..0x7f).contains(&b) {
                safe.push(b as char);
            } else {
                safe.push_str(&format!("%{b:02X}"));
            }
        }
        Ok(Url { host: host.to_string(), port, authority: authority.to_string(), path: safe })
    }

    /// Where a redirect from this address points.
    fn join(&self, to: &str) -> String {
        if to.contains("://") {
            to.to_string()
        } else if let Some(rest) = to.strip_prefix("//") {
            format!("http://{rest}")
        } else if to.starts_with('/') {
            format!("http://{}{to}", self.authority)
        } else {
            let folder = &self.path[..self.path.split('?').next().unwrap_or("").rfind('/').map_or(0, |i| i + 1)];
            format!("http://{}{folder}{to}", self.authority)
        }
    }
}

fn io_error(e: io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Error::Timeout,
        _ => Error::Io(e),
    }
}

fn connect(at: &Url, deadline: Instant) -> Result<TcpStream, Error> {
    let addresses = (at.host.as_str(), at.port).to_socket_addrs().map_err(|_| Error::HostNotFound)?;
    let by = deadline.min(Instant::now() + CONNECT);
    let mut failed = Error::HostNotFound;
    for address in addresses {
        let left = by.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Error::Timeout);
        }
        match TcpStream::connect_timeout(&address, left) {
            Ok(stream) => return Ok(stream),
            Err(e) => {
                failed = match e.kind() {
                    io::ErrorKind::ConnectionRefused => Error::Refused,
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Error::Timeout,
                    _ => Error::Unreachable(e),
                }
            }
        }
    }
    Err(failed)
}

/// A socket whose every read and write is bounded by the one deadline.
struct Timed {
    stream: TcpStream,
    deadline: Instant,
}

impl Timed {
    fn left(&self) -> io::Result<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(left)
        }
    }
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.left()?))?;
        self.stream.read(buf)
    }
}

impl Write for Timed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.left()?))?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// One request and its reply, and where the reply redirects to if it says.
fn exchange(
    method: &str,
    at: &Url,
    body: Option<(Option<&str>, &[u8])>,
    limit: usize,
    deadline: Instant,
) -> Result<(Reply, Option<String>), Error> {
    let mut socket = Timed { stream: connect(at, deadline)?, deadline };
    let mut head = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: cr30-slicer\r\nAccept: */*\r\nConnection: close\r\n",
        at.path, at.authority
    );
    if let Some((content_type, body)) = body {
        if let Some(t) = content_type {
            head.push_str(&format!("Content-Type: {t}\r\n"));
        }
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    let sent = socket.write_all(head.as_bytes()).and_then(|()| match body {
        Some((_, body)) => socket.write_all(body),
        None => Ok(()),
    });
    // A server may refuse an upload and hang up before reading all of it: its
    // reply still says why, so look for one before reporting the broken send.
    let reply = read_reply(&mut socket, limit);
    match (sent, reply) {
        (_, Ok(reply)) => Ok(reply),
        (Err(e), Err(_)) => Err(io_error(e)),
        (Ok(()), Err(e)) => Err(e),
    }
}

/// Bytes already read from the socket but not yet used.
struct Buffered<R> {
    from: R,
    buffer: Vec<u8>,
}

impl<R: Read> Buffered<R> {
    /// Read some more; false at the end of the stream.
    fn fill(&mut self) -> Result<bool, Error> {
        let mut chunk = [0u8; 16 << 10];
        loop {
            match self.from.read(&mut chunk) {
                Ok(n) => {
                    self.buffer.extend_from_slice(&chunk[..n]);
                    return Ok(n > 0);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(io_error(e)),
            }
        }
    }

    /// The next line, without its ending.
    fn line(&mut self) -> Result<String, Error> {
        loop {
            if let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = self.buffer.drain(..=end).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(String::from_utf8_lossy(&line).into_owned());
            }
            if self.buffer.len() > MAX_HEAD {
                return Err(Error::Bad("a line in the reply is too long"));
            }
            if !self.fill()? {
                return Err(Error::Bad("the connection closed early"));
            }
        }
    }

    /// Move exactly `n` bytes into `out`.
    fn take(&mut self, n: usize, out: &mut Vec<u8>) -> Result<(), Error> {
        let mut wanted = n;
        while wanted > 0 {
            if self.buffer.is_empty() && !self.fill()? {
                return Err(Error::Bad("the connection closed early"));
            }
            let got = wanted.min(self.buffer.len());
            out.extend(self.buffer.drain(..got));
            wanted -= got;
        }
        Ok(())
    }
}

fn read_reply(from: impl Read, limit: usize) -> Result<(Reply, Option<String>), Error> {
    let mut r = Buffered { from, buffer: Vec::new() };
    loop {
        let status_line = r.line()?;
        let status: u16 = status_line
            .strip_prefix("HTTP/1.")
            .and_then(|rest| rest.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .ok_or(Error::Bad("that isn't a web server's reply"))?;
        let (mut length, mut chunked, mut location) = (None, false, None);
        let mut head_size = status_line.len();
        loop {
            let line = r.line()?;
            if line.is_empty() {
                break;
            }
            head_size += line.len();
            if head_size > MAX_HEAD {
                return Err(Error::Bad("the reply's headers are too long"));
            }
            let Some((name, value)) = line.split_once(':') else { continue };
            let value = value.trim();
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.parse::<usize>().map_err(|_| Error::Bad("bad Content-Length"))?);
            } else if name.eq_ignore_ascii_case("transfer-encoding") {
                chunked = value.to_ascii_lowercase().ends_with("chunked");
            } else if name.eq_ignore_ascii_case("location") {
                location = Some(value.to_string());
            }
        }
        // "100 Continue" and its kind come before the real reply.
        if (100..200).contains(&status) {
            continue;
        }
        let mut body = Vec::new();
        if status == 204 || status == 304 {
        } else if chunked {
            loop {
                let line = r.line()?;
                let size = line.split(';').next().unwrap_or("").trim();
                let size = usize::from_str_radix(size, 16).map_err(|_| Error::Bad("bad chunk in the reply"))?;
                if size == 0 {
                    break;
                }
                if size > limit - body.len() {
                    return Err(Error::TooLarge);
                }
                r.take(size, &mut body)?;
                if !r.line()?.is_empty() {
                    return Err(Error::Bad("bad chunk in the reply"));
                }
            }
        } else if let Some(length) = length {
            if length > limit {
                return Err(Error::TooLarge);
            }
            r.take(length, &mut body)?;
        } else {
            // No length given: the body ends when the connection does.
            loop {
                body.append(&mut r.buffer);
                if body.len() > limit {
                    return Err(Error::TooLarge);
                }
                if !r.fill()? {
                    break;
                }
            }
        }
        return Ok((Reply { status, body }, location));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A server that answers one connection per reply given, in turn, and
    /// hands back the requests it got.
    fn server(replies: Vec<&'static [u8]>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let thread = std::thread::spawn(move || {
            replies
                .into_iter()
                .map(|reply| {
                    let (mut s, _) = listener.accept().unwrap();
                    let mut got = Vec::new();
                    let mut chunk = [0u8; 4096];
                    // Read the head, then as much body as it announces.
                    loop {
                        let n = s.read(&mut chunk).unwrap();
                        got.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&got);
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let want = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).map_or(0, |v| v.parse().unwrap());
                            if body.len() >= want || n == 0 {
                                break;
                            }
                        }
                    }
                    s.write_all(reply).unwrap();
                    String::from_utf8_lossy(&got).into_owned()
                })
                .collect()
        });
        (url, thread)
    }

    #[test]
    fn a_body_of_known_length() {
        let (url, got) = server(vec![b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello, and more"]);
        let r = get(&format!("{url}/a b?x=1#frag"), 100).unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, &b"hello"[..]));
        let request = &got.join().unwrap()[0];
        assert!(request.starts_with("GET /a%20b?x=1 HTTP/1.1\r\nHost: 127.0.0.1:"), "{request}");
    }

    #[test]
    fn a_chunked_body() {
        let (url, _) = server(vec![b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5;x=y\r\npedia\r\n0\r\n\r\n"]);
        assert_eq!(get(&url, 100).unwrap().body, b"Wikipedia");
    }

    #[test]
    fn a_body_that_ends_with_the_connection() {
        let (url, _) = server(vec![b"HTTP/1.0 404 Not Found\r\nServer: x\r\n\r\nno such page"]);
        let r = get(&url, 100).unwrap();
        assert_eq!((r.status, r.ok(), r.body.as_slice()), (404, false, &b"no such page"[..]));
    }

    #[test]
    fn post_sends_type_length_and_body() {
        let (url, got) = server(vec![b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nok"]);
        let r = post(&format!("{url}/up"), Some("text/plain"), b"G28\n", 100).unwrap();
        assert_eq!((r.status, r.ok()), (201, true));
        let request = &got.join().unwrap()[0];
        assert!(request.starts_with("POST /up HTTP/1.1\r\n"), "{request}");
        assert!(request.contains("\r\nContent-Type: text/plain\r\nContent-Length: 4\r\n\r\nG28\n"), "{request}");
    }

    #[test]
    fn redirects_are_followed_for_get_only() {
        let moved: &[u8] = b"HTTP/1.1 302 Found\r\nLocation: snap.jpg\r\nContent-Length: 0\r\n\r\n";
        let (url, got) = server(vec![moved, b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx"]);
        assert_eq!(get(&format!("{url}/cam/index?a=b/c"), 100).unwrap().body, b"x");
        assert!(got.join().unwrap()[1].starts_with("GET /cam/snap.jpg HTTP/1.1"));
        let (url, _) = server(vec![moved]);
        assert_eq!(post(&url, None, b"", 100).unwrap().status, 302);
    }

    #[test]
    fn broken_and_oversized_replies_are_errors() {
        let bad: [&'static [u8]; 6] = [
            b"SSH-2.0-OpenSSH\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabcd\r\n0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\n",
            b"",
        ];
        for reply in bad {
            let (url, _) = server(vec![reply]);
            let e = get(&url, 100).unwrap_err();
            assert!(matches!(e, Error::Bad(_) | Error::Io(_)), "{e:?}");
        }
        for reply in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 101\r\n\r\n"[..],
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\n",
        ] {
            let (url, _) = server(vec![reply]);
            assert!(matches!(get(&url, 100).unwrap_err(), Error::TooLarge));
        }
    }

    #[test]
    fn addresses() {
        let u = Url::parse("http://user:pw@[fe80::1]:81/p").unwrap();
        assert_eq!((u.host.as_str(), u.port, u.authority.as_str(), u.path.as_str()), ("fe80::1", 81, "[fe80::1]:81", "/p"));
        let u = Url::parse("HTTP://pad.local?q=1").unwrap();
        assert_eq!((u.host.as_str(), u.port, u.path.as_str()), ("pad.local", 80, "/?q=1"));
        assert_eq!(Url::parse("http://h/a\r\nX: y").unwrap().path, "/a%0D%0AX:%20y");
        assert!(matches!(Url::parse("https://pad"), Err(Error::Bad(_))));
        assert!(matches!(Url::parse("http://"), Err(Error::HostNotFound)));
        assert!(matches!(Url::parse("http://two words"), Err(Error::HostNotFound)));
        assert!(matches!(Url::parse("http://h:port"), Err(Error::Bad(_))));
    }

    #[test]
    fn a_silent_server_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let started = Instant::now();
        let e = exchange("GET", &at, None, 100, started + Duration::from_millis(300)).unwrap_err();
        assert!(matches!(e, Error::Timeout), "{e:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

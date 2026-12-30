//! Send G-code to a Creality Sonic Pad (or any Klipper host) via Moonraker.

use crate::http::{self, Reply};
use crate::json;

/// A printer address as typed or pasted, taken apart.
pub(crate) struct Addr {
    pub scheme: &'static str,
    /// Host name or IP; an IPv6 address keeps its brackets.
    pub host: String,
    pub port: Option<String>,
}

/// Accept whatever a user pastes: a bare address, the web UI's URL from the
/// browser ("http://192.168.1.5/#/"), with or without a port or login.
pub(crate) fn parse_addr(input: &str) -> Addr {
    let h = input.trim();
    let (scheme, rest) = match h.split_once("://") {
        Some((s, r)) if s.eq_ignore_ascii_case("https") => ("https", r),
        Some((_, r)) => ("http", r),
        None => ("http", h),
    };
    let rest = rest.split(['/', '?', '#']).next().unwrap_or("");
    let rest = rest.rsplit('@').next().unwrap_or(rest);
    // An IPv6 address is in brackets, and its colons are not a port.
    let split_at = match rest.rfind(']') {
        Some(b) => rest[b..].find(':').map(|i| b + i),
        None => rest.find(':'),
    };
    match split_at {
        Some(i) => Addr { scheme, host: rest[..i].to_string(), port: Some(rest[i + 1..].to_string()) },
        None => Addr { scheme, host: rest.to_string(), port: None },
    }
}

/// Moonraker's address: it listens on 7125 unless the user gave a port.
pub(crate) fn base_url(host: &str) -> String {
    let a = parse_addr(host);
    format!("{}://{}:{}", a.scheme, a.host, a.port.as_deref().unwrap_or("7125"))
}

/// The most a reply from Moonraker may hold.
pub(crate) const REPLY_LIMIT: usize = 10 << 20;

/// The body of a successful reply. A failure says why in plain words:
/// Moonraker's own message when it sent one ("Klippy Host not connected",
/// "File currently in use"), else what went wrong reaching it.
pub(crate) fn read_reply(url: &str, r: Result<Reply, http::Error>) -> Result<String, String> {
    let at = url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or(url).to_string();
    let resp = r.map_err(|e| match e {
        http::Error::HostNotFound => format!("can't find {at}: check the address"),
        http::Error::Timeout => format!("{at} didn't answer in time: is the Sonic Pad on and on this network?"),
        http::Error::Unreachable(_) => format!("can't connect to {at}: is the Sonic Pad on and on this network?"),
        http::Error::Refused => format!("nothing answers at {at}: is that the Sonic Pad, and is Moonraker running?"),
        e => format!("{at}: {e}"),
    })?;
    let body = String::from_utf8_lossy(&resp.body).into_owned();
    if resp.ok() {
        return Ok(body);
    }
    let said = json::parse(&body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(one_line))
        .filter(|m| !m.is_empty());
    Err(match said {
        Some(m) => format!("the Sonic Pad says: {m}"),
        None if resp.status == 404 => format!("{at} isn't Moonraker (no such page): check the address and port"),
        None => format!("{at} answered HTTP {}", resp.status),
    })
}

/// Klipper's messages run over several lines; status lines want one.
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Check the printer is reachable. Ok(state, message): Klipper's state
/// ("ready", "startup", "shutdown", "error") and what it says about it.
pub fn test_connection(host: &str) -> Result<(String, String), String> {
    let url = format!("{}/printer/info", base_url(host));
    let body = read_reply(&url, http::get(&url, REPLY_LIMIT))?;
    let v = json::parse(&body).map_err(|_| format!("{url} isn't Moonraker (not a JSON reply)"))?;
    let r = &v["result"];
    Ok((
        r["state"].as_str().unwrap_or("unknown").to_string(),
        one_line(r["state_message"].as_str().unwrap_or("")),
    ))
}

/// Upload `gcode` as `filename`; optionally start printing it right away.
/// Returns the name the file was saved under on the printer.
pub fn upload(host: &str, filename: &str, gcode: &[u8], start_print: bool) -> Result<String, String> {
    let url = format!("{}/server/files/upload", base_url(host));
    let boundary = format!("----cr30slicer{:x}", std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0));
    let safe_name: String = filename
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' })
        .collect();
    let mut body = Vec::with_capacity(gcode.len() + 1024);
    let mut field = |name: &str, value: &str| {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
        );
    };
    field("root", "gcodes");
    if start_print {
        field("print", "true");
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{safe_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(gcode);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let kind = format!("multipart/form-data; boundary={boundary}");
    let r = http::post(&url, Some(&kind), &body, REPLY_LIMIT);
    read_reply(&url, r)?;
    Ok(safe_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn urls() {
        assert_eq!(base_url("192.168.1.5"), "http://192.168.1.5:7125");
        assert_eq!(base_url("http://pad.local:80/"), "http://pad.local:80");
        // Pasted from the browser's address bar.
        assert_eq!(base_url(" http://192.168.1.5/#/ "), "http://192.168.1.5:7125");
        assert_eq!(base_url("192.168.1.5:7125/server/info"), "http://192.168.1.5:7125");
        assert_eq!(base_url("HTTP://Pad.local/fluidd?x=1"), "http://Pad.local:7125");
        assert_eq!(base_url("https://pad.example:8443/"), "https://pad.example:8443");
        assert_eq!(base_url("http://user:pw@192.168.1.5"), "http://192.168.1.5:7125");
        assert_eq!(base_url("[fe80::1]"), "http://[fe80::1]:7125");
        assert_eq!(base_url("[fe80::1]:7125"), "http://[fe80::1]:7125");
    }
}

#[cfg(test)]
mod live_tests {
    /// Against tools/mock_moonraker.py (ports 7125-7129 each play one
    /// situation): CR30_MOCK=1 cargo test -p cr30-gui -- --ignored
    #[test]
    #[ignore]
    fn moonraker_failures_are_explained() {
        std::env::var("CR30_MOCK").expect("set CR30_MOCK and start the mock");
        let e = super::test_connection("127.0.0.1:7126").unwrap_err();
        assert_eq!(e, "the Sonic Pad says: Klippy Host not connected");
        let (state, said) = super::test_connection("127.0.0.1:7127").unwrap();
        assert_eq!(state, "shutdown");
        assert!(said.starts_with("MCU 'mcu' shutdown: Timer too close"), "{said}");
        let e = super::upload("127.0.0.1:7128", "a.gcode", b"G28\n", true).unwrap_err();
        assert_eq!(e, "the Sonic Pad says: File currently in use");
        let e = super::test_connection("127.0.0.1:7129").unwrap_err();
        assert!(e.contains("isn't Moonraker"), "{e}");
        let e = super::test_connection("127.0.0.1:7199").unwrap_err();
        assert!(e.starts_with("nothing answers at 127.0.0.1:7199"), "{e}");
    }

    /// Run against a real Moonraker or tools/mock_moonraker.py:
    /// CR30_MOONRAKER=192.168.1.50 cargo test -p cr30-gui -- --ignored
    #[test]
    #[ignore]
    fn upload_to_moonraker() {
        let host = std::env::var("CR30_MOONRAKER").expect("set CR30_MOONRAKER");
        assert_eq!(super::test_connection(&host).unwrap().0, "ready");
        let name = super::upload(&host, "test part (1).gcode", b"; test\nG28\n", true).unwrap();
        assert_eq!(name, "test_part__1_.gcode");
    }
}

//! Send G-code to a Creality Sonic Pad (or any Klipper host) via Moonraker.

use std::time::Duration;

pub(crate) fn base_url(host: &str) -> String {
    let h = host.trim().trim_end_matches('/');
    let h = if h.starts_with("http://") || h.starts_with("https://") { h.to_string() } else { format!("http://{h}") };
    // Moonraker listens on 7125 unless the user gave a port.
    let after_scheme = h.split("://").nth(1).unwrap_or("");
    if after_scheme.contains(':') {
        h
    } else {
        format!("{h}:7125")
    }
}

pub(crate) fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .timeout_connect(Some(Duration::from_secs(5)))
        .build()
        .into()
}

/// Check the printer is reachable; returns Klipper's state string.
pub fn test_connection(host: &str) -> Result<String, String> {
    let url = format!("{}/printer/info", base_url(host));
    let mut resp = agent().get(&url).call().map_err(|e| format!("{url}: {e}"))?;
    let body = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let state = body
        .split("\"state\"")
        .nth(1)
        .and_then(|r| r.split('"').nth(1))
        .unwrap_or("unknown")
        .to_string();
    Ok(state)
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
    agent()
        .post(&url)
        .header("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
        .send(&body[..])
        .map_err(|e| format!("{url}: {e}"))?;
    Ok(safe_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn urls() {
        assert_eq!(base_url("192.168.1.5"), "http://192.168.1.5:7125");
        assert_eq!(base_url("http://pad.local:80/"), "http://pad.local:80");
    }
}

#[cfg(test)]
mod live_tests {
    /// Run against a real or mock Moonraker: CR30_MOONRAKER=192.168.1.50 cargo test -p cr30-gui -- --ignored
    #[test]
    #[ignore]
    fn upload_to_moonraker() {
        let host = std::env::var("CR30_MOONRAKER").expect("set CR30_MOONRAKER");
        assert_eq!(super::test_connection(&host).unwrap(), "ready");
        super::upload(&host, "test part (1).gcode", b"; test\nG28\n", true).unwrap();
    }
}

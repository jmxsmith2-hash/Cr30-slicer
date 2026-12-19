//! Watch a print on the Sonic Pad (Moonraker): progress, temperatures, the
//! webcam, and pause / resume / cancel.

use crate::upload::{agent, base_url};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
pub struct PrinterStatus {
    /// Klipper print state: standby, printing, paused, complete, cancelled, error.
    pub state: String,
    pub filename: String,
    pub progress: f64,
    pub print_duration: f64,
    pub hotend: (f64, f64),
    pub bed: (f64, f64),
    pub message: String,
}

#[derive(Default)]
pub struct Shared {
    pub status: Option<PrinterStatus>,
    pub error: Option<String>,
    /// Latest webcam snapshot, decoded: (width, height, RGBA).
    pub snapshot: Option<(usize, usize, Vec<u8>)>,
    pub snapshot_new: bool,
    pub webcam_error: Option<String>,
    pub action_result: Option<String>,
}

pub struct Monitor {
    pub shared: Arc<Mutex<Shared>>,
    stop: Arc<Mutex<bool>>,
    pub host: String,
}

impl Monitor {
    /// Start polling `host` every two seconds (webcam every four).
    pub fn start(host: &str, webcam: bool, ctx: eframe::egui::Context) -> Monitor {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stop = Arc::new(Mutex::new(false));
        let (sh, st, h) = (shared.clone(), stop.clone(), host.to_string());
        std::thread::spawn(move || {
            let mut snapshot_url: Option<String> = None;
            let mut tick = 0u32;
            while !*st.lock().unwrap() {
                match query(&h) {
                    Ok(s) => {
                        let mut g = sh.lock().unwrap();
                        g.status = Some(s);
                        g.error = None;
                    }
                    Err(e) => sh.lock().unwrap().error = Some(e),
                }
                if webcam && tick % 2 == 0 {
                    if snapshot_url.is_none() {
                        match find_snapshot_url(&h) {
                            Ok(u) => snapshot_url = Some(u),
                            Err(e) => sh.lock().unwrap().webcam_error = Some(e),
                        }
                    }
                    if let Some(u) = &snapshot_url {
                        match fetch_image(u) {
                            Ok(img) => {
                                let mut g = sh.lock().unwrap();
                                g.snapshot = Some(img);
                                g.snapshot_new = true;
                                g.webcam_error = None;
                            }
                            Err(e) => sh.lock().unwrap().webcam_error = Some(e),
                        }
                    }
                }
                ctx.request_repaint();
                tick += 1;
                for _ in 0..20 {
                    if *st.lock().unwrap() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
        Monitor { shared, stop, host: host.to_string() }
    }

    /// Pause, resume or cancel the print; the result shows in `action_result`.
    pub fn action(&self, what: &'static str) {
        let (h, sh) = (self.host.clone(), self.shared.clone());
        std::thread::spawn(move || {
            let url = format!("{}/printer/print/{what}", base_url(&h));
            let r = match agent().post(&url).send(&[][..]) {
                Ok(_) => format!("Sent {what}"),
                Err(e) => format!("{what} failed: {e}"),
            };
            sh.lock().unwrap().action_result = Some(r);
        });
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        *self.stop.lock().unwrap() = true;
    }
}

fn get_json(url: &str) -> Result<Value, String> {
    let mut resp = agent().get(url).call().map_err(|e| format!("{url}: {e}"))?;
    let body = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
    serde_json::from_str(&body).map_err(|e| format!("bad reply from {url}: {e}"))
}

pub fn parse_status(v: &Value) -> PrinterStatus {
    let s = &v["result"]["status"];
    let f = |x: &Value| x.as_f64().unwrap_or(0.0);
    let ps = &s["print_stats"];
    // display_status.progress follows the file position like virtual_sdcard,
    // but respects M73 if the G-code sends it.
    let progress = s["display_status"]["progress"].as_f64().or_else(|| s["virtual_sdcard"]["progress"].as_f64()).unwrap_or(0.0);
    PrinterStatus {
        state: ps["state"].as_str().unwrap_or("unknown").to_string(),
        filename: ps["filename"].as_str().unwrap_or("").to_string(),
        progress,
        print_duration: f(&ps["print_duration"]),
        hotend: (f(&s["extruder"]["temperature"]), f(&s["extruder"]["target"])),
        bed: (f(&s["heater_bed"]["temperature"]), f(&s["heater_bed"]["target"])),
        message: s["display_status"]["message"].as_str().or_else(|| ps["message"].as_str()).unwrap_or("").to_string(),
    }
}

fn query(host: &str) -> Result<PrinterStatus, String> {
    let url = format!(
        "{}/printer/objects/query?print_stats&display_status&extruder&heater_bed&virtual_sdcard",
        base_url(host)
    );
    Ok(parse_status(&get_json(&url)?))
}

/// The first webcam's snapshot URL. Relative URLs are served by the web
/// server on port 80, not by Moonraker.
fn find_snapshot_url(host: &str) -> Result<String, String> {
    let v = get_json(&format!("{}/server/webcams/list", base_url(host)))?;
    let cams = v["result"]["webcams"].as_array().cloned().unwrap_or_default();
    let cam = cams.iter().find(|c| c["enabled"].as_bool() != Some(false)).ok_or("no webcam set up on the printer")?;
    let u = cam["snapshot_url"].as_str().filter(|s| !s.is_empty()).ok_or("the webcam has no snapshot URL")?;
    Ok(resolve_url(host, u))
}

pub fn resolve_url(host: &str, u: &str) -> String {
    if u.starts_with("http://") || u.starts_with("https://") {
        return u.to_string();
    }
    let h = host.trim().trim_end_matches('/');
    let h = h.split("://").last().unwrap_or(h);
    let hostname = h.split('/').next().unwrap_or(h).split(':').next().unwrap_or(h);
    let path = if u.starts_with('/') { u.to_string() } else { format!("/{u}") };
    format!("http://{hostname}{path}")
}

fn fetch_image(url: &str) -> Result<(usize, usize, Vec<u8>), String> {
    let mut resp = agent().get(url).call().map_err(|e| format!("webcam: {e}"))?;
    let bytes = resp.body_mut().with_config().limit(20 << 20).read_to_vec().map_err(|e| e.to_string())?;
    let img = image::load_from_memory(&bytes).map_err(|e| format!("webcam image: {e}"))?.to_rgba8();
    Ok((img.width() as usize, img.height() as usize, img.into_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_moonraker_status() {
        let v: Value = serde_json::from_str(
            r#"{"result":{"eventtime":1.0,"status":{
                "print_stats":{"state":"printing","filename":"part.gcode","print_duration":600.5,"message":""},
                "display_status":{"progress":0.25,"message":null},
                "extruder":{"temperature":209.8,"target":210.0},
                "heater_bed":{"temperature":59.9,"target":60.0},
                "virtual_sdcard":{"progress":0.24}}}}"#,
        )
        .unwrap();
        let s = parse_status(&v);
        assert_eq!(s.state, "printing");
        assert_eq!(s.filename, "part.gcode");
        assert!((s.progress - 0.25).abs() < 1e-9);
        assert_eq!(s.hotend, (209.8, 210.0));
        assert_eq!(s.bed.1, 60.0);
    }

    #[test]
    fn webcam_urls() {
        assert_eq!(resolve_url("192.168.1.5", "/webcam/?action=snapshot"), "http://192.168.1.5/webcam/?action=snapshot");
        assert_eq!(resolve_url("http://pad.local:7125", "webcam/snap"), "http://pad.local/webcam/snap");
        assert_eq!(resolve_url("x", "http://cam:8080/s.jpg"), "http://cam:8080/s.jpg");
    }
}

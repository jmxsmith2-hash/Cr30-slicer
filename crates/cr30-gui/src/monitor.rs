//! Watch the printer on the Sonic Pad (Moonraker): print state, progress,
//! temperatures with history, the webcam, the job queue and recent prints,
//! plus pause / resume / cancel and print speed.

use crate::json::{self, Value};
use crate::upload::{agent, base_url, read_reply};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// Speed factor (M220), 1.0 = 100 %.
    pub speed_factor: f64,
}

#[derive(Clone)]
pub struct Job {
    pub filename: String,
    pub status: String,
    pub duration: f64,
}

#[derive(Clone)]
pub struct QueuedJob {
    pub id: String,
    pub filename: String,
}

/// Temperature samples kept for the graph (one every two seconds: 10 min).
pub const TEMP_HISTORY: usize = 300;

#[derive(Default)]
pub struct Shared {
    pub status: Option<PrinterStatus>,
    pub error: Option<String>,
    /// (hotend, bed) actual temperatures, oldest first.
    pub temps: VecDeque<(f64, f64)>,
    /// Latest webcam snapshot, decoded: (width, height, RGBA).
    pub snapshot: Option<(usize, usize, Vec<u8>)>,
    pub snapshot_new: bool,
    pub webcam_error: Option<String>,
    pub history: Vec<Job>,
    pub queue: Vec<QueuedJob>,
    pub action_result: Option<String>,
}

pub struct Monitor {
    pub shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    /// Fetch webcam pictures only while someone is looking at them.
    pub want_webcam: Arc<AtomicBool>,
    pub host: String,
}

impl Monitor {
    /// Start polling `host` every two seconds.
    pub fn start(host: &str, ctx: eframe::egui::Context) -> Monitor {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let want_webcam = Arc::new(AtomicBool::new(false));
        let (sh, st, ww, h) = (shared.clone(), stop.clone(), want_webcam.clone(), host.to_string());
        std::thread::spawn(move || {
            let mut snapshot_url: Option<String> = None;
            let mut tick = 0u32;
            while !st.load(Ordering::Relaxed) {
                match query(&h) {
                    Ok(s) => {
                        let mut g = sh.lock().unwrap();
                        g.temps.push_back((s.hotend.0, s.bed.0));
                        while g.temps.len() > TEMP_HISTORY {
                            g.temps.pop_front();
                        }
                        g.status = Some(s);
                        g.error = None;
                    }
                    Err(e) => sh.lock().unwrap().error = Some(e),
                }
                if tick % 5 == 0 {
                    if let Ok(jobs) = history(&h) {
                        sh.lock().unwrap().history = jobs;
                    }
                    if let Ok(q) = queue(&h) {
                        sh.lock().unwrap().queue = q;
                    }
                }
                if ww.load(Ordering::Relaxed) {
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
                    if st.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
        Monitor { shared, stop, want_webcam, host: host.to_string() }
    }

    fn post(&self, path: String, done: String) {
        let (h, sh) = (self.host.clone(), self.shared.clone());
        std::thread::spawn(move || {
            let url = format!("{}{path}", base_url(&h));
            let r = match read_reply(&url, agent().post(&url).send(&[][..])) {
                Ok(_) => done,
                Err(e) => format!("Failed: {e}"),
            };
            sh.lock().unwrap().action_result = Some(r);
        });
    }

    /// Pause, resume or cancel the print.
    pub fn action(&self, what: &'static str) {
        self.post(format!("/printer/print/{what}"), format!("Sent {what}"));
    }

    /// Print speed as a percentage (M220).
    pub fn set_speed(&self, pct: u32) {
        self.post(format!("/printer/gcode/script?script=M220%20S{pct}"), format!("Speed set to {pct} %"));
    }

    pub fn start_queue(&self) {
        self.post("/server/job_queue/start".into(), "Queue started".into());
    }

    pub fn remove_queued(&self, id: &str) {
        // The id comes from the printer's reply: only what an id is made of goes back into an address.
        let id: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).collect();
        let (h, sh) = (self.host.clone(), self.shared.clone());
        std::thread::spawn(move || {
            let url = format!("{}/server/job_queue/job?job_ids={id}", base_url(&h));
            let r = match read_reply(&url, agent().delete(&url).call()) {
                Ok(_) => "Removed from the queue".to_string(),
                Err(e) => format!("Failed: {e}"),
            };
            let mut g = sh.lock().unwrap();
            g.queue.retain(|q| q.id != id);
            g.action_result = Some(r);
        });
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Upload a file and add it to the end of Moonraker's job queue.
pub fn queue_upload(host: &str, filename: &str, gcode: &[u8]) -> Result<String, String> {
    let name = crate::upload::upload(host, filename, gcode, false)?;
    let url = format!("{}/server/job_queue/job?filenames={}", base_url(host), name);
    read_reply(&url, agent().post(&url).send(&[][..]))?;
    Ok(name)
}

fn get_json(url: &str) -> Result<Value, String> {
    let body = read_reply(url, agent().get(url).call())?;
    json::parse(&body).map_err(|e| format!("bad reply from {url}: {e}"))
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
        speed_factor: s["gcode_move"]["speed_factor"].as_f64().unwrap_or(1.0),
    }
}

fn query(host: &str) -> Result<PrinterStatus, String> {
    let url = format!(
        "{}/printer/objects/query?print_stats&display_status&extruder&heater_bed&virtual_sdcard&gcode_move",
        base_url(host)
    );
    Ok(parse_status(&get_json(&url)?))
}

pub fn parse_history(v: &Value) -> Vec<Job> {
    v["result"]["jobs"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|j| Job {
                    filename: j["filename"].as_str().unwrap_or("").to_string(),
                    status: j["status"].as_str().unwrap_or("").to_string(),
                    duration: j["print_duration"].as_f64().unwrap_or(0.0),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn history(host: &str) -> Result<Vec<Job>, String> {
    Ok(parse_history(&get_json(&format!("{}/server/history/list?limit=8&order=desc", base_url(host)))?))
}

pub fn parse_queue(v: &Value) -> Vec<QueuedJob> {
    v["result"]["queued_jobs"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|j| QueuedJob {
                    id: match &j["job_id"] {
                        Value::String(s) | Value::Number(s) => s.clone(),
                        _ => String::new(),
                    },
                    filename: j["filename"].as_str().unwrap_or("").to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn queue(host: &str) -> Result<Vec<QueuedJob>, String> {
    Ok(parse_queue(&get_json(&format!("{}/server/job_queue/status", base_url(host)))?))
}

/// The first webcam's snapshot URL. Relative URLs are served by the web
/// server on port 80, not by Moonraker.
fn find_snapshot_url(host: &str) -> Result<String, String> {
    let v = get_json(&format!("{}/server/webcams/list", base_url(host)))?;
    let cams = v["result"]["webcams"].as_array().unwrap_or_default();
    let cam = cams.iter().find(|c| c["enabled"].as_bool() != Some(false)).ok_or("no webcam set up on the printer")?;
    let u = cam["snapshot_url"].as_str().filter(|s| !s.is_empty()).ok_or("the webcam has no snapshot URL")?;
    Ok(resolve_url(host, u))
}

pub fn resolve_url(host: &str, u: &str) -> String {
    if u.starts_with("http://") || u.starts_with("https://") {
        return u.to_string();
    }
    // Served by the web server on the default port, not Moonraker's.
    let a = crate::upload::parse_addr(host);
    let path = if u.starts_with('/') { u.to_string() } else { format!("/{u}") };
    format!("{}://{}{path}", a.scheme, a.host)
}

fn fetch_image(url: &str) -> Result<(usize, usize, Vec<u8>), String> {
    let mut resp = agent().get(url).call().map_err(|e| format!("webcam: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("webcam: HTTP {} from {url}", resp.status().as_u16()));
    }
    let bytes = resp.body_mut().with_config().limit(20 << 20).read_to_vec().map_err(|e| e.to_string())?;
    let img = image::load_from_memory(&bytes).map_err(|e| format!("webcam image: {e}"))?.to_rgba8();
    Ok((img.width() as usize, img.height() as usize, img.into_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_moonraker_status() {
        let v = json::parse(
            r#"{"result":{"eventtime":1.0,"status":{
                "print_stats":{"state":"printing","filename":"part.gcode","print_duration":600.5,"message":""},
                "display_status":{"progress":0.25,"message":null},
                "extruder":{"temperature":209.8,"target":210.0},
                "heater_bed":{"temperature":59.9,"target":60.0},
                "gcode_move":{"speed_factor":1.2},
                "virtual_sdcard":{"progress":0.24}}}}"#,
        )
        .unwrap();
        let s = parse_status(&v);
        assert_eq!(s.state, "printing");
        assert_eq!(s.filename, "part.gcode");
        assert!((s.progress - 0.25).abs() < 1e-9);
        assert_eq!(s.hotend, (209.8, 210.0));
        assert_eq!(s.bed.1, 60.0);
        assert!((s.speed_factor - 1.2).abs() < 1e-9);
    }

    #[test]
    fn parses_history_and_queue() {
        let h = json::parse(
            r#"{"result":{"count":2,"jobs":[{"filename":"a.gcode","status":"completed","print_duration":3120.0},{"filename":"b.gcode","status":"cancelled","print_duration":60}]}}"#,
        )
        .unwrap();
        let jobs = parse_history(&h);
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[1].status, "cancelled");
        let q = json::parse(
            r#"{"result":{"queued_jobs":[{"filename":"c.gcode","job_id":"0000000066D99C90","time_added":1.0,"time_in_queue":2.0}],"queue_state":"ready"}}"#,
        )
        .unwrap();
        let q = parse_queue(&q);
        assert_eq!(q[0].id, "0000000066D99C90");
        assert_eq!(q[0].filename, "c.gcode");
    }

    #[test]
    fn webcam_urls() {
        assert_eq!(resolve_url("192.168.1.5", "/webcam/?action=snapshot"), "http://192.168.1.5/webcam/?action=snapshot");
        assert_eq!(resolve_url("http://pad.local:7125", "webcam/snap"), "http://pad.local/webcam/snap");
        assert_eq!(resolve_url("x", "http://cam:8080/s.jpg"), "http://cam:8080/s.jpg");
        assert_eq!(resolve_url("[fe80::1]:7125", "/webcam/snap"), "http://[fe80::1]/webcam/snap");
        assert_eq!(resolve_url("https://pad.example/#/", "/webcam/snap"), "https://pad.example/webcam/snap");
    }
}

// REMOTE licence check (Oct 3 2026).
//
// Every install of REMOTE is a licence. The installer registers this PC (its Remote ID) under a
// firm on license.innovateworkflow.com (license.taquiai.ai as fallback) and writes the firm id into this app's options ("innovate-firm-id").
// From then on the app asks the licence server "am I still allowed?" at start and every 30 minutes.
// If Innovate suspends this one install (or the whole firm), the answer turns to "no" and this PC refuses
// incoming connections and cannot start outgoing ones. A short outage never locks a PC out: the last
// "yes" is remembered for 72 hours. Only the Remote ID, firm id and app version are sent - never screen
// content or anything about the connections.
use hbb_common::{config::Config, log};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const VERIFY_PATH: &str = "/api/remote/verify";
// Nov 21 2026 (build 42): domain move. The new licence host is tried first; the old one only answers when the new one cannot be reached or fails with a server error (5xx).
// A normal refusal (4xx, "allowed": false) is a real answer and is never retried on the other host. Remove the old name when every PC runs build 42 or newer.
const LICENSE_HOSTS: [&str; 2] = ["license.innovateworkflow.com", "license.taquiai.ai"];

/// GET `path` on the licence host (new name first, old name as fallback on network error / DNS / TLS / 5xx).
fn licence_get(path: &str, secs: u64) -> Result<reqwest::blocking::Response, reqwest::Error> {
    let (last, first) = LICENSE_HOSTS.split_last().unwrap();
    for host in first {
        let url = format!("https://{}{}", host, path);
        let client = crate::hbbs_http::create_http_client_with_url(&url);
        match client.get(&url).timeout(Duration::from_secs(secs)).send() {
            Ok(r) if !r.status().is_server_error() => return Ok(r),
            Ok(r) => log::warn!("licence host {} answered {}, trying the old host", host, r.status()),
            Err(e) => log::warn!("licence host {} not reachable ({}), trying the old host", host, e),
        }
    }
    let url = format!("https://{}{}", last, path);
    let client = crate::hbbs_http::create_http_client_with_url(&url);
    client.get(&url).timeout(Duration::from_secs(secs)).send()
}
const GRACE_SECS: u64 = 72 * 3600;
const CHECK_EVERY: Duration = Duration::from_secs(30 * 60);
const RETRY_EVERY: Duration = Duration::from_secs(120);

static ALLOWED: AtomicBool = AtomicBool::new(false);
static START: Once = Once::new();
static FIRST_DONE: AtomicBool = AtomicBool::new(false);

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn stamp_path() -> std::path::PathBuf {
    Config::path("innovate_license.txt")
}

fn last_ok() -> u64 {
    std::fs::read_to_string(stamp_path())
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

fn within_grace() -> bool {
    let t = last_ok();
    t > 0 && now_secs().saturating_sub(t) < GRACE_SECS
}

// Only called from the checker thread (never from async code): the GUI process asks the service over IPC.
fn firm_id() -> String {
    // Android (Dec 13 2026): one process, no IPC service - the option is read straight from the config (the activation page writes it there)
    if crate::is_server() || cfg!(target_os = "android") {
        Config::get_option("innovate-firm-id").trim().to_owned()
    } else {
        crate::ipc::get_options()
            .get("innovate-firm-id")
            .cloned()
            .unwrap_or_default()
            .trim()
            .to_owned()
    }
}

fn my_id() -> String {
    if crate::is_server() || cfg!(target_os = "android") {
        Config::get_id()
    } else {
        crate::ipc::get_id()
    }
}

/// Asks the licence server once. Returns true when the server answered (yes or no), false when it could not be reached.
fn check_once_inner() -> bool {
    let firm = firm_id();
    if firm.is_empty() {
        // not installed through the Innovate installer: no licence, no connections
        ALLOWED.store(false, Ordering::SeqCst);
        return false; // asked again in 2 minutes: the installer may be about to write the firm id
    }
    let path = format!(
        "{}?firm_id={}&remote_id={}&version={}",
        VERIFY_PATH,
        firm,
        my_id(),
        env!("CARGO_PKG_VERSION")
    );
    let resp = match licence_get(&path, 20) {
        Ok(r) => r,
        Err(e) => {
            log::warn!("licence check could not reach the server: {}", e);
            ALLOWED.store(within_grace(), Ordering::SeqCst);
            return false;
        }
    };
    match resp.json::<serde_json::Value>() {
        Ok(v) => {
            let allowed = v.get("allowed").and_then(|a| a.as_bool()).unwrap_or(false);
            if allowed {
                std::fs::write(stamp_path(), now_secs().to_string()).ok();
            } else {
                // a "no" is final at once: it also wipes the remembered "yes"
                std::fs::remove_file(stamp_path()).ok();
                log::warn!(
                    "REMOTE licence is not active: {}",
                    v.get("reason").and_then(|r| r.as_str()).unwrap_or("unknown")
                );
            }
            ALLOWED.store(allowed, Ordering::SeqCst);
            allowed // a "no" is asked again every 2 minutes, so a registration or a resume takes effect quickly
        }
        Err(e) => {
            log::warn!("licence check got an unreadable answer: {}", e);
            ALLOWED.store(within_grace(), Ordering::SeqCst);
            false
        }
    }
}

fn check_once() -> bool {
    let r = check_once_inner();
    FIRST_DONE.store(true, Ordering::SeqCst);
    r
}

fn ensure_started() {
    START.call_once(|| {
        // until the first answer arrives, trust a recent "yes" from before a restart
        ALLOWED.store(within_grace(), Ordering::SeqCst);
        std::thread::spawn(|| loop {
            let reached = check_once();
            // Android (Dec 13 2026): until the phone is activated, look again every 5 s, so the first connection right after
            // typing the install code is not refused for 2 minutes
            let wait = if reached {
                CHECK_EVERY
            } else if cfg!(target_os = "android") && firm_id().is_empty() {
                Duration::from_secs(5)
            } else {
                RETRY_EVERY
            };
            std::thread::sleep(wait);
        });
    });
}

/// True when this install is licensed right now.
pub fn allowed() -> bool {
    ensure_started();
    // the very first answer takes a second or two: wait for it (up to 6 s) instead of refusing the first connection
    let mut waited = 0;
    while !FIRST_DONE.load(Ordering::SeqCst) && waited < 30 {
        std::thread::sleep(Duration::from_millis(200));
        waited += 1;
    }
    ALLOWED.load(Ordering::SeqCst)
}

/// Tells the licence server that a session started on this PC ("in": someone connected to it, "out": this PC connected to another). Fire and forget on its own thread:
/// a failure or a slow server never delays or blocks the connection. Only this PC's own ID and the direction are sent - never who connected or anything on screen.
pub fn report_session(direction: &'static str) {
    log::info!("session report ({}) requested", direction);
    std::thread::spawn(move || {
        let firm = firm_id();
        if firm.is_empty() {
            log::warn!("session report ({}) skipped: no firm id on this PC", direction);
            return;
        }
        let path = format!(
            "/api/remote/session?firm_id={}&remote_id={}&direction={}",
            firm,
            my_id(),
            direction
        );
        match licence_get(&path, 15) {
            Ok(r) => log::info!("session report ({}) sent: {}", direction, r.status()),
            Err(e) => log::warn!("session report ({}) not sent: {}", direction, e),
        }
    });
}

/// Oct 5 2026 (build 25): a session on THIS PC that knows when it ends. `begin_session("in")` reports the start with a session id, sends a heartbeat every minute while it
/// lasts, and reports the end when the returned guard is dropped (the connection closed). If the PC dies mid-session the heartbeats simply stop and the server uses the last one.
/// Only this PC's own ID, firm id and the random session id are sent - never who connected or anything on screen. Everything is fire-and-forget on its own threads.
pub struct SessionGuard {
    sid: String,
    stop: Arc<AtomicBool>,
}

fn session_url(kind: &str, firm: &str, rid: &str, sid: &str, direction: &str) -> String {
    match kind {
        "start" => format!(
            "/api/remote/session?firm_id={}&remote_id={}&direction={}&sid={}",
            firm, rid, direction, sid
        ),
        other => format!(
            "/api/remote/session/{}?sid={}&remote_id={}",
            other, sid, rid
        ),
    }
}

fn session_call(path: String) {
    match licence_get(&path, 10) {
        Ok(r) => log::info!("session call sent: {}", r.status()),
        Err(e) => log::warn!("session call not sent: {}", e),
    }
}

pub fn begin_session(direction: &'static str) -> Option<SessionGuard> {
    let firm = firm_id();
    if firm.is_empty() {
        log::warn!("session report ({}) skipped: no firm id on this PC", direction);
        return None;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let sid = format!("{:x}{:x}", nanos, std::process::id());
    let sid = sid.chars().filter(|c| c.is_ascii_alphanumeric()).take(40).collect::<String>();
    let rid = my_id();
    let stop = Arc::new(AtomicBool::new(false));
    log::info!("session report ({}) requested, session {}", direction, sid);
    {
        let (firm, rid, sid, stop) = (firm.clone(), rid.clone(), sid.clone(), stop.clone());
        std::thread::spawn(move || {
            session_call(session_url("start", &firm, &rid, &sid, direction));
            loop {
                for _ in 0..60 {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                session_call(session_url("ping", &firm, &rid, &sid, direction));
            }
        });
    }
    Some(SessionGuard { sid, stop })
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let (sid, rid) = (self.sid.clone(), my_id());
        log::info!("session {} ended", sid);
        std::thread::spawn(move || session_call(session_url("end", "", &rid, &sid, "in")));
    }
}

/// Starts the checker at program start, so the licence is already known when the first connection arrives.
pub fn start() {
    ensure_started();
}

/// The message shown when a connection is refused for licence reasons.
pub const REFUSED: &str = "REMOTE licence is not active on this device. Please contact Innovate.";

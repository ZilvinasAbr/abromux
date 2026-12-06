//! Phone access, from the app's side: the server serves phones
//! (abromux_server::phone), the same as `abromux-server` on a Linux host.
//! The app keeps the settings (the config file's `"remote"`, Settings ›
//! Phone Access) and sends them to its server (`phone.configure`) when it
//! starts and whenever they change. What the server says about it
//! (`phone.status`) is kept here, asked again about once a second while
//! someone looks (the Settings page), so drawing never waits on a socket.

use crate::ipc;
use crate::settings::RemoteSettings;
use serde_json::{Value, json};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

/// The server's last `phone.status`, and when someone last read it.
static STATUS: Mutex<Option<Value>> = Mutex::new(None);
static READ_AT: Mutex<Option<Instant>> = Mutex::new(None);
/// Bumped whenever the status changes, for the Settings page.
static CHANGED: AtomicU64 = AtomicU64::new(0);
/// The settings last sent, so an unchanged reload sends nothing.
static SENT: Mutex<Option<Value>> = Mutex::new(None);
/// The settings to send: tried again until the server takes them.
static WANT: Mutex<Option<RemoteSettings>> = Mutex::new(None);
/// A thread is sending them: one at a time, so they arrive in order.
static SENDING: AtomicBool = AtomicBool::new(false);

/// The settings as `phone.json` has them.
fn settings_json(r: &RemoteSettings) -> Value {
    json!({
        "enabled": r.enabled,
        "allow": r.allow,
        "allMethods": r.all_methods,
        "keepAwake": r.keep_awake,
        "pushWhenIdle": r.push_when_idle,
        "pushPreview": r.push_preview,
        "port": r.port,
        "httpsPort": r.https_port,
    })
}

/// Send the settings to the server, waiting for its answer (the CLI).
/// When it can't take them, that's the status, for Settings to show.
pub fn configure(r: &RemoteSettings) -> Result<(), String> {
    let v = settings_json(r);
    match ipc::call("phone.configure", v.clone()) {
        Ok(st) => {
            *SENT.lock().unwrap() = Some(v);
            keep(st);
            Ok(())
        }
        Err(e) => {
            let e = format!("{e:#}");
            // A server from before phase 7 (it outlives the app while it
            // keeps terminals) doesn't serve phones.
            let why = if e.contains("phone.configure") || e.contains("unknown method") {
                "This Mac's abromux server is an older one, which doesn't serve phones. \
                 Phone access starts when it restarts: it keeps running while terminals \
                 are open, so restarting the Mac does it."
                    .to_string()
            } else {
                format!("The abromux server didn't take the settings: {e}")
            };
            if r.enabled {
                keep(json!({ "enabled": true, "error": why }));
            }
            Err(e)
        }
    }
}

/// At launch, once the control socket is up: the server serves as the
/// settings say, and the status starts being followed.
pub fn start(r: &RemoteSettings) {
    *SENT.lock().unwrap() = None;
    apply(r);
    std::thread::spawn(follow);
}

/// The settings changed (Settings, a reload, `abromux remote …`): send
/// them, if they're different.
pub fn apply(r: &RemoteSettings) {
    *WANT.lock().unwrap() = Some(r.clone());
    send();
}

/// Whether the server has the settings last wanted.
fn sent() -> bool {
    let want = WANT.lock().unwrap().as_ref().map(settings_json);
    want.is_none() || *SENT.lock().unwrap() == want
}

/// Send the settings last wanted, on a thread: one at a time, each time
/// the latest, until the server has them. A change made while one is on
/// its way (on, then off again at once) goes after it, not lost.
fn send() {
    if sent() || SENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        loop {
            let mut ok = true;
            while !sent() {
                let Some(r) = WANT.lock().unwrap().clone() else {
                    break;
                };
                if let Err(e) = configure(&r) {
                    // Again from `follow`, in a few seconds.
                    eprintln!("abromux remote: {e}");
                    ok = false;
                    break;
                }
            }
            SENDING.store(false, Ordering::SeqCst);
            // Changed after the last look, before letting go: this
            // thread sends it, unless another took over.
            if !ok || sent() || SENDING.swap(true, Ordering::SeqCst) {
                return;
            }
        }
    });
}

/// `tailscale serve` again, as the settings are (Settings' "Try Again").
pub fn retry() {
    std::thread::spawn(|| {
        if let Ok(st) = ipc::call("phone.retry", json!({})) {
            keep(st);
        }
    });
}

/// What the server says about phone access (`phone.status`): the last
/// answer, null before the first.
pub fn status() -> Value {
    *READ_AT.lock().unwrap() = Some(Instant::now());
    STATUS.lock().unwrap().clone().unwrap_or(Value::Null)
}

/// Counts changes to `status`, so a view can redraw when it moves.
pub fn changes() -> u64 {
    CHANGED.load(Ordering::Relaxed)
}

pub fn push_count() -> usize {
    status()["push_subscriptions"].as_u64().unwrap_or(0) as usize
}

/// A test notification to every phone that turned them on.
pub fn push_test() {
    std::thread::spawn(|| {
        let _ = ipc::call("phone.push", json!({ "action": "test" }));
    });
}

/// Forget every phone's notifications.
pub fn push_clear() {
    std::thread::spawn(|| {
        let _ = ipc::call("phone.push", json!({ "action": "clear" }));
        if let Ok(st) = ipc::call("phone.status", json!({})) {
            keep(st);
        }
    });
}

fn keep(st: Value) {
    let mut cur = STATUS.lock().unwrap();
    if cur.as_ref() != Some(&st) {
        *cur = Some(st);
        CHANGED.fetch_add(1, Ordering::Relaxed);
    }
}

/// Ask for the status about once a second while it's being read (and
/// once a minute otherwise, for what reads it without drawing it).
fn follow() {
    let mut last = Instant::now() - Duration::from_secs(3600);
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let watched = READ_AT
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5));
        // Not taken yet (an older server, or none yet): again, every few seconds.
        if !sent() && last.elapsed() >= Duration::from_secs(5) {
            last = Instant::now();
            send();
            continue;
        }
        if !watched && last.elapsed() < Duration::from_secs(60) {
            continue;
        }
        last = Instant::now();
        if let Ok(st) = ipc::call("phone.status", json!({})) {
            keep(st);
        }
    }
}

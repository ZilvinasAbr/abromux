//! This machine's abromux server, from the app's side (Settings › Server):
//! what it says about itself (`hello`: version, protocol, since when, how
//! many terminals), and restarting or stopping it.
//!
//! The server outlives the app, so after an app update it's still the old
//! one until it restarts. Restarting ends its terminals: the server waits
//! for the app to quit (so the session is saved as it was), ends them,
//! exits, and opens the app again, which starts a new server from its own
//! binary and brings the workspaces back.
//!
//! `hello` is asked on a thread about every 2 s while someone reads it, so
//! drawing never waits on the socket.

use abromux_term::hold;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::{
    Mutex, Once,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

static STATUS: Mutex<Option<Value>> = Mutex::new(None);
static READ_AT: Mutex<Option<Instant>> = Mutex::new(None);
static CHANGED: AtomicU64 = AtomicU64::new(0);
static FOLLOW: Once = Once::new();

/// One request on a new connection to the server's socket, and its reply
/// with the server's process (`pid`) put in if it doesn't say (older ones).
fn ask(req: Value) -> Result<Value, String> {
    let path = hold::socket_path();
    let conn = UnixStream::connect(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let peer = abromux_platform::process::peer_pid(&conn);
    conn.set_read_timeout(Some(Duration::from_secs(3))).ok();
    let mut w = conn.try_clone().map_err(|e| e.to_string())?;
    writeln!(w, "{req}").map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(conn)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let mut v: Value = serde_json::from_str(&line).map_err(|e| format!("{e}: {line:?}"))?;
    if v["ok"] != true {
        return Err(v["error"].as_str().unwrap_or("refused").to_string());
    }
    if v["pid"].is_null()
        && let Some(pid) = peer
    {
        v["pid"] = json!(pid);
    }
    Ok(v)
}

/// The server's last `hello`, or `{"error": ..}` when it didn't answer;
/// null before the first look.
pub fn status() -> Value {
    *READ_AT.lock().unwrap() = Some(Instant::now());
    FOLLOW.call_once(|| {
        std::thread::spawn(follow);
    });
    STATUS.lock().unwrap().clone().unwrap_or(Value::Null)
}

/// Counts changes to `status`, so a view can redraw when it moves.
pub fn changes() -> u64 {
    CHANGED.load(Ordering::Relaxed)
}

fn look() {
    let st = ask(json!({ "op": "hello" })).unwrap_or_else(|e| json!({ "error": e }));
    let mut cur = STATUS.lock().unwrap();
    if cur.as_ref() != Some(&st) {
        *cur = Some(st);
        CHANGED.fetch_add(1, Ordering::Relaxed);
    }
}

/// Ask while someone reads it (in the last few seconds).
fn follow() {
    loop {
        let watched = READ_AT
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5));
        if watched {
            look();
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// `major.minor.patch` of a version as `abromux version` prints it
/// (`0.63.0+890b026-dirty`), for comparing.
pub fn core(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.split(['+', '-']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((it.next()??, it.next()??, it.next()??))
}

/// How the server's version compares with this app's.
#[derive(Debug, PartialEq)]
pub enum Skew {
    Same,
    /// Same release, another build (a nightly, a dirty tree).
    OtherBuild,
    Older,
    Newer,
}

pub fn skew(server: &str, app: &str) -> Skew {
    if server == app {
        return Skew::Same;
    }
    match (core(server), core(app)) {
        (Some(s), Some(a)) if s < a => Skew::Older,
        (Some(s), Some(a)) if s > a => Skew::Newer,
        _ => Skew::OtherBuild,
    }
}

/// "2 days", "3 hours", "less than a minute": how long since `secs`.
pub fn since(started: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let s = now.saturating_sub(started);
    let unit = |n: u64, one: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {one}s")
        }
    };
    match s {
        0..60 => "less than a minute".into(),
        60..3600 => unit(s / 60, "minute"),
        3600..86400 => unit(s / 3600, "hour"),
        _ => unit(s / 86400, "day"),
    }
}

/// This app again: `open` on its bundle, else its binary.
fn app_argv() -> Vec<String> {
    match crate::update::bundle() {
        Some(app) => vec!["/usr/bin/open".into(), app.to_string_lossy().into_owned()],
        None => std::env::current_exe()
            .ok()
            .map(|e| e.to_string_lossy().into_owned())
            .into_iter()
            .collect(),
    }
}

/// Waits for this app to exit, then (with `kill`) ends the server and
/// waits for it, then runs what follows.
const AFTER_APP: &str = r#"app=$1; srv=$2; shift 2
while kill -0 "$app" 2>/dev/null; do sleep 0.2; done
if [ "$srv" != 0 ]; then
  kill -TERM "$srv" 2>/dev/null
  n=0; while kill -0 "$srv" 2>/dev/null && [ $n -lt 15 ]; do sleep 0.2; n=$((n+1)); done
  kill -KILL "$srv" 2>/dev/null
fi
[ $# -gt 0 ] && exec "$@""#;

/// `sh -c AFTER_APP` for this app, `server` (0: none to end) and `then`.
fn after_app(server: u32, then: Vec<String>) -> Vec<String> {
    let mut argv: Vec<String> = vec![
        "/bin/sh".into(),
        "-c".into(),
        AFTER_APP.into(),
        "sh".into(),
        std::process::id().to_string(),
        server.to_string(),
    ];
    argv.extend(then);
    argv
}

/// Have the server exit once this app has quit, ending its terminals, and
/// (`restart`) open the app again after. The caller quits the app next.
///
/// A server from before `shutdown` (the one an update leaves running)
/// answers `bad request`: then a detached shell waits for the app to go,
/// ends the server's process (its terminals with it) and opens the app.
pub fn shut_down(restart: bool) -> Result<(), String> {
    let then = if restart { app_argv() } else { Vec::new() };
    let req = json!({ "op": "shutdown", "after_app": true, "then": after_app(0, then.clone()) });
    match ask(req) {
        Ok(_) => Ok(()),
        Err(e) if e == "bad request" => {
            let pid = status()["pid"]
                .as_u64()
                .or_else(|| ask(json!({ "op": "hello" })).ok()?["pid"].as_u64())
                .ok_or("can't tell which process the server is")?;
            let argv = after_app(pid as u32, then);
            use std::os::unix::process::CommandExt as _;
            std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .process_group(0)
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("can't start the shell that stops it: {e}"))
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert_eq!(skew("0.63.0+890b026", "0.63.0+890b026"), Skew::Same);
        assert_eq!(skew("0.62.0", "0.63.0+890b026"), Skew::Older);
        assert_eq!(skew("0.62.9+abc", "0.63.0"), Skew::Older);
        assert_eq!(skew("0.64.0", "0.63.0"), Skew::Newer);
        assert_eq!(skew("0.63.0+aaa-dirty", "0.63.0+bbb"), Skew::OtherBuild);
        assert_eq!(skew("test", "0.63.0"), Skew::OtherBuild);
        assert_eq!(core("0.63.0+890b026-dirty"), Some((0, 63, 0)));
    }
}

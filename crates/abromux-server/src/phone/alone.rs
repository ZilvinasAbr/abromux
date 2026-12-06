//! The phone's terminals with no app on this machine (crate::alone has the
//! rest): `surface.stream`, typing (`surface.send_text`, `send_key`), the
//! size (`surface.own`) and `events.subscribe`, done over the server's own
//! socket, the way an app on another machine streams a terminal.
//!
//! A stream starts as the app's does (`{cols, rows, vt, fg, bg, owner}`:
//! the screen as the server's parser has it, or what it kept), then carries
//! `{"output": base64}` and `{"closed": true}`. Typing and sizing go through
//! one more streamed attach per terminal, kept for the phone's connection.

use super::{control_call, host};
use crate::ws;
use abromux_core::wire::{self, Size};
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;

/// The phone's methods done here.
pub const METHODS: &[&str] = &[
    "surface.stream",
    "surface.send_text",
    "surface.send_key",
    "surface.own",
    "events.subscribe",
];

/// Who sets each terminal's size (a phone's `client`), by the server's id.
static OWNERS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn owner_of(id: &str) -> Option<String> {
    OWNERS.lock().unwrap().as_ref()?.get(id).cloned()
}

/// The phones streaming each terminal (its streams' writers and
/// subscription numbers), so a size one sets reaches the others.
type Stream = (u64, ws::Writer, u64);
static STREAMS: Mutex<Option<HashMap<String, Vec<Stream>>>> = Mutex::new(None);
static NEXT_STREAM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Tell everyone streaming terminal `id` (as the app's streams do).
fn tell(id: &str, data: Value) {
    let streams = STREAMS.lock().unwrap();
    for (_, w, n) in streams.as_ref().and_then(|s| s.get(id)).into_iter().flatten() {
        let _ = w.text(&json!({ "sub": n, "data": data }).to_string());
    }
}

/// A phone connection's ways in to the terminals it types into.
#[derive(Default)]
pub struct Inputs(Mutex<HashMap<String, UnixStream>>);

impl Drop for Inputs {
    fn drop(&mut self) {
        for (_, s) in self.0.lock().unwrap().drain() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

impl Inputs {
    /// Send a frame to terminal `id`, attaching to it first if needed.
    fn send(&self, id: &str, client: &str, frame: &[u8]) -> Result<(), String> {
        let mut map = self.0.lock().unwrap();
        if let Some(s) = map.get_mut(id) {
            if s.write_all(frame).is_ok() {
                return Ok(());
            }
            map.remove(id);
        }
        let (mut s, _) = attach(id, client)?;
        s.write_all(frame).map_err(|e| e.to_string())?;
        // What it streams back isn't needed: read it so it never backs up.
        if let Ok(mut r) = s.try_clone() {
            std::thread::spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                while matches!(r.read(&mut buf), Ok(n) if n > 0) {}
            });
        }
        map.insert(id.to_string(), s);
        Ok(())
    }
}

/// The server's terminal surface `s` is (crate::alone's `phone.term`).
fn term(surface: &str, client: &str) -> Result<Value, String> {
    control_call("phone.term", json!({ "surface": surface, "client": client }))
}

/// A streamed attach to terminal `id`: the connection, and the screen so
/// far (the parser's, or what was kept).
fn attach(id: &str, client: &str) -> Result<(UnixStream, Vec<u8>), String> {
    let mut s = UnixStream::connect(host().socket.as_path()).map_err(|e| e.to_string())?;
    let req = json!({ "op": "attach", "id": id, "stream": true, "vt": true, "owner": client });
    writeln!(s, "{req}").map_err(|e| e.to_string())?;
    let mut line = Vec::new();
    let mut b = [0u8];
    while b[0] != b'\n' {
        if s.read(&mut b).map_err(|e| e.to_string())? == 0 {
            return Err("the server closed the connection".into());
        }
        line.push(b[0]);
    }
    let reply: Value = serde_json::from_slice(&line).unwrap_or_default();
    if reply["ok"] != true {
        return Err(reply["error"].as_str().unwrap_or("refused").to_string());
    }
    let len = |k: &str| reply[k].as_u64().unwrap_or(0) as usize;
    let mut screen = vec![0u8; len("screen")];
    let mut snapshot = vec![0u8; len("snapshot")];
    let mut backlog = vec![0u8; len("backlog")];
    s.read_exact(&mut screen)
        .and_then(|()| s.read_exact(&mut snapshot))
        .and_then(|()| s.read_exact(&mut backlog))
        .map_err(|e| e.to_string())?;
    // A parsed screen is the whole of it; else what the app left, then
    // what came since.
    if screen.is_empty() {
        screen = snapshot;
    }
    screen.extend_from_slice(&backlog);
    Ok((s, screen))
}

/// One of `METHODS` for a phone: its answer under the phone's `id`, and
/// for a subscription every message after it.
pub fn relay(
    method: &str,
    params: &Value,
    id: &Value,
    writer: &ws::Writer,
    subs: &Mutex<HashMap<u64, UnixStream>>,
    inputs: &Inputs,
) {
    let answer = |r: Result<Value, String>| {
        let v = match r {
            Ok(v) => json!({ "id": id, "ok": true, "result": v }),
            Err(e) => json!({ "id": id, "ok": false, "error": e }),
        };
        let _ = writer.text(&v.to_string());
    };
    let client = params["client"].as_str().unwrap_or("phone").to_string();
    let surface = params["surface"].as_str().unwrap_or_default();
    match method {
        "surface.stream" => {
            if let Err(e) = stream(surface, &client, id, writer, subs) {
                answer(Err(e));
            }
        }
        "surface.send_text" => answer((|| {
            let t = term(surface, &client)?;
            let text = params["text"].as_str().ok_or("missing text")?;
            let mut bytes = text.as_bytes().to_vec();
            if params["submit"] == true {
                bytes.push(b'\r');
            }
            let tid = t["id"].as_str().unwrap_or_default();
            inputs.send(tid, &client, &wire::frame(wire::INPUT, &bytes))?;
            Ok(json!({ "bytes": text.len() }))
        })()),
        "surface.send_key" => answer((|| {
            let t = term(surface, &client)?;
            let key = params["key"].as_str().ok_or("missing key")?;
            let bytes = key_bytes(key).ok_or_else(|| format!("bad key {key:?}"))?;
            let tid = t["id"].as_str().unwrap_or_default();
            inputs.send(tid, &client, &wire::frame(wire::INPUT, &bytes))?;
            Ok(json!({ "key": key }))
        })()),
        "surface.own" => answer((|| {
            let t = term(surface, &client)?;
            let tid = t["id"].as_str().unwrap_or_default().to_string();
            let cols = params["cols"].as_u64().ok_or("missing cols")?.clamp(2, 1000) as u16;
            let rows = params["rows"].as_u64().ok_or("missing rows")?.clamp(2, 1000) as u16;
            let take = params["take"] != false;
            // With no app here, the phone that asks last sets the size.
            // Deciding, resizing and noting the owner are one step: a
            // phone keeping its size can't undo another one's taking it.
            let mut guard = OWNERS.lock().unwrap();
            let owners = guard.get_or_insert_default();
            if take || owners.get(&tid) == Some(&client) {
                let size = Size {
                    cols,
                    rows,
                    width: 0,
                    height: 0,
                };
                inputs.send(&tid, &client, &wire::frame(wire::RESIZE, &size.encode()))?;
                let was = owners.insert(tid.clone(), client.clone());
                tell(&tid, json!({ "resize": [cols, rows] }));
                if was.as_deref() != Some(client.as_str()) {
                    tell(&tid, json!({ "owner": client }));
                }
            }
            let owner = owners.get(&tid).cloned();
            drop(guard);
            Ok(json!({ "owner": owner, "cols": cols, "rows": rows }))
        })()),
        "events.subscribe" => {
            if let Err(e) = events(id, writer, subs) {
                answer(Err(e));
            }
        }
        _ => answer(Err(format!("{method}: not here"))),
    }
}

/// `surface.stream` of a server terminal.
fn stream(
    surface: &str,
    client: &str,
    id: &Value,
    writer: &ws::Writer,
    subs: &Mutex<HashMap<u64, UnixStream>>,
) -> Result<(), String> {
    let t = term(surface, client)?;
    let tid = t["id"].as_str().unwrap_or_default().to_string();
    let (conn, screen) = attach(&tid, client)?;
    let start = json!({
        "cols": t["cols"],
        "rows": t["rows"],
        "alt": false,
        "vt": String::from_utf8_lossy(&screen),
        "fg": "#e8e6e3",
        "bg": "#1e1d1b",
        "cursor": null,
        "title": t["title"],
        "owner": owner_of(&tid),
        "client": client,
        "surface": surface,
    });
    let _ = writer.text(&json!({ "id": id, "ok": true, "result": start }).to_string());
    let Some(n) = id.as_u64() else {
        return Ok(());
    };
    if let Ok(c) = conn.try_clone() {
        subs.lock().unwrap().insert(n, c);
    }
    let key = NEXT_STREAM.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    STREAMS
        .lock()
        .unwrap()
        .get_or_insert_default()
        .entry(tid.clone())
        .or_default()
        .push((key, writer.clone(), n));
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut dec = wire::Decoder::default();
    let mut buf = vec![0u8; 64 * 1024];
    let mut conn = conn;
    let closed = 'read: loop {
        let got = match conn.read(&mut buf) {
            Ok(0) | Err(_) => break false,
            Ok(got) => got,
        };
        dec.push(&buf[..got]);
        let mut out = Vec::new();
        while let Ok(Some((kind, data))) = dec.next_frame() {
            match kind {
                wire::OUTPUT => out.extend_from_slice(&data),
                wire::EXIT => {
                    if !out.is_empty() {
                        let _ = writer.text(
                            &json!({ "sub": n, "data": { "output": b64.encode(&out) } }).to_string(),
                        );
                    }
                    break 'read true;
                }
                _ => {}
            }
        }
        if !out.is_empty()
            && writer
                .text(&json!({ "sub": n, "data": { "output": b64.encode(&out) } }).to_string())
                .is_err()
        {
            break false;
        }
    };
    if let Some(s) = STREAMS.lock().unwrap().as_mut()
        && let Some(v) = s.get_mut(&tid)
    {
        v.retain(|(k, _, _)| *k != key);
        if v.is_empty() {
            s.remove(&tid);
        }
    }
    if closed {
        let _ = writer.text(&json!({ "sub": n, "data": { "closed": true } }).to_string());
    }
    if subs.lock().unwrap().remove(&n).is_some() {
        let _ = writer.text(&json!({ "sub": n, "ended": true }).to_string());
    }
    Ok(())
}

/// `events.subscribe`: each change to the model, as an event the phone
/// refreshes on.
fn events(id: &Value, writer: &ws::Writer, subs: &Mutex<HashMap<u64, UnixStream>>) -> Result<(), String> {
    let mut s = UnixStream::connect(host().socket.as_path()).map_err(|e| e.to_string())?;
    writeln!(s, "{}", json!({ "op": "subscribe" })).map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(s.try_clone().map_err(|e| e.to_string())?).lines();
    // The model as it is: the phone asks for the tree itself.
    match lines.next() {
        Some(Ok(_)) => {}
        _ => return Err("the server closed the connection".into()),
    }
    let _ = writer.text(&json!({ "id": id, "ok": true, "result": { "subscribed": true } }).to_string());
    let Some(n) = id.as_u64() else {
        return Ok(());
    };
    subs.lock().unwrap().insert(n, s);
    for line in lines {
        let Ok(line) = line else { break };
        let ev: Value = serde_json::from_str(&line).unwrap_or_default();
        let kind = ev["event"]["event"].as_str().unwrap_or("workspace");
        if writer
            .text(&json!({ "sub": n, "data": { "event": format!("model.{kind}") } }).to_string())
            .is_err()
        {
            break;
        }
    }
    if subs.lock().unwrap().remove(&n).is_some() {
        let _ = writer.text(&json!({ "sub": n, "ended": true }).to_string());
    }
    Ok(())
}

/// A key the phone names (`enter`, `ctrl-c`, `up`, `shift-tab`...), as a
/// terminal reads it.
pub fn key_bytes(key: &str) -> Option<Vec<u8>> {
    let k = key.to_ascii_lowercase();
    Some(match k.as_str() {
        "enter" | "return" => b"\r".to_vec(),
        "tab" => b"\t".to_vec(),
        "shift-tab" => b"\x1b[Z".to_vec(),
        "escape" | "esc" => b"\x1b".to_vec(),
        "backspace" => b"\x7f".to_vec(),
        "delete" => b"\x1b[3~".to_vec(),
        "up" => b"\x1b[A".to_vec(),
        "down" => b"\x1b[B".to_vec(),
        "right" => b"\x1b[C".to_vec(),
        "left" => b"\x1b[D".to_vec(),
        "home" => b"\x1b[H".to_vec(),
        "end" => b"\x1b[F".to_vec(),
        "pageup" => b"\x1b[5~".to_vec(),
        "pagedown" => b"\x1b[6~".to_vec(),
        "space" => b" ".to_vec(),
        _ => {
            let c = k.strip_prefix("ctrl-")?;
            let mut ch = c.chars();
            let (Some(c), None) = (ch.next(), ch.next()) else {
                return None;
            };
            match c {
                'a'..='z' => vec![c as u8 - b'a' + 1],
                '@' | ' ' => vec![0],
                '[' => vec![0x1b],
                '\\' => vec![0x1c],
                ']' => vec![0x1d],
                _ => return None,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::key_bytes;

    #[test]
    fn keys_as_a_terminal_reads_them() {
        assert_eq!(key_bytes("enter").unwrap(), b"\r");
        assert_eq!(key_bytes("ctrl-c").unwrap(), [3]);
        assert_eq!(key_bytes("ctrl-d").unwrap(), [4]);
        assert_eq!(key_bytes("Up").unwrap(), b"\x1b[A");
        assert_eq!(key_bytes("shift-tab").unwrap(), b"\x1b[Z");
        assert!(key_bytes("ctrl-é").is_none());
        assert!(key_bytes("hyper-x").is_none());
    }
}

//! Phone access on `abromux-server` (src/phone), as on any server: with a
//! stand-in `tailscale` (this machine is box.tail1.ts.net, mine), the server
//! sets up `tailscale serve`, serves the phone app to me and not to others,
//! and relays the phone's calls over its WebSocket; with no app, it answers
//! them itself: workspaces and terminals made, streamed and typed into.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const HOST: &str = "box.tail1.ts.net";
const ORIGIN: &str = "https://box.tail1.ts.net:8443";

/// A fake `tailscale`: this machine is box.tail1.ts.net, me@example.com's;
/// `serve` is recorded in the file `served`.
fn fake_tailscale(dir: &Path) -> PathBuf {
    let script = format!(
        r#"#!/bin/sh
case "$1 $2" in
  "status --json") echo '{{"BackendState":"Running","Self":{{"DNSName":"{HOST}.","UserID":1}},"User":{{"1":{{"LoginName":"me@example.com"}}}}}}' ;;
  "serve status") if [ -f {dir}/served ]; then echo "{{\"Web\":{{\"{HOST}:8443\":{{\"Handlers\":{{\"/\":{{\"Proxy\":\"$(cat {dir}/served)\"}}}}}}}}}}"; else echo '{{}}'; fi ;;
  "serve --bg") echo "$4" > {dir}/served ;;
  "serve --https=8443") rm -f {dir}/served ;;
esac
"#,
        dir = dir.display()
    );
    let path = dir.join("tailscale");
    std::fs::write(&path, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn connect(port: u16) -> TcpStream {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(s) => {
                s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                return s;
            }
            Err(e) if Instant::now() > end => panic!("never listened: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// A GET as `tailscale serve` passes it on: with who's asking.
fn get(port: u16, path: &str, login: &str) -> String {
    let mut s = connect(port);
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nTailscale-User-Login: {login}\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out)
        .unwrap_or_else(|e| panic!("GET {path}: {e}; got {out:?}"));
    out
}

/// The phone app's WebSocket.
struct Ws {
    s: TcpStream,
    r: BufReader<TcpStream>,
    next: u64,
    /// Messages a call went past while waiting for its answer.
    skipped: std::collections::VecDeque<Value>,
}

impl Ws {
    fn open(port: u16, origin: &str) -> Result<Ws, String> {
        let s = connect(port);
        let mut w = s.try_clone().unwrap();
        write!(
            w,
            "GET /api/ws HTTP/1.1\r\nHost: {HOST}:8443\r\nOrigin: {origin}\r\n\
             Tailscale-User-Login: me@example.com\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        .unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            if r.read_line(&mut head).unwrap_or(0) == 0 {
                break;
            }
        }
        if !head.starts_with("HTTP/1.1 101") {
            return Err(head);
        }
        Ok(Ws { s, r, next: 0, skipped: Default::default() })
    }

    /// A masked text frame, as a browser sends.
    fn send(&mut self, v: &Value) {
        let msg = v.to_string().into_bytes();
        let mut frame = vec![0x81];
        match msg.len() {
            n if n < 126 => frame.push(0x80 | n as u8),
            n => {
                frame.push(0x80 | 126);
                frame.extend((n as u16).to_be_bytes());
            }
        }
        let mask = [7u8, 1, 9, 3];
        frame.extend(mask);
        frame.extend(msg.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.s.write_all(&frame).unwrap();
    }

    /// The next text message (one a call went past first).
    fn recv(&mut self) -> Value {
        if let Some(v) = self.skipped.pop_front() {
            return v;
        }
        loop {
            let mut h = [0u8; 2];
            self.r.read_exact(&mut h).expect("a frame");
            let len = match h[1] & 0x7F {
                126 => {
                    let mut b = [0u8; 2];
                    self.r.read_exact(&mut b).unwrap();
                    u16::from_be_bytes(b) as usize
                }
                127 => {
                    let mut b = [0u8; 8];
                    self.r.read_exact(&mut b).unwrap();
                    u64::from_be_bytes(b) as usize
                }
                n => n as usize,
            };
            let mut data = vec![0u8; len];
            self.r.read_exact(&mut data).unwrap();
            if h[0] & 0x0F == 0x1 {
                return serde_json::from_slice(&data).unwrap();
            }
        }
    }

    /// A call, and its answer (other messages before it are skipped).
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(&json!({ "id": id, "method": method, "params": params }));
        let mut past = vec![];
        let answer = loop {
            let v = self.recv();
            if v["id"] == id {
                break v;
            }
            past.push(v);
        };
        self.skipped.extend(past);
        answer
    }
}

/// A call on the server's control socket.
fn control(sock: &Path, method: &str, params: Value) -> Value {
    let mut s = std::os::unix::net::UnixStream::connect(sock).unwrap();
    writeln!(s, "{}", json!({ "id": 1, "method": method, "params": params })).unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// A server with phone access on, at `port`, and its folder.
fn phone_server(name: &str) -> (Server, PathBuf, u16) {
    let dir = std::env::temp_dir().join(format!("abx-phone-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let ts = fake_tailscale(&dir);
    // Each test its own port (they run at once).
    let slot = match name {
        "a" => 0,
        "b" => 1000,
        _ => 2000,
    };
    let port = 18_000 + (std::process::id() % 1000) as u16 + slot;
    std::fs::write(
        dir.join("phone.json"),
        // Alerts at once: the machine running the test is in use.
        json!({ "enabled": true, "port": port, "keepAwake": false, "pushWhenIdle": 0 }).to_string(),
    )
    .unwrap();
    // A stand-in curl: each push is a line in `pushed`, answered 201.
    let curl = dir.join("curl");
    std::fs::write(
        &curl,
        format!("#!/bin/sh\ncat >/dev/null\necho \"$@\" >> {}/pushed\nprintf 201\n", dir.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let server = Server(
        Command::new(env!("CARGO_BIN_EXE_abromux-server"))
            .args(["serve", "--no-idle-exit", "--socket"])
            .arg(dir.join("server.sock"))
            .env("ABROMUX_TAILSCALE", ts)
            .env("ABROMUX_CURL", curl)
            .env("SHELL", "/bin/sh")
            .spawn()
            .unwrap(),
    );
    (server, dir, port)
}

#[test]
fn a_server_serves_the_phone_app() {
    let (_server, dir, port) = phone_server("a");
    let control_sock = dir.join("abromux.sock");

    // It put itself on the tailnet.
    let end = Instant::now() + Duration::from_secs(10);
    while !dir.join("served").exists() {
        assert!(Instant::now() < end, "never ran tailscale serve");
        std::thread::sleep(Duration::from_millis(50));
    }
    let served = std::fs::read_to_string(dir.join("served")).unwrap();
    assert_eq!(served.trim(), format!("http://127.0.0.1:{port}"));

    // The page, and who it's for.
    let page = get(port, "/", "me@example.com");
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("manifest.webmanifest"), "{page}");
    assert!(get(port, "/sw.js", "me@example.com").starts_with("HTTP/1.1 200"));
    let info = get(port, "/api/info", "me@example.com");
    assert!(info.contains("\"app\":\"abromux server\""), "{info}");
    assert!(info.contains(HOST), "{info}");
    assert!(get(port, "/", "stranger@example.com").starts_with("HTTP/1.1 403"));

    // Its status, on the control socket.
    let st = control(&control_sock, "phone.status", json!({}));
    assert_eq!(st["result"]["url"], format!("{ORIGIN}/"), "{st}");
    assert_eq!(st["result"]["owner"], "me@example.com", "{st}");

    // The WebSocket: only from the page itself.
    assert!(Ws::open(port, "https://evil.example").is_err());
    let mut ws = Ws::open(port, ORIGIN).unwrap();
    let pong = ws.call("system.ping", json!({}));
    assert_eq!(pong["result"], "pong", "{pong}");
    // What a phone may not do.
    let no = ws.call("phone.set", json!({ "key": "enabled", "value": false }));
    assert!(no["error"].as_str().unwrap().contains("isn't allowed"), "{no}");

    // Turned off: off the tailnet, nothing listening.
    let off = control(&control_sock, "phone.set", json!({ "key": "enabled" }));
    assert_eq!(off["result"]["enabled"], false, "{off}");
    let end = Instant::now() + Duration::from_secs(10);
    while dir.join("served").exists() {
        assert!(Instant::now() < end, "still served");
        std::thread::sleep(Duration::from_millis(50));
    }
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("phone.json")).unwrap()).unwrap();
    assert_eq!(saved["enabled"], false);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The `{"sub":n,"data":…}` messages of subscription `n`, until `done`
/// says it has what it waited for.
fn until(ws: &mut Ws, n: u64, mut done: impl FnMut(&Value) -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < end, "never came");
        let v = ws.recv();
        if v["sub"] == n && done(&v["data"]) {
            return;
        }
    }
}

#[test]
fn with_no_app_the_server_answers_the_phone() {
    use base64::Engine as _;
    let (_server, dir, port) = phone_server("b");
    let mut ws = Ws::open(port, ORIGIN).unwrap();

    // Changes to come, as events.
    let ev = ws.call("events.subscribe", json!({}));
    assert_eq!(ev["ok"], true, "{ev}");
    let events = ev["id"].as_u64().unwrap();

    // A workspace, with a shell on this machine.
    let made = ws.call("workspace.create", json!({ "name": "from the phone", "focus": false }));
    let wref = made["result"]["ref"].as_str().unwrap_or_else(|| panic!("{made}")).to_string();
    until(&mut ws, events, |d| d["event"].as_str().is_some_and(|e| e.starts_with("model.")));
    let tree = ws.call("workspace.tree", json!({ "all": true }));
    let w = tree["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["ref"] == wref)
        .unwrap_or_else(|| panic!("{tree}"))
        .clone();
    assert_eq!(w["name"], "from the phone");
    let surface = w["panes"][0]["surfaces"][0]["ref"].as_str().unwrap().to_string();
    assert_eq!(w["panes"][0]["surfaces"][0]["type"], "terminal");

    // Its terminal: streamed, typed into, sized.
    let start = ws.call("surface.stream", json!({ "surface": surface }));
    assert_eq!(start["ok"], true, "{start}");
    assert!(start["result"]["vt"].is_string(), "{start}");
    let stream = start["id"].as_u64().unwrap();
    // A second phone on the same terminal hears the size the first sets.
    let mut other = Ws::open(port, ORIGIN).unwrap();
    let watching = other.call("surface.stream", json!({ "surface": surface }));
    let watching = watching["id"].as_u64().unwrap();
    let own = ws.call("surface.own", json!({ "surface": surface, "cols": 60, "rows": 20, "take": true }));
    assert!(own["result"]["owner"].as_str().is_some_and(|o| o.starts_with("phone:")), "{own}");
    until(&mut other, watching, |d| d["resize"] == json!([60, 20]));
    let typed = ws.call("surface.send_text", json!({ "surface": surface, "text": "echo from-the-phone-$((6*7))", "raw": true }));
    assert_eq!(typed["ok"], true, "{typed}");
    let key = ws.call("surface.send_key", json!({ "surface": surface, "key": "enter" }));
    assert_eq!(key["ok"], true, "{key}");
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut seen = Vec::new();
    until(&mut ws, stream, |d| {
        if let Some(o) = d["output"].as_str() {
            seen.extend(b64.decode(o).unwrap());
        }
        String::from_utf8_lossy(&seen).contains("from-the-phone-42")
    });
    // Keys typed fast, each its own call without waiting: they arrive in
    // the order they were typed.
    for (i, ch) in "echo in-order-$((2*3))\r".chars().enumerate() {
        ws.send(&json!({ "id": 9000 + i, "method": "surface.send_text",
                         "params": { "surface": surface, "text": ch.to_string(), "raw": true } }));
    }
    until(&mut ws, stream, |d| {
        if let Some(o) = d["output"].as_str() {
            seen.extend(b64.decode(o).unwrap());
        }
        String::from_utf8_lossy(&seen).contains("in-order-6")
    });

    // Tabs [first, b, c] with b active: closing the first keeps b active.
    let b = ws.call("surface.create", json!({ "workspace": wref, "type": "terminal" }));
    let b = b["result"]["ref"].as_str().unwrap().to_string();
    let c = ws.call("surface.create", json!({ "workspace": wref, "type": "terminal", "focus": false }));
    let c = c["result"]["ref"].as_str().unwrap().to_string();
    let tree = ws.call("workspace.tree", json!({ "workspace": wref }));
    assert_eq!(tree["result"][0]["panes"][0]["surfaces"][1]["active"], true, "{tree}");
    // (the first stays: it's the one the rest of this test types into)
    let closed = ws.call("surface.close", json!({ "surface": c }));
    assert_eq!(closed["ok"], true, "{closed}");
    let tree = ws.call("workspace.tree", json!({ "workspace": wref }));
    let tabs = tree["result"][0]["panes"][0]["surfaces"].as_array().unwrap().clone();
    let active: Vec<_> = tabs.iter().filter(|t| t["active"] == true).map(|t| t["ref"].clone()).collect();
    assert_eq!(active, vec![json!(b)], "{tree}");
    ws.call("surface.close", json!({ "surface": b }));

    // A second tab, then closed: the tab and its terminal go.
    let tab = ws.call("surface.create", json!({ "workspace": wref, "type": "terminal", "focus": false }));
    let tref = tab["result"]["ref"].as_str().unwrap_or_else(|| panic!("{tab}")).to_string();
    let tree = ws.call("workspace.tree", json!({ "workspace": wref }));
    assert_eq!(tree["result"][0]["panes"][0]["surfaces"].as_array().unwrap().len(), 2, "{tree}");
    let closed = ws.call("surface.close", json!({ "surface": tref }));
    assert_eq!(closed["ok"], true, "{closed}");
    let tree = ws.call("workspace.tree", json!({ "workspace": wref }));
    assert_eq!(tree["result"][0]["panes"][0]["surfaces"].as_array().unwrap().len(), 1, "{tree}");

    // Workspace folders are the server's (its commands); init.lua's
    // actions aren't.
    let names: Vec<Value> = ws.call("action.list", json!({}))["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].clone())
        .collect();
    assert_eq!(
        names,
        vec![json!("new_workspace_folder"), json!("clean_up_workspace_folder")]
    );
    // The palette's commands, from the phone.
    let list = ws.call("command.list", json!({ "workspace": wref }));
    assert!(list.to_string().contains("\"tab.new\""), "{list}");
    let renamed = ws.call(
        "command.run",
        json!({ "command": "workspace.rename", "workspace": wref, "input": "Phone named" }),
    );
    assert_eq!(renamed["ok"], true, "{renamed}");
    let tree = ws.call("workspace.tree", json!({ "workspace": wref }));
    assert_eq!(tree["result"][0]["name"], "Phone named", "{tree}");
    let browser = ws.call("surface.create", json!({ "workspace": wref, "type": "browser" }));
    assert!(browser["error"].as_str().unwrap().contains("AbroMux app"), "{browser}");

    // The shell ends (exit): its workspace goes with its last tab.
    ws.call("surface.send_text", json!({ "surface": surface, "text": "exit\r", "raw": true }));
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let tree = ws.call("workspace.tree", json!({ "all": true }));
        if !tree["result"].as_array().unwrap().iter().any(|w| w["ref"] == wref) {
            break;
        }
        assert!(Instant::now() < end, "still there: {tree}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A POST from the page, as `tailscale serve` passes it on.
fn post(port: u16, path: &str, body: &Value) -> String {
    let mut s = connect(port);
    let body = body.to_string();
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: {HOST}:8443\r\nOrigin: {ORIGIN}\r\n\
         Tailscale-User-Login: me@example.com\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn with_no_app_the_server_pushes_its_notifications() {
    use base64::Engine as _;
    let (_server, dir, port) = phone_server("c");
    // A phone that turned alerts on (its keys, as a browser makes them).
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).unwrap();
    let key = loop {
        if let Ok(k) = p256::SecretKey::from_slice(&seed) {
            break k;
        }
        seed[0] = seed[0].wrapping_add(1);
    };
    use p256::elliptic_curve::sec1::ToEncodedPoint as _;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let p256dh = b64.encode(key.public_key().to_encoded_point(false).as_bytes());
    let auth = b64.encode([7u8; 16]);
    let r = post(
        port,
        "/api/push/subscribe",
        &json!({ "endpoint": "https://push.example/phone-1", "keys": { "p256dh": p256dh, "auth": auth } }),
    );
    assert!(r.contains("\"ok\":true"), "{r}");

    // An agent on this host says it's done; no app is here to show it.
    let n = control(
        &dir.join("abromux.sock"),
        "notification.create",
        json!({ "title": "Build done", "body": "all green" }),
    );
    assert_eq!(n["ok"], true, "{n}");
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let pushed = std::fs::read_to_string(dir.join("pushed")).unwrap_or_default();
        if pushed.contains("https://push.example/phone-1") {
            assert!(pushed.contains("aes128gcm"), "{pushed}");
            break;
        }
        assert!(Instant::now() < end, "never pushed");
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

//! Phone access on `abromux-server` (src/phone), as on any server: with a
//! stand-in `tailscale` (this machine is box.tail1.ts.net, mine), the server
//! sets up `tailscale serve`, serves the phone app to me and not to others,
//! and relays the phone's calls over its WebSocket.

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
        Ok(Ws { s, r, next: 0 })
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

    /// The next text message.
    fn recv(&mut self) -> Value {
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
        loop {
            let v = self.recv();
            if v["id"] == id {
                return v;
            }
        }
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
    let port = 18_000 + (std::process::id() % 1000) as u16 + if name == "b" { 1000 } else { 0 };
    std::fs::write(
        dir.join("phone.json"),
        json!({ "enabled": true, "port": port, "keepAwake": false }).to_string(),
    )
    .unwrap();
    let server = Server(
        Command::new(env!("CARGO_BIN_EXE_abromux-server"))
            .args(["serve", "--no-idle-exit", "--socket"])
            .arg(dir.join("server.sock"))
            .env("ABROMUX_TAILSCALE", ts)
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

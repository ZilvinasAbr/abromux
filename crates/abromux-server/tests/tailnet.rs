//! `abromux-server --tailnet`, with a stand-in `tailscale` that says the
//! tailnet address is 127.0.0.1 and who's calling: the raw protocol for the
//! owner, a browser told where the phone app is, and a stranger refused.

use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// A fake `tailscale`: this machine belongs to me@example.com, and the
/// caller is whoever the file `who` names.
fn fake_tailscale(dir: &Path) {
    let script = format!(
        r#"#!/bin/sh
case "$1" in
  ip) echo 127.0.0.1 ;;
  status) echo '{{"Self":{{"UserID":1}},"User":{{"1":{{"LoginName":"me@example.com"}}}}}}' ;;
  whois) echo "{{\"UserProfile\":{{\"LoginName\":\"$(cat {dir}/who)\"}},\"Node\":{{\"Tags\":[]}}}}" ;;
esac
"#,
        dir = dir.display()
    );
    let path = dir.join("tailscale");
    std::fs::write(&path, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn connect(port: u16) -> TcpStream {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(s) => {
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                return s;
            }
            Err(e) if Instant::now() > end => panic!("never listened: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn get(port: u16, path: &str) -> String {
    let mut s = connect(port);
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out)
        .unwrap_or_else(|e| panic!("GET {path}: {e}; got {out:?}"));
    out
}

#[test]
fn on_the_tailnet() {
    let dir = std::env::temp_dir().join(format!("abx-tailnet-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    fake_tailscale(&dir);
    std::fs::write(dir.join("who"), "me@example.com").unwrap();
    let port = 17_000 + (std::process::id() % 1000) as u16;
    let sock = dir.join("server.sock");
    let _server = Server(
        Command::new(env!("CARGO_BIN_EXE_abromux-server"))
            .args(["serve", "--socket"])
            .arg(&sock)
            .args(["--tailnet", &port.to_string()])
            .env("ABROMUX_TAILSCALE", dir.join("tailscale"))
            .spawn()
            .unwrap(),
    );

    // The raw protocol, as an app at tailnet://host speaks it.
    let mut s = connect(port);
    writeln!(s, "{}", json!({ "op": "hello" })).unwrap();
    let mut line = String::new();
    BufReader::new(s.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.contains("\"protocol\":"), "{line}");

    // A browser on this port is told where the phone app is: here, with
    // phone access off, that it's off.
    let page = get(port, "/");
    assert!(page.starts_with("HTTP/1.1 404"), "{page}");
    assert!(page.contains("abromux remote enable"), "{page}");

    // Someone else on the tailnet isn't let in.
    std::fs::write(dir.join("who"), "stranger@example.com").unwrap();
    assert!(get(port, "/").starts_with("HTTP/1.1 403"));
    let mut s = connect(port);
    writeln!(s, "{}", json!({ "op": "hello" })).unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    assert!(line.contains("isn't let in"), "{line}");
    let _ = std::fs::remove_dir_all(&dir);
}

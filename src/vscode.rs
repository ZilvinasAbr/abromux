//! VS Code tabs: VS Code in a built-in browser tab, for `"editor":
//! { "program": "vscode" }`.
//!
//! The editor is code-server (Coder's MIT build of VS Code for the
//! browser), downloaded the first time a VS Code tab opens. Its release
//! carries the Node it was built for, so nothing depends on which Node, if
//! any, the machine has. It goes under the support folder by version
//! ([`VERSION`]), and other versions there are removed once it's in.
//!
//! One server runs for all VS Code tabs, on a free port of 127.0.0.1, with
//! its own settings and extensions under the support folder. It asks for a
//! password, a random one per run: code-server takes any non-argon
//! `HASHED_PASSWORD` as a legacy hash and lets in a session cookie equal to
//! it, so the tab sets that cookie before loading the page. Other users of
//! the machine, and web pages rebinding a name to 127.0.0.1, get the login
//! page. The server stops when the app quits, and on its own after
//! [`IDLE_SECS`] with no tab connected (as when the app crashed).
//!
//! A tab's address is `abromux-vscode://localhost/<folder>[?file=…&line=…]`,
//! which the session saves: the server's port changes from run to run.

use std::{
    fmt::Write as _,
    io::Read as _,
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

/// The code-server release VS Code tabs run. Moving it downloads the new
/// one the next time a tab opens.
pub const VERSION: &str = "4.151.0";

pub const SCHEME: &str = "abromux-vscode";
const PREFIX: &str = "abromux-vscode://localhost";

/// code-server's session cookie.
pub const COOKIE: &str = "code-server-session";

/// How long the server runs with no tab connected.
const IDLE_SECS: u32 = 1800;

/// What a VS Code tab opens.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// The folder VS Code opens as its workspace.
    pub folder: PathBuf,
    /// A file in it to show, at `line` (1-based) if given.
    pub file: Option<PathBuf>,
    pub line: Option<u32>,
}

impl Target {
    pub fn folder(folder: &Path) -> Self {
        Target {
            folder: folder.into(),
            file: None,
            line: None,
        }
    }
}

pub fn is_vscode_url(url: &str) -> bool {
    url.starts_with(SCHEME) && url[SCHEME.len()..].starts_with(':')
}

fn push_encoded(out: &mut String, s: &str, keep: &[u8]) {
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || keep.contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
}

fn decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(h) = s.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(h, 16)
        {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The value of `key` in a URL's query (`a=1&b=2`), decoded.
fn query_get(query: &str, key: &str) -> Option<String> {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
        .and_then(decode)
}

/// The tab address for `t`.
pub fn tab_url(t: &Target) -> String {
    let mut out = String::from(PREFIX);
    push_encoded(&mut out, &t.folder.to_string_lossy(), b"/-_.~");
    if let Some(f) = &t.file {
        out.push_str("?file=");
        push_encoded(&mut out, &f.to_string_lossy(), b"/-_.~");
        if let Some(l) = t.line {
            let _ = write!(out, "&line={l}");
        }
    }
    out
}

/// What a tab address opens. None if it isn't one, or its folder isn't an
/// absolute path.
pub fn parse(url: &str) -> Option<Target> {
    let rest = url.strip_prefix(SCHEME)?.strip_prefix("://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let folder = PathBuf::from(decode(path.split('#').next()?)?);
    let file = query_get(query, "file")
        .map(PathBuf::from)
        .filter(|f| f.is_absolute());
    let line = file
        .as_ref()
        .and_then(|_| query_get(query, "line")?.parse().ok());
    folder
        .is_absolute()
        .then_some(Target { folder, file, line })
}

/// The server's page for `t` on `port`: the folder, and the file to open
/// in it through VS Code's `payload` (`gotoLineMode` reads `:line` off the
/// path).
pub fn server_url(port: u16, t: &Target) -> String {
    let mut out = format!("http://127.0.0.1:{port}/?folder=");
    push_encoded(&mut out, &t.folder.to_string_lossy(), b"/-_.~");
    if let Some(f) = &t.file {
        let mut path = f.to_string_lossy().into_owned();
        if let Some(l) = t.line {
            let _ = write!(path, ":{l}");
        }
        let uri = format!("vscode-remote://127.0.0.1:{port}{path}");
        let mut payload = serde_json::json!([["openFile", uri]]);
        if t.line.is_some() {
            payload
                .as_array_mut()
                .expect("array")
                .push(serde_json::json!(["gotoLineMode", "true"]));
        }
        out.push_str("&payload=");
        push_encoded(&mut out, &payload.to_string(), b"-_.~");
    }
    out
}

/// The tab address for a page of the running server (one VS Code opened
/// with `window.open`, as for Open Folder), so it opens as a VS Code tab.
pub fn tab_url_for_server_page(url: &str) -> Option<String> {
    let port = running().map(|(p, _)| p)?;
    let rest = url.strip_prefix(&format!("http://127.0.0.1:{port}/"))?;
    let query = rest.split_once('?')?.1;
    let folder = PathBuf::from(query_get(query, "folder")?);
    folder
        .is_absolute()
        .then(|| tab_url(&Target::folder(&folder)))
}

/// `support/vscode`: the server's releases, settings and extensions.
fn root() -> PathBuf {
    crate::channel::support_dir().join("vscode")
}

fn install_dir() -> PathBuf {
    root().join("server").join(VERSION)
}

fn launcher(dir: &Path) -> PathBuf {
    dir.join("bin").join("code-server")
}

/// The release for this machine, as code-server names it.
fn asset() -> Result<String, String> {
    let os = if abromux_platform::MACOS {
        "macos"
    } else {
        "linux"
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        a => return Err(format!("code-server has no release for {a}")),
    };
    Ok(format!("code-server-{VERSION}-{os}-{arch}.tar.gz"))
}

pub fn installed() -> bool {
    launcher(&install_dir()).is_file()
}

/// Download and unpack [`VERSION`] if it isn't here yet. `progress` hears
/// how many bytes have come so far, now and then. Blocking.
pub fn install(progress: impl Fn(u64)) -> Result<PathBuf, String> {
    let dir = install_dir();
    if launcher(&dir).is_file() {
        return Ok(dir);
    }
    let asset = asset()?;
    let url = format!("https://github.com/coder/code-server/releases/download/v{VERSION}/{asset}");
    let servers = root().join("server");
    std::fs::create_dir_all(&servers).map_err(|e| format!("{}: {e}", servers.display()))?;
    let part = servers.join(format!("{VERSION}.partial"));
    let tarball = servers.join(format!("{VERSION}.tar.gz"));
    let _ = std::fs::remove_dir_all(&part);
    let _ = std::fs::remove_file(&tarball);

    let mut curl = Command::new("curl")
        .args(["-fsSL", "--retry", "2", "-o"])
        .arg(&tarball)
        .arg(&url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't run curl: {e}"))?;
    let status = loop {
        if let Some(s) = curl.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        progress(std::fs::metadata(&tarball).map_or(0, |m| m.len()));
        std::thread::sleep(Duration::from_millis(250));
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(mut e) = curl.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        let _ = std::fs::remove_file(&tarball);
        return Err(format!("couldn't download {url}: {}", err.trim()));
    }

    std::fs::create_dir_all(&part).map_err(|e| e.to_string())?;
    let out = Command::new("tar")
        .arg("-xzf")
        .arg(&tarball)
        .arg("-C")
        .arg(&part)
        .args(["--strip-components", "1"])
        .output()
        .map_err(|e| format!("couldn't run tar: {e}"))?;
    let _ = std::fs::remove_file(&tarball);
    if !out.status.success() || !launcher(&part).is_file() {
        let _ = std::fs::remove_dir_all(&part);
        return Err(format!(
            "couldn't unpack {asset}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    std::fs::rename(&part, &dir).map_err(|e| e.to_string())?;
    // Older releases aren't run again.
    if let Ok(entries) = std::fs::read_dir(&servers) {
        for e in entries.flatten() {
            if e.file_name() != VERSION {
                let p = e.path();
                let _ = if p.is_dir() {
                    std::fs::remove_dir_all(&p)
                } else {
                    std::fs::remove_file(&p)
                };
            }
        }
    }
    Ok(dir)
}

struct Server {
    child: Child,
    port: u16,
    token: String,
}

static SERVER: Mutex<Option<Server>> = Mutex::new(None);

/// Held while a server is installed and started, so tabs opening together
/// share one.
static LAUNCH: Mutex<()> = Mutex::new(());

/// The running server's port and password, if it still runs.
pub fn running() -> Option<(u16, String)> {
    let mut s = SERVER.lock().ok()?;
    let alive = s
        .as_mut()
        .is_some_and(|s| matches!(s.child.try_wait(), Ok(None)));
    if !alive {
        *s = None;
    }
    s.as_ref().map(|s| (s.port, s.token.clone()))
}

fn random_hex(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut bytes);
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn free_port() -> Result<u16, String> {
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    Ok(l.local_addr().map_err(|e| e.to_string())?.port())
}

/// Settings a new VS Code starts with: no welcome page, tips, telemetry,
/// update checks or AI panel, and light or dark as the app is. Written
/// once; the user's changes stay.
const DEFAULT_SETTINGS: &str = r#"{
    "workbench.startupEditor": "none",
    "workbench.tips.enabled": false,
    "workbench.enableExperiments": false,
    "workbench.secondarySideBar.defaultVisibility": "hidden",
    "window.autoDetectColorScheme": true,
    "telemetry.telemetryLevel": "off",
    "update.mode": "none",
    "security.workspace.trust.enabled": false,
    "chat.disableAIFeatures": true
}
"#;

/// The running server's port and password, starting it (and installing it)
/// first if need be. Blocking.
pub fn ensure_running(progress: impl Fn(u64)) -> Result<(u16, String), String> {
    let _launch = LAUNCH.lock().map_err(|_| "a VS Code launch failed")?;
    if let Some(r) = running() {
        return Ok(r);
    }
    let dir = install(progress)?;
    let root = root();
    let data = root.join("data");
    let user = data.join("User");
    std::fs::create_dir_all(&user).map_err(|e| e.to_string())?;
    let settings = user.join("settings.json");
    if !settings.exists() {
        let _ = std::fs::write(&settings, DEFAULT_SETTINGS);
    }
    // Its own (empty) config file, so ~/.config/code-server's doesn't
    // change how it listens or logs in.
    let config = root.join("config.yaml");
    if !config.exists() {
        let _ = std::fs::write(&config, "");
    }
    let log = std::fs::File::create(root.join("server.log")).map_err(|e| e.to_string())?;
    let port = free_port()?;
    let token = random_hex(24);

    // Through the login shell, so extensions and language servers find
    // what a terminal would (cargo, go, node…) on its PATH.
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let mut cmd = Command::new(shell);
    cmd.arg("-lc")
        .arg("exec \"$0\" \"$@\"")
        .arg(launcher(&dir))
        .arg("--config")
        .arg(&config)
        .arg("--bind-addr")
        .arg(format!("127.0.0.1:{port}"))
        .args(["--auth", "password"])
        .arg("--user-data-dir")
        .arg(&data)
        .arg("--extensions-dir")
        .arg(root.join("extensions"))
        // VS Code's storage shared between its builds would otherwise be
        // ~/.vscode-oss-shared.
        .arg("--vscode-option")
        .arg(format!("shared-data-dir={}", root.join("shared").display()))
        .args([
            "--disable-telemetry",
            "--disable-update-check",
            "--disable-workspace-trust",
            "--disable-getting-started-override",
            "--ignore-last-opened",
        ])
        .arg("--idle-timeout-seconds")
        .arg(IDLE_SECS.to_string())
        .arg("--app-name")
        .arg(crate::channel::app_name())
        .env("HASHED_PASSWORD", &token)
        .env_remove("PASSWORD")
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    // Terminals' variables would tie VS Code's own terminals to the shell
    // the app happened to be started from.
    for k in ["ABROMUX_SURFACE_ID", "ABROMUX_WORKSPACE_ID", "TERM_PROGRAM"] {
        cmd.env_remove(k);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("couldn't start code-server: {e}"))?;

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let start = Instant::now();
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "code-server exited ({status}); see {}",
                root.join("server.log").display()
            ));
        }
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            break;
        }
        if start.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            return Err("code-server didn't start listening within a minute".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let r = (port, token.clone());
    if let Ok(mut s) = SERVER.lock() {
        *s = Some(Server { child, port, token });
    }
    Ok(r)
}

/// Stop the server, as the app quits.
pub fn stop() {
    let Ok(mut s) = SERVER.lock() else {
        return;
    };
    if let Some(mut s) = s.take() {
        // TERM lets code-server stop the VS Code server and extension
        // hosts it started.
        let pid = s.child.id() as libc::pid_t;
        unsafe { libc::kill(pid, libc::SIGTERM) };
        let _ = s.child.try_wait();
    }
}

/// The cookie that logs the tab in, for `PageBackend::set_cookies`.
pub fn cookie_json(token: &str) -> String {
    serde_json::json!([{
        "name": COOKIE,
        "value": token,
        "domain": "127.0.0.1",
        "path": "/",
        "expires": -1.0,
        "secure": false,
        "httpOnly": true,
        "sameSite": "Lax",
    }])
    .to_string()
}

/// Run in a VS Code tab's page before VS Code's own scripts. VS Code in a
/// browser leaves keys the browser keeps (⌘W, ⌘N, ⌘T…) alone unless it's
/// an installed web app; here nothing keeps them, so it's told it is one.
pub const PAGE_SCRIPT: &str = r#"(() => {
  const real = window.matchMedia.bind(window);
  window.matchMedia = (q) =>
    /display-mode:\s*standalone/.test(String(q)) ? real("(min-width: 0px)") : real(q);
})();"#;

/// Keys the app keeps in a VS Code tab; VS Code gets the others first
/// (`PageOptions::page_keys_first`). Tabs, panes and workspaces: what moves
/// you out of the editor.
pub const APP_KEYS: &[&str] = &[
    "cmd-t",
    "cmd-n",
    "cmd-q",
    "cmd-h",
    "cmd-m",
    "cmd-`",
    "cmd-1",
    "cmd-2",
    "cmd-3",
    "cmd-4",
    "cmd-5",
    "cmd-6",
    "cmd-7",
    "cmd-8",
    "cmd-9",
    "ctrl-1",
    "ctrl-2",
    "ctrl-3",
    "ctrl-4",
    "ctrl-5",
    "ctrl-6",
    "ctrl-7",
    "ctrl-8",
    "ctrl-9",
    "shift-cmd-{",
    "shift-cmd-}",
    "ctrl-tab",
    "ctrl-shift-tab",
    "alt-cmd-left",
    "alt-cmd-right",
    "alt-cmd-up",
    "alt-cmd-down",
    "shift-cmd-i",
    "shift-cmd-t",
    "alt-cmd-y",
];

/// A page standing in while the server downloads or starts.
pub fn status_page(title: &str, detail: &str, dark: bool) -> String {
    let (bg, fg, dim) = if dark {
        ("#1e1e1e", "#e6e6e6", "#9a9a9a")
    } else {
        ("#ffffff", "#1e1e1e", "#6a6a6a")
    };
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let html = format!(
        "<!doctype html><meta charset=utf-8><title>VS Code</title>\
         <body style=\"margin:0;height:100vh;display:flex;flex-direction:column;\
         align-items:center;justify-content:center;background:{bg};color:{fg};\
         font:13px -apple-system,system-ui,sans-serif\">\
         <div id=t style=\"font-size:15px;margin-bottom:6px\">{}</div>\
         <div id=d style=\"color:{dim};max-width:36em;text-align:center;white-space:pre-wrap\">{}</div>",
        esc(title),
        esc(detail)
    );
    let mut url = String::from("data:text/html;charset=utf-8,");
    push_encoded(&mut url, &html, b"-_.~=:;,/");
    url
}

/// JS that changes the status page's text.
pub fn status_update_js(title: &str, detail: &str) -> String {
    format!(
        "(()=>{{const t=document.getElementById('t'),d=document.getElementById('d');\
         if(t)t.textContent={};if(d)d.textContent={};}})()",
        serde_json::Value::from(title),
        serde_json::Value::from(detail)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_urls_round_trip() {
        let t = Target {
            folder: "/Users/me/My Code/app".into(),
            file: Some("/Users/me/My Code/app/src/main.rs".into()),
            line: Some(12),
        };
        let url = tab_url(&t);
        assert!(is_vscode_url(&url));
        assert_eq!(parse(&url), Some(t));
        let f = Target::folder(Path::new("/tmp/x?y&z"));
        assert_eq!(parse(&tab_url(&f)), Some(f));
    }

    #[test]
    fn relative_folders_are_refused() {
        assert_eq!(parse("abromux-vscode://localhostrelative"), None);
        assert_eq!(parse("https://example.com/"), None);
    }

    #[test]
    fn server_url_opens_the_file_at_its_line() {
        let t = Target {
            folder: "/w".into(),
            file: Some("/w/a b.rs".into()),
            line: Some(3),
        };
        let url = server_url(4000, &t);
        assert!(url.starts_with("http://127.0.0.1:4000/?folder=/w&payload="));
        let payload = decode(url.split("payload=").nth(1).unwrap()).unwrap();
        let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(v[0][1], "vscode-remote://127.0.0.1:4000/w/a b.rs:3");
        assert_eq!(v[1][0], "gotoLineMode");
    }

    #[test]
    fn cookie_is_the_password() {
        let v: serde_json::Value = serde_json::from_str(&cookie_json("abc")).unwrap();
        assert_eq!(v[0]["name"], COOKIE);
        assert_eq!(v[0]["value"], "abc");
    }
}

//! Phone access: the phone app (`web/`, a web app to add to the Home
//! Screen), served by every abromux server the same way, the Mac app's own
//! and `abromux-server` on a Linux host alike, so a phone connects to
//! either (docs/server-plan.md, phase 7). As Rex does with `tailscale
//! serve`, the network and who's asking are Tailscale's job:
//!
//! - The server listens on a loopback port only (`port`, 7298; the
//!   nightly's 7299). `tailscale serve` puts it on the tailnet at
//!   `https://<machine>.<tailnet>.ts.net:8443` (the nightly's 10000), with
//!   Tailscale's certificate, and adds `Tailscale-User-Login` to every
//!   request: the tailnet user the phone is signed in as. The server sets
//!   that up itself while phone access is on, and takes it down when it's
//!   turned off.
//! - A request is served only when that login is the machine's own
//!   Tailscale user or in `allow`. Without the header (anything that isn't
//!   `tailscale serve`) nothing is. WebSockets and POSTs must also come from
//!   the page's own origin, so another site open on the phone can't use it.
//!
//! What it serves: the phone app, and `/api/ws`, a WebSocket that relays
//! calls to the server's control socket, as `abromux` does:
//! `{"id":1,"method":"workspace.tree"}` → `{"id":1,"ok":true,"result":…}`.
//! Subscriptions (`events.subscribe`, `surface.stream`) answer the same way
//! and then carry `{"sub":id,"data":…}` per line until `{"cancel":id}`.
//! Only some methods pass (`allowed`): no browser automation (your
//! logged-in browser), files, quitting or agent reports.
//!
//! While it runs, a watcher follows the notifications and sends them to the
//! phones that turned notifications on (push.rs), when no phone has the app
//! open and nobody is using the machine, and keeps a Mac from sleeping
//! while an agent is working (`keep_awake`).
//!
//! The settings are `phone.json` beside the server's socket, changed with
//! `phone.*` methods: `abromux remote …`, and on a Mac the app's Settings ›
//! Phone Access, which sends its settings (`phone.configure`) at launch and
//! whenever they change. The push keys and the phones that subscribed are
//! `push.json` beside it.

mod alone;
pub mod apns;
pub mod push;
pub mod tailscale;
mod upload;
mod web;

use crate::{http, ws};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

/// The server serving phones: what it's called, and where its files are.
#[derive(Clone, Debug)]
pub struct Host {
    /// What the phone app and its notifications call it: `AbroMux`,
    /// `AbroMux Nightly`, `abromux server`.
    pub name: String,
    /// The program's version, as `abromux version` prints it.
    pub version: String,
    /// The nightly's ports and icons.
    pub nightly: bool,
    /// Its folder: `phone.json` and `push.json` go here.
    pub dir: PathBuf,
    /// Its control socket, which the phone's calls go to.
    pub control: PathBuf,
    /// Its own socket: streaming terminals with no app here (`alone`).
    pub socket: PathBuf,
}

static HOST: OnceLock<Host> = OnceLock::new();

/// The server serving phones (a stand-in before `init`, for tests).
pub fn host() -> &'static Host {
    HOST.get_or_init(|| Host {
        name: "abromux".into(),
        version: String::new(),
        nightly: false,
        dir: std::env::temp_dir().join("abromux-phone"),
        control: std::env::temp_dir().join("abromux-phone/abromux.sock"),
        socket: std::env::temp_dir().join("abromux-phone/server.sock"),
    })
}

/// The server started: serve phones as `phone.json` says.
pub fn init(h: Host) {
    // Something asked for `host()` before this (it shouldn't): this one
    // can't take its place, so phone access would serve as the stand-in.
    if HOST.set(h).is_err() {
        eprintln!("abromux phone: started before the server named itself; not serving phones");
        return;
    }
    start_with(Config::from(&load()));
}

/// What `phone.json` keeps (camelCase, as the Mac's config file's
/// `"remote"` is).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// Serve the phone app on this machine's tailnet address.
    pub enabled: bool,
    /// Tailscale logins let in besides this machine's own user, who always is.
    pub allow: Vec<String>,
    /// Let phones call every method, browser automation and files too.
    pub all_methods: bool,
    /// Keep the machine awake (a Mac's: not the display) while an agent is
    /// working.
    pub keep_awake: bool,
    /// Notify phones only after this long without keyboard or mouse use on
    /// the machine (seconds); 0: always. A Mac's only.
    pub push_when_idle: u64,
    /// Show a notification's text on the phone, not just its title.
    pub push_preview: bool,
    /// The loopback port the server listens on. None: 7298 (the nightly's
    /// 7299).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// The tailnet HTTPS port `tailscale serve` uses: 443, 8443 or 10000.
    /// None: 8443 (the nightly's 10000).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub https_port: Option<u16>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            allow: Vec::new(),
            all_methods: false,
            keep_awake: true,
            push_when_idle: 60,
            push_preview: true,
            port: None,
            https_port: None,
        }
    }
}

/// The settings, with this server's ports filled in.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub enabled: bool,
    /// The loopback port the server listens on.
    pub port: u16,
    /// The tailnet HTTPS port `tailscale serve` uses (443, 8443 or 10000).
    pub https_port: u16,
    /// Tailscale logins let in besides this machine's own user.
    pub allow: Vec<String>,
    pub all_methods: bool,
    pub keep_awake: bool,
    pub push_when_idle: u64,
    pub push_preview: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self::from(&Settings::default())
    }
}

impl From<&Settings> for Config {
    fn from(r: &Settings) -> Self {
        let nightly = host().nightly;
        Self {
            enabled: r.enabled,
            port: r.port.unwrap_or(if nightly { 7299 } else { 7298 }),
            https_port: r.https_port.unwrap_or(if nightly { 10000 } else { 8443 }),
            allow: r.allow.clone(),
            all_methods: r.all_methods,
            keep_awake: r.keep_awake,
            push_when_idle: r.push_when_idle,
            push_preview: r.push_preview,
        }
    }
}

impl Config {
    /// The phone app's address, once this machine's tailnet name is known.
    pub fn url(&self) -> Option<String> {
        let (host, _) = tailnet()?;
        Some(if self.https_port == 443 {
            format!("https://{host}/")
        } else {
            format!("https://{host}:{}/", self.https_port)
        })
    }

    /// The machine's own Tailscale user, or one of `allow`.
    fn allows(&self, login: &str) -> bool {
        self.allow.iter().any(|a| a.eq_ignore_ascii_case(login))
            || tailnet().is_some_and(|(_, owner)| owner.eq_ignore_ascii_case(login))
    }

    fn proxy_target(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

fn settings_path() -> PathBuf {
    host().dir.join("phone.json")
}

/// The settings in `phone.json` (the defaults without one).
pub fn load() -> Settings {
    std::fs::read(settings_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save(s: &Settings) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(s).map_err(|e| e.to_string())?;
    write_private(&settings_path(), &bytes).map_err(|e| format!("{e:#}"))
}

/// This machine on the tailnet, `(MagicDNS name, owner's login)`: asked of
/// `tailscale status` until it answers, then kept.
static TAILNET: Mutex<Option<(String, String)>> = Mutex::new(None);

pub fn tailnet() -> Option<(String, String)> {
    let mut t = TAILNET.lock().unwrap();
    if t.is_none() {
        *t = tailscale::me().ok().map(|m| (m.host, m.login));
    }
    t.clone()
}

/// Write a file only its owner can read.
fn write_private(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    drop(f);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Have `tailscale serve` put this server on the tailnet, unless it already
/// does. Says why not when the port serves something else, or Tailscale
/// can't (not installed, signed out, HTTPS off for the tailnet…).
pub fn ensure_served(cfg: &Config) -> Result<(), String> {
    let ours = cfg.proxy_target();
    match tailscale::serving(cfg.https_port).map_err(|e| format!("{e:#}"))? {
        Some(to) if to == ours => Ok(()),
        Some(to) => Err(format!(
            "Port {} of this machine's tailnet address already serves {to}. \
             Pick another HTTPS port (443, 8443 or 10000).",
            cfg.https_port
        )),
        None => tailscale::serve(cfg.https_port, cfg.port).map_err(|e| format!("{e:#}")),
    }
}

/// Stop `tailscale serve` on this server's port, if it's this server it serves.
pub fn unserve(cfg: &Config) -> Result<(), String> {
    match tailscale::serving(cfg.https_port) {
        Ok(Some(to)) if to == cfg.proxy_target() => {
            tailscale::unserve(cfg.https_port).map_err(|e| format!("{e:#}"))
        }
        _ => Ok(()),
    }
}

// ---- serving ---------------------------------------------------------------

/// Bumped by each `start_with`: threads of an older one wind down.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Phone app connections, and how many have the app on screen.
static CLIENTS: AtomicUsize = AtomicUsize::new(0);
static VISIBLE: AtomicUsize = AtomicUsize::new(0);
/// Numbers each phone connection, for the `client` its requests carry.
static NEXT_CLIENT: AtomicU64 = AtomicU64::new(0);
static RUNNING: Mutex<Option<Running>> = Mutex::new(None);
/// The settings serving now, once serving started at all.
static APPLIED: Mutex<Option<Config>> = Mutex::new(None);
/// Taking the old address off the tailnet: None while it runs (or never
/// did), then how it went. `abromux remote disable` waits for it.
static UNSERVED: Mutex<Option<Result<(), String>>> = Mutex::new(None);

struct Running {
    port: u16,
    since: Instant,
    error: Option<String>,
    /// `tailscale serve`: None while it's being checked, then its outcome.
    serve: Option<Result<(), String>>,
}

/// The app attached is this machine's: it answers the phone's calls.
/// Without one, the server does (`alone`, and crate::alone).
static LOCAL_APP: AtomicBool = AtomicBool::new(false);

pub fn set_local_app(on: bool) {
    LOCAL_APP.store(on, Ordering::Relaxed);
}

pub fn local_app() -> bool {
    LOCAL_APP.load(Ordering::Relaxed)
}

/// Phone access is on (the server stays up for it).
pub fn serving() -> bool {
    APPLIED.lock().unwrap().as_ref().is_some_and(|c| c.enabled)
}

fn current(generation: u64) -> bool {
    GENERATION.load(Ordering::SeqCst) == generation
}

/// The methods the server answers for phone access itself ([`call`]).
pub const METHODS: &[&str] = &[
    "phone.status",
    "phone.configure",
    "phone.set",
    "phone.retry",
    "phone.push",
];

/// The keys of `Settings` as `phone.json` has them, which `phone.set` takes.
const SETTING_KEYS: &[&str] = &[
    "enabled",
    "allow",
    "allMethods",
    "keepAwake",
    "pushWhenIdle",
    "pushPreview",
    "port",
    "httpsPort",
];

/// The `phone.*` methods (and `remote.status`, their old name), which the
/// server answers itself, whether an app is attached or not. They run on
/// the server's loop, so whatever is slow (`tailscale`, sending pushes)
/// goes on a thread.
pub fn call(method: &str, params: &Value) -> Option<Result<Value, String>> {
    Some(match method {
        "phone.status" | "remote.status" => Ok(status()),
        // The whole settings, from the app (its Settings › Phone Access).
        "phone.configure" => serde_json::from_value::<Settings>(params.clone())
            .map_err(|e| format!("phone.configure: {e}"))
            .and_then(|s| apply(s).map(|()| status())),
        // One setting, from `abromux remote …`; null puts back its default.
        "phone.set" => (|| {
            let key = params["key"].as_str().ok_or("phone.set: missing key")?;
            // A misspelt key would be dropped and the call look done.
            if !SETTING_KEYS.contains(&key) {
                return Err(format!(
                    "phone.set: no setting {key:?} ({})",
                    SETTING_KEYS.join(", ")
                ));
            }
            let mut v = serde_json::to_value(load()).map_err(|e| e.to_string())?;
            let value = params.get("value").cloned().unwrap_or(Value::Null);
            if value.is_null() {
                let defaults = serde_json::to_value(Settings::default()).unwrap();
                v[key] = defaults.get(key).cloned().unwrap_or(Value::Null);
            } else {
                v[key] = value;
            }
            let s: Settings =
                serde_json::from_value(v).map_err(|e| format!("phone.set {key}: {e}"))?;
            if s.https_port.is_some_and(|p| ![443, 8443, 10000].contains(&p)) {
                return Err("tailscale serve takes HTTPS port 443, 8443 or 10000".into());
            }
            apply(s).map(|()| status())
        })(),
        // Set up `tailscale serve` again (after fixing what was wrong).
        "phone.retry" => {
            let cfg = APPLIED.lock().unwrap().clone();
            if let Some(cfg) = cfg {
                *TAILNET.lock().unwrap() = None;
                start_with(cfg);
            }
            Ok(status())
        }
        "phone.push" => match params["action"].as_str().unwrap_or("list") {
            "list" => Ok(json!(
                push::subscriptions()
                    .iter()
                    .map(|s| json!({
                        "endpoint": s.endpoint.split('/').take(3).collect::<Vec<_>>().join("/"),
                        "added": s.added,
                    }))
                    .collect::<Vec<_>>()
            )),
            "test" => {
                let n = push::subscriptions().len();
                let body = params["body"]
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| format!("Notifications from {} work.", machine()));
                let n = n + apns::status()["devices"].as_u64().unwrap_or(0) as usize;
                std::thread::spawn(move || {
                    let alert = json!({ "title": host().name, "body": body });
                    push::send_all(&alert);
                    apns::send_all(&alert);
                });
                Ok(json!({ "sending": n }))
            }
            "clear" => push::clear()
                .map(|n| json!({ "forgot": n + apns::clear() }))
                .map_err(|e| format!("{e:#}")),
            // The iPhone app's: the APNs key that signs its pushes.
            "apns" => apns::set_key(params),
            a => Err(format!(
                "phone.push: unknown action {a:?} (list, test, clear, apns)"
            )),
        },
        _ => return None,
    })
}

/// Save the settings and serve as they now say, if that's different.
fn apply(s: Settings) -> Result<(), String> {
    if load() != s {
        save(&s)?;
    }
    let cfg = Config::from(&s);
    let same = APPLIED.lock().unwrap().as_ref() == Some(&cfg);
    if !same {
        start_with(cfg);
    }
    Ok(())
}

/// What this machine is called in messages: `this Mac`, or its tailnet name.
fn machine() -> String {
    if cfg!(target_os = "macos") {
        "this Mac".into()
    } else {
        TAILNET
            .lock()
            .unwrap()
            .as_ref()
            .map(|(h, _)| h.split('.').next().unwrap_or(h).to_string())
            .unwrap_or_else(|| "this server".into())
    }
}

/// Serve phones as `cfg` says: stop what ran before, and listen again if
/// it's enabled.
fn start_with(cfg: Config) {
    let old = APPLIED.lock().unwrap().replace(cfg.clone());
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    // Wake the old listener so it sees it's done.
    if let Some(old) = RUNNING.lock().unwrap().take() {
        let _ = TcpStream::connect(("127.0.0.1", old.port));
    }
    awake::set(false);
    // Turned off, or moved: take the old address off the tailnet.
    if let Some(old) = old.filter(|o| {
        o.enabled && (!cfg.enabled || o.port != cfg.port || o.https_port != cfg.https_port)
    }) {
        *UNSERVED.lock().unwrap() = None;
        std::thread::spawn(move || {
            let r = unserve(&old);
            if let Err(e) = &r {
                eprintln!("abromux phone: {e}");
            }
            *UNSERVED.lock().unwrap() = Some(r);
        });
    }
    if !cfg.enabled {
        return;
    }
    // The old listener may not have let go of the port yet: a moment for it.
    let bind = || {
        let mut tries = 0;
        loop {
            match TcpListener::bind(("127.0.0.1", cfg.port)) {
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && tries < 20 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(50));
                }
                r => return r,
            }
        }
    };
    let listener = match bind() {
        Ok(l) => l,
        Err(e) => {
            let error = format!("can't listen on 127.0.0.1:{}: {e}", cfg.port);
            eprintln!("abromux phone: {error}");
            *RUNNING.lock().unwrap() = Some(Running {
                port: cfg.port,
                since: Instant::now(),
                error: Some(error),
                serve: None,
            });
            return;
        }
    };
    *RUNNING.lock().unwrap() = Some(Running {
        port: cfg.port,
        since: Instant::now(),
        error: None,
        serve: None,
    });
    let cfg = Arc::new(cfg);
    {
        let cfg = cfg.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if !current(generation) {
                    return;
                }
                let Ok(stream) = stream else { continue };
                let cfg = cfg.clone();
                std::thread::spawn(move || serve(stream, &cfg, generation));
            }
        });
    }
    // On the tailnet: this machine's name and owner, and `tailscale serve`.
    {
        let cfg = cfg.clone();
        std::thread::spawn(move || {
            let result = match tailscale::me() {
                Ok(me) => {
                    *TAILNET.lock().unwrap() = Some((me.host, me.login));
                    ensure_served(&cfg).map_err(|e| operator_hint(&e))
                }
                Err(e) => Err(format!("{e:#}")),
            };
            if let Err(e) = &result {
                eprintln!("abromux phone: {e}");
            }
            if current(generation)
                && let Some(r) = RUNNING.lock().unwrap().as_mut()
            {
                r.serve = Some(result);
            }
        });
    }
    std::thread::spawn(move || watch(&cfg, generation));
}

/// On Linux, `tailscale serve` is root's unless the user is the
/// operator: say how.
fn operator_hint(e: &str) -> String {
    if cfg!(target_os = "linux") && (e.contains("Access denied") || e.contains("permission")) {
        let user = std::env::var("USER").unwrap_or_else(|_| "$USER".into());
        format!("{e}. Let this user set up tailscale serve: sudo tailscale set --operator={user}")
    } else {
        e.to_string()
    }
}

/// `phone.status`: the settings, whether it's serving, and who's connected.
pub fn status() -> Value {
    let cfg = APPLIED.lock().unwrap().clone().unwrap_or_default();
    let running = RUNNING.lock().unwrap();
    let serve = running.as_ref().and_then(|r| r.serve.clone());
    let tailnet = TAILNET.lock().unwrap().clone();
    let url = tailnet.as_ref().map(|(host, _)| {
        if cfg.https_port == 443 {
            format!("https://{host}/")
        } else {
            format!("https://{host}:{}/", cfg.https_port)
        }
    });
    json!({
        "name": host().name,
        "settings": load(),
        "enabled": cfg.enabled,
        "port": cfg.port,
        "https_port": cfg.https_port,
        "url": url.filter(|_| cfg.enabled),
        "owner": tailnet.map(|(_, login)| login),
        "listening": running.as_ref().filter(|r| r.error.is_none()).map(|r| format!("127.0.0.1:{}", r.port)),
        "error": running.as_ref().and_then(|r| r.error.clone()),
        "serve": match &serve {
            None => Value::Null,
            Some(Ok(())) => json!(format!("https :{} → {}", cfg.https_port, cfg.proxy_target())),
            Some(Err(_)) => Value::Null,
        },
        "serve_error": serve.and_then(Result::err),
        "uptime": running.as_ref().map(|r| r.since.elapsed().as_secs()),
        "clients": CLIENTS.load(Ordering::Relaxed),
        "visible": VISIBLE.load(Ordering::Relaxed),
        "allow": cfg.allow,
        "keep_awake": cfg.keep_awake,
        "awake": awake::held(),
        "push_subscriptions": push::subscriptions().len(),
        "apns": apns::status(),
        "unserved": match &*UNSERVED.lock().unwrap() {
            None => Value::Null,
            Some(Ok(())) => json!(true),
            Some(Err(e)) => json!(e),
        },
    })
}

/// An HTTP request on the `--tailnet` listener (apps' port, 7297): the
/// phone app is at its own address; send the browser there.
pub fn tailnet_page(conn: &TcpStream) {
    if http::read(conn).is_err() {
        return;
    }
    // Before `init` (the listener starts first) there's nothing to send
    // it to, and nothing here may install the stand-in `host()`.
    let enabled = APPLIED.lock().unwrap().as_ref().is_some_and(|c| c.enabled);
    let url = enabled.then(|| status()["url"].as_str().map(String::from)).flatten();
    let _ = match url {
        Some(url) => http::respond(
            conn,
            302,
            "text/plain; charset=utf-8",
            &[("Location", &url)],
            format!("The phone app is at {url}\n").as_bytes(),
        ),
        None => http::refuse(
            conn,
            404,
            "Phone access is off on this server. Turn it on with `abromux remote enable`.",
        ),
    };
}

/// One HTTP request (or WebSocket) from `tailscale serve`.
fn serve(stream: TcpStream, cfg: &Config, generation: u64) {
    let Ok(req) = http::read(&stream) else { return };
    let _ = route(stream, req, cfg, generation);
}

fn route(
    stream: TcpStream,
    req: http::Request,
    cfg: &Config,
    generation: u64,
) -> std::io::Result<()> {
    let Some(login) = req.header("tailscale-user-login").map(str::to_string) else {
        return http::refuse(
            &stream,
            403,
            &format!(
                "Open {} on a device signed in to your tailnet.",
                cfg.url()
                    .unwrap_or_else(|| "this machine's Tailscale address".into())
            ),
        );
    };
    if !cfg.allows(&login) {
        return http::refuse(
            &stream,
            403,
            &format!(
                "{login} isn't allowed. On {}: abromux remote allow {login}",
                machine()
            ),
        );
    }
    let writes = req.method != "GET" || req.upgrade();
    if writes && !same_origin(&req) {
        return http::refuse(
            &stream,
            403,
            "Requests must come from the abromux page itself.",
        );
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/ws") if req.upgrade() => {
            let Some(key) = req.header("sec-websocket-key").map(str::to_string) else {
                return http::refuse(&stream, 400, "No WebSocket key.");
            };
            ws::handshake(&stream, &key)?;
            session(stream, cfg, generation);
            Ok(())
        }
        ("GET", "/api/info") => http::json(
            &stream,
            200,
            &json!({
                "app": host().name,
                "version": host().version,
                "host": tailnet().map(|(host, _)| host),
                "login": login,
                "push_key": push::public_key().ok(),
            }),
        ),
        ("POST", "/api/push/subscribe") => {
            let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            match push::subscribe(&v) {
                Ok(()) => http::json(&stream, 200, &json!({ "ok": true })),
                Err(e) => http::json(
                    &stream,
                    400,
                    &json!({ "ok": false, "error": e.to_string() }),
                ),
            }
        }
        ("POST", "/api/push/unsubscribe") => {
            let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let removed = push::unsubscribe(v["endpoint"].as_str().unwrap_or_default());
            http::json(&stream, 200, &json!({ "ok": removed.is_ok() }))
        }
        ("POST", "/api/push/test") => {
            let sent = push::send_all(&json!({
                "title": host().name,
                "body": format!("Notifications from {} work.", machine()),
            }));
            http::json(&stream, 200, &json!({ "ok": sent > 0, "sent": sent }))
        }
        ("GET", path) => match web::file(path) {
            Some((ty, body)) => http::respond(
                &stream,
                200,
                ty,
                &[
                    ("Cache-Control", "no-cache"),
                    ("Content-Security-Policy", web::CSP),
                ],
                body,
            ),
            None => http::refuse(&stream, 404, "Not found."),
        },
        _ => http::refuse(&stream, 405, "Not allowed."),
    }
}

/// The request's `Origin` is this page: `https://` and the host it was
/// asked for (or this machine's tailnet name).
fn same_origin(req: &http::Request) -> bool {
    let Some(origin) = req.header("origin") else {
        return false;
    };
    let Some(host) = origin.strip_prefix("https://") else {
        return false;
    };
    let bare = |h: &str| h.split(':').next().unwrap_or(h).to_ascii_lowercase();
    let asked = [req.header("x-forwarded-host"), req.header("host")];
    asked
        .into_iter()
        .flatten()
        .any(|h| h.eq_ignore_ascii_case(host))
        || tailnet().is_some_and(|(ours, _)| bare(host) == ours.to_ascii_lowercase())
}

/// Whether a phone may call `method`.
pub fn allowed(method: &str, all: bool) -> bool {
    if method.starts_with("remote.") || method.starts_with("phone.") || method == "agent.report"
    {
        return false;
    }
    if all {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "workspace.",
        "pane.",
        "surface.",
        "tab.",
        "notification.",
        // The server's palette (commands.rs).
        "command.",
    ];
    const METHODS: &[&str] = &[
        "system.ping",
        "system.identify",
        "system.methods",
        "events.subscribe",
        "group.list",
        "status.list",
        "log.list",
        // init.lua's actions: a phone can already type into terminals,
        // which is as much as an action can do.
        "action.list",
        "action.run",
        // New Workspace Folder, and its Clean Up.
        "folder.create",
        "folder.clean_up",
    ];
    PREFIXES.iter().any(|p| method.starts_with(p)) || METHODS.contains(&method)
}

/// A WebSocket from the phone app, until it closes or serving restarts.
fn session(stream: TcpStream, cfg: &Config, generation: u64) {
    let Ok(write_half) = stream.try_clone() else {
        return;
    };
    let writer = ws::Writer::new(write_half);
    let mut reader = ws::Reader::new(BufReader::new(stream), writer.clone());
    CLIENTS.fetch_add(1, Ordering::Relaxed);
    // Who this phone is to the terminals it sizes. Set here on every
    // request, so a phone can't speak for another.
    let client = format!("phone:{}", NEXT_CLIENT.fetch_add(1, Ordering::Relaxed) + 1);
    let visible = Arc::new(AtomicBool::new(false));
    let subs: Arc<Mutex<HashMap<u64, UnixStream>>> = Arc::default();
    let inputs: Arc<alone::Inputs> = Arc::default();
    let done = Arc::new(AtomicBool::new(false));
    let mut uploads = upload::Uploads::default();
    let typing = {
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        std::thread::spawn(move || {
            for job in rx {
                job();
            }
        });
        tx
    };
    {
        // Pings keep proxies and the phone's network from timing it out,
        // and notice a phone that went away without closing.
        let (writer, done) = (writer.clone(), done.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(20));
                if !current(generation) || writer.ping().is_err() {
                    writer.close();
                    return;
                }
            }
        });
    }
    while let Ok(ws::Message::Text(text)) = reader.next() {
        if !current(generation) {
            break;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if let Some(id) = msg["cancel"].as_u64() {
            if let Some(s) = subs.lock().unwrap().remove(&id) {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
            continue;
        }
        if let Some(v) = msg["visible"].as_bool() {
            if visible.swap(v, Ordering::Relaxed) != v {
                if v {
                    VISIBLE.fetch_add(1, Ordering::Relaxed);
                } else {
                    VISIBLE.fetch_sub(1, Ordering::Relaxed);
                }
            }
            continue;
        }
        let Some(method) = msg["method"].as_str() else {
            continue;
        };
        let id = msg["id"].clone();
        // A file for this machine's terminals (upload.rs), and the iPhone
        // app's notifications (apns.rs): this connection's own.
        let own = match method {
            "file.upload" => Some(uploads.call(msg.get("params").unwrap_or(&Value::Null))),
            "push.register" | "push.unregister" => Some(apns::call(
                method,
                msg.get("params").unwrap_or(&Value::Null),
            )),
            _ => None,
        };
        if let Some(r) = own {
            let reply = match r {
                Ok(v) => json!({ "id": id, "ok": true, "result": v }),
                Err(e) => json!({ "id": id, "ok": false, "error": e }),
            };
            let _ = writer.text(&reply.to_string());
            continue;
        }
        if !allowed(method, cfg.all_methods) {
            let _ = writer.text(
                &json!({ "id": id, "ok": false,
                         "error": format!("{method} isn't allowed from a phone") })
                .to_string(),
            );
            continue;
        }
        let mut params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
        if let Some(p) = params.as_object_mut() {
            p.insert("client".into(), json!(client));
        }
        let (writer, subs) = (writer.clone(), subs.clone());
        // Typing goes in the order it was typed: one after another, on the
        // connection's own thread. The rest each on a thread of its own.
        let ordered = matches!(method, "surface.send_text" | "surface.send_key");
        // No app on this machine: the server's terminals, streamed here.
        let job: Box<dyn FnOnce() + Send> = if !local_app() && alone::METHODS.contains(&method) {
            let (method, inputs) = (method.to_string(), inputs.clone());
            Box::new(move || alone::relay(&method, &params, &id, &writer, &subs, &inputs))
        } else {
            let req = json!({ "id": 1, "method": method, "params": params });
            let sub = matches!(method, "events.subscribe" | "surface.stream");
            Box::new(move || relay(req, id, sub, &writer, &subs))
        };
        if ordered {
            let _ = typing.send(job);
        } else {
            std::thread::spawn(job);
        }
    }
    done.store(true, Ordering::Relaxed);
    if visible.load(Ordering::Relaxed) {
        VISIBLE.fetch_sub(1, Ordering::Relaxed);
    }
    CLIENTS.fetch_sub(1, Ordering::Relaxed);
    for (_, s) in subs.lock().unwrap().drain() {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
    writer.close();
}

/// One call to the control socket for the phone: its answer under the
/// phone's `id`, and for a subscription every line after it.
fn relay(
    req: Value,
    id: Value,
    sub: bool,
    writer: &ws::Writer,
    subs: &Mutex<HashMap<u64, UnixStream>>,
) {
    let fail = |e: String| {
        let _ = writer.text(&json!({ "id": id, "ok": false, "error": e }).to_string());
    };
    let mut conn = match UnixStream::connect(&host().control) {
        Ok(c) => c,
        Err(e) => return fail(format!("abromux isn't answering: {e}")),
    };
    if writeln!(conn, "{req}").is_err() {
        return fail("abromux closed the connection".into());
    }
    let sub_id = id.as_u64().filter(|_| sub);
    if let (Some(n), Ok(c)) = (sub_id, conn.try_clone()) {
        subs.lock().unwrap().insert(n, c);
    }
    let mut lines = BufReader::new(conn).lines();
    let Some(Ok(first)) = lines.next() else {
        return fail("abromux closed the connection".into());
    };
    let mut answer: Value = serde_json::from_str(&first).unwrap_or(Value::Null);
    answer["id"] = id.clone();
    if writer.text(&answer.to_string()).is_err() {
        return;
    }
    let Some(n) = sub_id.filter(|_| answer["ok"] == true) else {
        return;
    };
    for line in lines {
        let Ok(line) = line else { break };
        if line.is_empty() {
            continue;
        }
        let data: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        if writer
            .text(&json!({ "sub": n, "data": data }).to_string())
            .is_err()
        {
            break;
        }
    }
    if subs.lock().unwrap().remove(&n).is_some() {
        let _ = writer.text(&json!({ "sub": n, "ended": true }).to_string());
    }
}

/// One request on the control socket: its result.
fn control_call(method: &str, params: Value) -> Result<Value, String> {
    let mut conn = UnixStream::connect(&host().control).map_err(|e| e.to_string())?;
    let _ = conn.set_read_timeout(Some(Duration::from_secs(10)));
    writeln!(conn, "{}", json!({ "id": 1, "method": method, "params": params }))
        .map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(conn)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
    if v["ok"] == true {
        Ok(v["result"].clone())
    } else {
        Err(v["error"].as_str().unwrap_or("failed").to_string())
    }
}

/// The settings serving now, for what the server tells phones itself.
fn applied() -> Option<Config> {
    APPLIED.lock().unwrap().clone().filter(|c| c.enabled)
}

/// A notification the server took itself (no app on this machine to
/// show it): to the phones. `ev` is as the app's `notification` event is
/// (`title`, `body`, `surface`, `workspace`). Called on the server's loop,
/// so the work (naming the workspace asks the control socket) is a thread's.
pub fn notified(ev: Value) {
    if local_app() {
        return;
    }
    let Some(cfg) = applied() else { return };
    std::thread::spawn(move || notify(&cfg, &ev));
}

/// While serving: the app's notifications to phones, and a Mac kept awake
/// while agents work. Only an app on this machine has events to follow;
/// without one, the server sends what it takes itself (`notified`).
fn watch(cfg: &Config, generation: u64) {
    let mut last_check = Instant::now() - Duration::from_secs(3600);
    while current(generation) {
        if !local_app() {
            awake::set(false);
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        let Ok(mut conn) = UnixStream::connect(&host().control) else {
            std::thread::sleep(Duration::from_secs(2));
            continue;
        };
        let req = json!({ "id": 1, "method": "events.subscribe",
                          "params": { "events": ["notification", "agent"] } });
        if writeln!(conn, "{req}").is_err() {
            continue;
        }
        let _ = conn.set_read_timeout(Some(Duration::from_secs(15)));
        let mut reader = BufReader::new(conn);
        let mut line = String::new();
        // Its answer first: refused (the app went in between), try again.
        match reader.read_line(&mut line) {
            Ok(n) if n > 0 => {}
            _ => {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        }
        if serde_json::from_str::<Value>(&line).map_or(true, |v| v["ok"] != true) {
            std::thread::sleep(Duration::from_secs(2));
            continue;
        }
        loop {
            if !current(generation) {
                awake::set(false);
                return;
            }
            // The app left (or another took its place): start over.
            if !local_app() {
                break;
            }
            if cfg.keep_awake && last_check.elapsed() >= Duration::from_secs(30) {
                last_check = Instant::now();
                awake::set(agent_working());
            }
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(_) => break,
            }
            let Ok(ev) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match ev["event"].as_str() {
                Some("agent") if cfg.keep_awake => {
                    if ev["state"] == "working" {
                        awake::set(true);
                    } else {
                        // Others may still be working.
                        last_check = Instant::now() - Duration::from_secs(3600);
                    }
                }
                Some("notification") => notify(cfg, &ev),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    awake::set(false);
}

/// Some agent is working: a workspace shows a "Running" agent pill.
fn agent_working() -> bool {
    control_call("workspace.list", json!({}))
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .flat_map(|ws| ws["status"].as_array().cloned().unwrap_or_default())
        .any(|s| s["value"] == "Running")
}

/// A notification, to the phones, if nobody's looking at either.
fn notify(cfg: &Config, ev: &Value) {
    if VISIBLE.load(Ordering::Relaxed) > 0 {
        return;
    }
    if cfg.push_when_idle > 0 && idle_secs().is_some_and(|idle| idle < cfg.push_when_idle) {
        return;
    }
    let workspace = ev["workspace"].as_str().unwrap_or_default();
    let name = control_call("workspace.list", json!({}))
        .ok()
        .and_then(|v| {
            v.as_array()?
                .iter()
                .find(|w| w["ref"] == workspace)
                .and_then(|w| w["name"].as_str().map(String::from))
        })
        .unwrap_or_default();
    let title = ev["title"].as_str().unwrap_or("abromux");
    let body = ev["body"].as_str().unwrap_or_default();
    let body: String = if cfg.push_preview {
        body.chars().take(180).collect()
    } else {
        String::new()
    };
    let alert = json!({
        "title": if name.is_empty() { title.to_string() } else { format!("{title} · {name}") },
        "body": body,
        "surface": ev["surface"],
        "workspace": ev["workspace"],
        "tag": ev["surface"].as_str().unwrap_or("abromux"),
    });
    push::send_all(&alert);
    apns::send_all(&alert);
}

/// Seconds since the last keyboard or mouse use on this Mac.
#[cfg(target_os = "macos")]
fn idle_secs() -> Option<u64> {
    let out = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-c", "IOHIDSystem", "-d", "4", "-r", "-k", "HIDIdleTime"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| l.contains("\"HIDIdleTime\""))?;
    let ns: u64 = line.rsplit('=').next()?.trim().parse().ok()?;
    Some(ns / 1_000_000_000)
}

/// A headless host has nobody at its keyboard.
#[cfg(not(target_os = "macos"))]
fn idle_secs() -> Option<u64> {
    None
}

/// Keeping a Mac from idle sleep: `caffeinate -i` for as long as it's held,
/// tied to the server (`-w`), so it can't outlive it.
mod awake {
    use std::{process::Child, sync::Mutex};

    static HELD: Mutex<Option<Child>> = Mutex::new(None);

    pub fn held() -> bool {
        HELD.lock().unwrap().is_some()
    }

    pub fn set(on: bool) {
        let mut held = HELD.lock().unwrap();
        let alive = held
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        match (on, held.as_mut()) {
            (true, Some(_)) if alive => {}
            (true, _) => *held = spawn(),
            (false, Some(c)) => {
                let _ = c.kill();
                let _ = c.wait();
                *held = None;
            }
            (false, None) => {}
        }
    }

    #[cfg(target_os = "macos")]
    fn spawn() -> Option<Child> {
        std::process::Command::new("/usr/bin/caffeinate")
            .args(["-i", "-w", &std::process::id().to_string()])
            .spawn()
            .ok()
    }

    #[cfg(not(target_os = "macos"))]
    fn spawn() -> Option<Child> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `phone.set` takes every setting, and only those.
    #[test]
    fn setting_keys_are_the_settings() {
        let all = Settings {
            port: Some(1),
            https_port: Some(443),
            ..Default::default()
        };
        let v = serde_json::to_value(all).unwrap();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        let mut want = SETTING_KEYS.to_vec();
        keys.sort();
        want.sort();
        assert_eq!(keys, want);
        let r = call("phone.set", &json!({ "key": "pushWhenIdel", "value": 5 }));
        assert!(r.unwrap().unwrap_err().contains("no setting"));
    }

    fn req(headers: &[(&str, &str)]) -> http::Request {
        http::Request {
            method: "GET".into(),
            path: "/api/ws".into(),
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: vec![],
        }
    }

    #[test]
    fn phones_get_terminals_not_the_browser() {
        for m in [
            "workspace.tree",
            "surface.send_text",
            "surface.stream",
            "events.subscribe",
            "notification.list",
            "action.list",
            "action.run",
            "folder.create",
            "folder.clean_up",
        ] {
            assert!(allowed(m, false), "{m}");
        }
        for m in [
            "browser.eval",
            "browser.cookies",
            "file.edit",
            "app.quit",
            "agent.report",
            "remote.reload",
            "phone.set",
            "debug.input",
        ] {
            assert!(!allowed(m, false), "{m}");
        }
        assert!(allowed("browser.eval", true));
        assert!(!allowed("remote.reload", true));
        assert!(!allowed("phone.configure", true));
    }

    #[test]
    fn origin_must_be_the_page() {
        *TAILNET.lock().unwrap() = Some(("mac.tail1.ts.net".into(), "me@example.com".into()));
        let host = ("host", "mac.tail1.ts.net:8443");
        assert!(same_origin(&req(&[
            host,
            ("origin", "https://mac.tail1.ts.net:8443")
        ])));
        assert!(same_origin(&req(&[
            ("host", "127.0.0.1:7298"),
            ("origin", "https://mac.tail1.ts.net:8443")
        ])));
        assert!(!same_origin(&req(&[
            host,
            ("origin", "https://evil.example")
        ])));
        assert!(!same_origin(&req(&[
            host,
            ("origin", "http://mac.tail1.ts.net:8443")
        ])));
        assert!(!same_origin(&req(&[host])));
    }

    #[test]
    fn the_owner_and_the_allowed_get_in() {
        *TAILNET.lock().unwrap() = Some(("mac.tail1.ts.net".into(), "me@example.com".into()));
        let cfg = Config {
            allow: vec!["Friend@Example.com".into()],
            ..Config::default()
        };
        assert!(cfg.allows("me@example.com"));
        assert!(cfg.allows("friend@example.com"));
        assert!(!cfg.allows("someone@example.com"));
    }

    #[test]
    fn ports_default_per_channel() {
        let cfg = Config::default();
        assert!(!cfg.enabled);
        assert!([7298, 7299].contains(&cfg.port));
        let set = Config::from(&Settings {
            port: Some(9000),
            https_port: Some(443),
            ..Settings::default()
        });
        assert_eq!((set.port, set.https_port), (9000, 443));
    }

    #[test]
    fn settings_read_the_macs_remote_section() {
        // The app sends its config file's "remote" as it is.
        let s: Settings = serde_json::from_value(json!({
            "enabled": true, "allow": ["a@b.c"], "pushWhenIdle": 0, "httpsPort": 443
        }))
        .unwrap();
        assert!(s.enabled && s.keep_awake && s.push_preview);
        assert_eq!((s.push_when_idle, s.https_port), (0, Some(443)));
    }
}

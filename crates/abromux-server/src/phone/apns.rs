//! Notifications to the iPhone app (ios/): Apple's push service (APNs),
//! next to Web Push for the web app (push.rs).
//!
//! The app registers its device token on its connection
//! (`push.register {token, topic, sandbox}`); the server keeps it in
//! `apns.json`, with the provider key that signs what it sends: an APNs
//! auth key (`.p8`) from the Apple developer account the app is signed
//! with, set by `abromux remote push apns <key.p8> --key-id K --team-id T`
//! (`phone.push {action:"apns", ..}`). Without a key the tokens are kept
//! and nothing is sent.
//!
//! A push is `POST /3/device/<token>` over HTTP/2 with an ES256 provider
//! token (refreshed every 40 minutes; Apple refuses ones older than an
//! hour), sent with curl as Web Push is. A token Apple says is gone (410,
//! or 400 `BadDeviceToken`) is dropped.

use anyhow::{Context as _, anyhow};
use base64::Engine as _;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use p256::pkcs8::DecodePrivateKey;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::Write as _,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// How long a provider token is used (Apple: between 20 and 60 minutes).
const TOKEN_SECS: u64 = 40 * 60;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Device {
    /// The device token, hex.
    pub token: String,
    /// The app's bundle id (`apns-topic`).
    pub topic: String,
    /// A development build: Apple's sandbox service.
    #[serde(default)]
    pub sandbox: bool,
    #[serde(default)]
    pub added: u64,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    /// The `.p8` key's PEM.
    #[serde(default)]
    key: String,
    #[serde(default)]
    key_id: String,
    #[serde(default)]
    team_id: String,
    #[serde(default)]
    devices: Vec<Device>,
}

static LOCK: Mutex<()> = Mutex::new(());
/// The provider token in use, and when it was made.
static TOKEN: Mutex<Option<(String, u64)>> = Mutex::new(None);

fn path() -> PathBuf {
    super::host().dir.join("apns.json")
}

fn load() -> Stored {
    std::fs::read(path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save(s: &Stored) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(s).map_err(|e| e.to_string())?;
    super::write_private(&path(), &bytes).map_err(|e| format!("{e:#}"))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A device token: hex, as the app sends it.
fn valid_token(t: &str) -> bool {
    (32..=200).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `push.register` / `push.unregister`, from the iPhone app's connection.
pub fn call(method: &str, p: &Value) -> Result<Value, String> {
    let token = p["token"].as_str().unwrap_or_default().to_ascii_lowercase();
    if !valid_token(&token) {
        return Err(format!("{method}: not a device token"));
    }
    let _g = LOCK.lock().unwrap();
    let mut s = load();
    s.devices.retain(|d| d.token != token);
    if method == "push.register" {
        let topic = p["topic"].as_str().unwrap_or_default();
        if topic.is_empty() || topic.len() > 200 {
            return Err("push.register: missing topic".into());
        }
        s.devices.push(Device {
            token,
            topic: topic.to_string(),
            sandbox: p["sandbox"] == true,
            added: now(),
        });
    }
    save(&s)?;
    Ok(json!({ "ok": true, "sending": !s.key.is_empty() }))
}

/// `phone.push {action:"apns", key, keyId, teamId}`: the provider key
/// (the `.p8`'s text); an empty key forgets it.
pub fn set_key(p: &Value) -> Result<Value, String> {
    let key = p["key"].as_str().unwrap_or_default().trim().to_string();
    let key_id = p["keyId"].as_str().unwrap_or_default().trim().to_string();
    let team_id = p["teamId"].as_str().unwrap_or_default().trim().to_string();
    if !key.is_empty() {
        SigningKey::from_pkcs8_pem(&key).map_err(|e| format!("not an APNs .p8 key: {e}"))?;
        if key_id.len() != 10 || team_id.len() != 10 {
            return Err("an APNs key needs its 10-character key id and team id".into());
        }
    }
    let _g = LOCK.lock().unwrap();
    let mut s = load();
    s.key = key;
    s.key_id = key_id;
    s.team_id = team_id;
    save(&s)?;
    *TOKEN.lock().unwrap() = None;
    Ok(status())
}

/// What `remote status` says about it.
pub fn status() -> Value {
    let s = load();
    json!({
        "key": (!s.key.is_empty()).then_some(&s.key_id),
        "devices": s.devices.len(),
    })
}

pub fn clear() -> usize {
    let _g = LOCK.lock().unwrap();
    let mut s = load();
    let n = s.devices.len();
    s.devices.clear();
    let _ = save(&s);
    n
}

/// The provider token (ES256 JWT), made again when it's old.
fn provider_token(s: &Stored) -> anyhow::Result<String> {
    let mut cached = TOKEN.lock().unwrap();
    if let Some((t, at)) = cached.as_ref()
        && now() < at + TOKEN_SECS
    {
        return Ok(t.clone());
    }
    let key = SigningKey::from_pkcs8_pem(&s.key).map_err(|e| anyhow!("APNs key: {e}"))?;
    let t = jwt(&key, &s.key_id, &s.team_id, now());
    *cached = Some((t.clone(), now()));
    Ok(t)
}

fn jwt(key: &SigningKey, key_id: &str, team_id: &str, iat: u64) -> String {
    let header = B64.encode(json!({ "alg": "ES256", "kid": key_id }).to_string());
    let claims = B64.encode(json!({ "iss": team_id, "iat": iat }).to_string());
    let input = format!("{header}.{claims}");
    let sig: Signature = key.sign(input.as_bytes());
    format!("{input}.{}", B64.encode(sig.to_bytes()))
}

/// The alert for a notification (`title`, `body`, `surface`, `workspace`,
/// as push.rs's payload): what the app opens when it's tapped rides along.
pub fn payload(n: &Value) -> Value {
    let mut alert = json!({ "title": n["title"] });
    if n["body"].as_str().is_some_and(|b| !b.is_empty()) {
        alert["body"] = n["body"].clone();
    }
    json!({
        "aps": {
            "alert": alert,
            "sound": "default",
            "thread-id": n["workspace"].as_str().unwrap_or("abromux"),
        },
        "surface": n["surface"],
        "workspace": n["workspace"],
        "server": super::tailnet().map(|(h, _)| h),
    })
}

/// To every registered iPhone: how many took it.
pub fn send_all(n: &Value) -> usize {
    let s = {
        let _g = LOCK.lock().unwrap();
        load()
    };
    if s.key.is_empty() || s.devices.is_empty() {
        return 0;
    }
    let token = match provider_token(&s) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("abromux remote: apns: {e:#}");
            return 0;
        }
    };
    let body = payload(n).to_string();
    let mut sent = 0;
    for d in &s.devices {
        match send(&token, d, &body) {
            Ok(true) => sent += 1,
            Ok(false) => {}
            Err(e) => {
                eprintln!("abromux remote: apns: {e:#}; forgetting that iPhone");
                let _ = call("push.unregister", &json!({ "token": d.token }));
            }
        }
    }
    sent
}

/// One push: Ok(true) sent, Ok(false) not this time, Err the token's gone.
fn send(token: &str, d: &Device, body: &str) -> anyhow::Result<bool> {
    let host = if d.sandbox {
        "api.sandbox.push.apple.com"
    } else {
        "api.push.apple.com"
    };
    let curl = std::env::var_os("ABROMUX_CURL")
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| "/usr/bin/curl".into());
    let mut child = Command::new(curl)
        .args(["-sS", "--http2", "--max-time", "20", "-w", "\n%{http_code}"])
        .args(["-X", "POST", "--data-binary", "@-"])
        .args(["-H", &format!("authorization: bearer {token}")])
        .args(["-H", &format!("apns-topic: {}", d.topic)])
        .args(["-H", "apns-push-type: alert", "-H", "apns-priority: 10"])
        .arg(format!("https://{host}/3/device/{}", d.token))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("curl")?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(body.as_bytes());
    }
    let out = child.wait_with_output().context("curl")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (reason, code) = text.rsplit_once('\n').unwrap_or(("", text.trim()));
    match code.trim() {
        c if c.starts_with('2') => Ok(true),
        "410" => Err(anyhow!("Apple says the device token is gone")),
        "400" if reason.contains("BadDeviceToken") => Err(anyhow!("Apple says BadDeviceToken")),
        c => {
            eprintln!("abromux remote: apns to {host}: HTTP {c} {}", reason.trim());
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::{VerifyingKey, signature::Verifier};

    #[test]
    fn provider_token_verifies() {
        let key = SigningKey::from_bytes(&[7u8; 32].into()).unwrap();
        let t = jwt(&key, "ABC123DEFG", "S3UW7WCAX6", 1_700_000_000);
        let parts: Vec<&str> = t.split('.').collect();
        assert_eq!(parts.len(), 3);
        let header: Value = serde_json::from_slice(&B64.decode(parts[0]).unwrap()).unwrap();
        assert_eq!(header, json!({ "alg": "ES256", "kid": "ABC123DEFG" }));
        let claims: Value = serde_json::from_slice(&B64.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["iss"], "S3UW7WCAX6");
        let sig = Signature::from_slice(&B64.decode(parts[2]).unwrap()).unwrap();
        VerifyingKey::from(&key)
            .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig)
            .unwrap();
    }

    #[test]
    fn the_alert_carries_where_to_go() {
        let p = payload(&json!({ "title": "Claude needs input", "body": "",
            "surface": "surface:3", "workspace": "workspace:2" }));
        assert_eq!(p["aps"]["alert"], json!({ "title": "Claude needs input" }));
        assert_eq!(p["surface"], "surface:3");
        assert_eq!(p["aps"]["thread-id"], "workspace:2");
    }

    #[test]
    fn device_tokens_are_hex() {
        assert!(valid_token(&"ab".repeat(32)));
        assert!(!valid_token("../../x"));
        assert!(!valid_token("ab"));
    }
}

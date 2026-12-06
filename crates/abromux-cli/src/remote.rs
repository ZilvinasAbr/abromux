//! `abromux remote …`: phone access, which every abromux server serves the
//! same way (abromux-server's `phone`), on a Mac and on a Linux host. The
//! settings change through the binary's [`Host::phone_set`](crate::Host):
//! the app's config file on a Mac, the server's `phone.json` on a host.

use crate::{host, ipc};
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

fn call(method: &str, params: Value) -> Result<Value, String> {
    ipc::call(method, params).map_err(|e| format!("{e:#}"))
}

fn status() -> Result<Value, String> {
    call("phone.status", json!({}))
}

pub fn run(pos: &[String], opts: &Map<String, Value>, as_json: bool) -> Result<(), String> {
    let sub = pos.first().map(String::as_str).unwrap_or("status");
    let arg = pos.get(1).map(String::as_str);
    let port = |name: &str| -> Result<Option<u16>, String> {
        match opts.get(name) {
            Some(Value::String(p)) => p
                .parse()
                .map(Some)
                .map_err(|_| format!("--{name} needs a port number")),
            _ => Ok(None),
        }
    };
    let set = |key: &str, value: Option<Value>| host().phone_set(key, value);
    match sub {
        "status" => {
            let st = status()?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&st).unwrap());
                return Ok(());
            }
            print_status(&st);
            Ok(())
        }
        "enable" | "on" => {
            if let Some(p) = port("port")? {
                set("port", Some(json!(p)))?;
            }
            if let Some(p) = port("https-port")? {
                if ![443, 8443, 10000].contains(&p) {
                    return Err("--https-port: tailscale serve takes 443, 8443 or 10000".into());
                }
                set("httpsPort", Some(json!(p)))?;
            }
            set("enabled", Some(json!(true)))?;
            // The server sets up `tailscale serve` on its own: wait for how
            // that went.
            let end = Instant::now() + Duration::from_secs(20);
            let st = loop {
                let st = status()?;
                let settled = st["serve"].is_string()
                    || st["serve_error"].is_string()
                    || st["error"].is_string();
                if settled || Instant::now() > end {
                    break st;
                }
                std::thread::sleep(Duration::from_millis(200));
            };
            if let Some(e) = st["error"].as_str().or(st["serve_error"].as_str()) {
                // Not serving after all: off again, so nothing claims it is.
                let _ = set("enabled", None);
                return Err(format!("phone access couldn't start: {e}"));
            }
            // Still setting up after all that time: no pairing steps for
            // what may not work yet. It stays on, and may yet come up.
            if !st["serve"].is_string() {
                return Err(
                    "phone access is on, but tailscale serve isn't set up after 20 seconds; \
                     see `abromux remote status`"
                        .into(),
                );
            }
            pair(&st);
            Ok(())
        }
        "disable" | "off" => {
            let was = status()?["enabled"] == true;
            set("enabled", None)?;
            // The server takes it off the tailnet on its own: wait for how.
            let end = Instant::now() + Duration::from_secs(20);
            while was && Instant::now() < end {
                let st = status()?;
                if let Some(e) = st["unserved"].as_str() {
                    return Err(format!("phone access is off, but tailscale serve: {e}"));
                }
                if st["unserved"] == true {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            println!("Phone access is off.");
            Ok(())
        }
        "pair" | "qr" | "url" => {
            let st = status()?;
            if st["enabled"] != true {
                return Err("phone access is off; turn it on with `abromux remote enable`".into());
            }
            pair(&st);
            Ok(())
        }
        "allow" | "deny" => {
            let login = arg.ok_or_else(|| format!("remote {sub}: missing <login>"))?;
            let st = status()?;
            let mut allow: Vec<String> = st["settings"]["allow"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
            allow.retain(|a| !a.eq_ignore_ascii_case(login));
            if sub == "allow" {
                allow.push(login.to_string());
            }
            set("allow", (!allow.is_empty()).then(|| json!(allow)))?;
            let owner = st["owner"].as_str().map(String::from);
            println!(
                "Allowed: {}",
                owner
                    .into_iter()
                    .chain(allow)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            Ok(())
        }
        "push" => match arg.unwrap_or("list") {
            "test" => {
                let r = call("phone.push", json!({ "action": "test" }))?;
                println!("Sending to {} phone(s).", r["sending"]);
                Ok(())
            }
            "clear" => {
                let r = call("phone.push", json!({ "action": "clear" }))?;
                println!("Forgot {} phone(s).", r["forgot"]);
                Ok(())
            }
            // The iPhone app's notifications: the APNs auth key (.p8) from
            // the Apple developer account the app is signed with.
            "apns" => {
                let file = pos.get(2).ok_or(
                    "remote push apns <AuthKey.p8> --key-id <id> --team-id <id> (or `none` to forget it)",
                )?;
                let (key, key_id, team_id) = if file == "none" {
                    (String::new(), String::new(), String::new())
                } else {
                    let key = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
                    let opt = |n: &str| opts.get(n).and_then(Value::as_str).map(String::from);
                    // AuthKey_<KEYID>.p8 names its key id.
                    let from_name = std::path::Path::new(file)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .and_then(|s| s.strip_prefix("AuthKey_"))
                        .map(String::from);
                    let key_id = opt("key-id")
                        .or(from_name)
                        .ok_or("--key-id: the key's 10-character id")?;
                    let team_id =
                        opt("team-id").ok_or("--team-id: the developer team's 10-character id")?;
                    (key, key_id, team_id)
                };
                let r = call(
                    "phone.push",
                    json!({ "action": "apns", "key": key, "keyId": key_id, "teamId": team_id }),
                )?;
                match r["key"].as_str() {
                    Some(k) => println!(
                        "iPhone app notifications: signed with key {k}; {} iPhone(s).",
                        r["devices"]
                    ),
                    None => println!("iPhone app notifications: off (no key)."),
                }
                Ok(())
            }
            "list" => {
                let r = call("phone.push", json!({ "action": "list" }))?;
                for s in r.as_array().into_iter().flatten() {
                    println!("{}", s["endpoint"].as_str().unwrap_or_default());
                }
                Ok(())
            }
            s => Err(format!(
                "remote push: unknown {s:?} (list, test, clear, apns)"
            )),
        },
        s => Err(format!(
            "remote: unknown subcommand {s:?} (status, enable, disable, pair, allow, deny, push)"
        )),
    }
}

fn print_status(st: &Value) {
    if st["enabled"] != true {
        println!("Phone access is off. Turn it on with `abromux remote enable`.");
        return;
    }
    println!("Phone access: on ({})", st["name"].as_str().unwrap_or("abromux"));
    match st["url"].as_str() {
        Some(url) => println!("  URL:     {url}"),
        None => println!("  URL:     unknown (is Tailscale running?)"),
    }
    let allowed: Vec<String> = st["owner"]
        .as_str()
        .map(String::from)
        .into_iter()
        .chain(
            st["allow"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(String::from)),
        )
        .collect();
    println!("  allowed: {}", allowed.join(", "));
    match (st["serve"].as_str(), st["serve_error"].as_str(), st["error"].as_str()) {
        (_, _, Some(e)) => println!("  error:   {e}"),
        (_, Some(e), _) => println!("  tailscale serve: {e}"),
        (Some(s), _, _) => println!("  tailscale serve: {s}"),
        _ => println!("  tailscale serve: being set up"),
    }
    println!(
        "  {} phone(s) connected{}",
        st["clients"],
        if st["awake"] == true {
            ", keeping the Mac awake (an agent is working)"
        } else {
            ""
        }
    );
    println!("  notifications: {} phone(s)", st["push_subscriptions"]);
    match st["apns"]["key"].as_str() {
        Some(k) => println!("  iPhone app: {} iPhone(s), key {k}", st["apns"]["devices"]),
        None if st["apns"]["devices"].as_u64().unwrap_or(0) > 0 => println!(
            "  iPhone app: {} iPhone(s), no key to notify them (`abromux remote push apns`)",
            st["apns"]["devices"]
        ),
        None => {}
    }
}

/// The URL, as text and as a QR code to scan with the phone's camera.
fn pair(st: &Value) {
    let Some(url) = st["url"].as_str() else {
        println!("Phone access is on, but this machine's tailnet name is unknown: is Tailscale running?");
        return;
    };
    if let Ok(code) = qrcode::QrCode::new(url.as_bytes()) {
        let art = code
            .render::<qrcode::render::unicode::Dense1x2>()
            .dark_color(qrcode::render::unicode::Dense1x2::Light)
            .light_color(qrcode::render::unicode::Dense1x2::Dark)
            .quiet_zone(true)
            .build();
        println!("{art}");
    }
    println!("Phone access is on: {url}");
    println!();
    let who: Vec<String> = st["owner"]
        .as_str()
        .map(String::from)
        .into_iter()
        .chain(
            st["allow"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(String::from)),
        )
        .collect();
    println!(
        "On the phone (signed in to Tailscale as {}):",
        who.join(" or ")
    );
    println!("  1. Scan the code, or open the URL in Safari.");
    println!("  2. Share → Add to Home Screen, then open abromux from there.");
    println!("  3. Open Notifications in the app and tap Turn On Alerts.");
}

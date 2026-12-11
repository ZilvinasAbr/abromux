//! Flexible Jira ticket status store: `acli` when available, else REST API
//! (Jira Cloud Basic auth or Jira Server/DC PAT Bearer auth, plus unauthenticated
//! localhost digital twins).

use crate::settings::Settings;
use crate::theme::pal;
use base64::Engine as _;
use gpui::{App, AppContext as _, Context, Entity, Global, Rgba, rgb, rgba};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const KEYCHAIN_SERVICE: &str = "abromux-jira";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusCategory {
    New,
    Indeterminate,
    Done,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JiraIssue {
    pub key: String,
    pub status: String,
    pub category: StatusCategory,
    pub summary: Option<String>,
    pub url: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct Config {
    host: Option<String>,
    provider: String,
    email: Option<String>,
    token: Option<String>,
    poll_every: Option<Duration>,
    acli_bin: String,
}

pub struct JiraStore {
    pub issues: HashMap<String, JiraIssue>,
    pub watched: BTreeSet<String>,
    pub active_provider: Option<&'static str>,
    pub last_error: Option<String>,
    pub last_fetch: Option<Instant>,
    pub in_flight: bool,
    acli_disabled_until: Option<Instant>,
    polling_started: bool,
}

struct StoreGlobal(Entity<JiraStore>);
impl Global for StoreGlobal {}

pub fn init(cx: &mut App) -> Entity<JiraStore> {
    if let Some(g) = cx.try_global::<StoreGlobal>() {
        return g.0.clone();
    }
    let e = cx.new(|cx| {
        let mut s = JiraStore {
            issues: HashMap::new(),
            watched: BTreeSet::new(),
            active_provider: None,
            last_error: None,
            last_fetch: None,
            in_flight: false,
            acli_disabled_until: None,
            polling_started: false,
        };
        s.start_polling(cx);
        s
    });
    cx.set_global(StoreGlobal(e.clone()));
    e
}

pub fn store(cx: &App) -> Entity<JiraStore> {
    cx.global::<StoreGlobal>().0.clone()
}

/// Configured Jira origin (`ABROMUX_JIRA_HOST` > `settings.jira.host`).
pub fn configured_host(cx: &App) -> Option<String> {
    if let Ok(h) = std::env::var("ABROMUX_JIRA_HOST")
        && !h.trim().is_empty()
    {
        return abromux_core::links::origin(&h);
    }
    cx.global::<Settings>()
        .jira
        .host
        .as_deref()
        .and_then(abromux_core::links::origin)
}

/// Browser URL for a Jira ticket key, if `jira.host` (or env) is set.
pub fn jira_url_for(key: &str, cx: &App) -> Option<String> {
    let base = configured_host(cx)?;
    Some(format!("{}/browse/{key}", base.trim_end_matches('/')))
}

pub fn has_saved_token(cx: &App) -> bool {
    let Some(host) = configured_host(cx) else {
        return false;
    };
    abromux_platform::keychain::get(KEYCHAIN_SERVICE, &host).is_some()
}

pub fn save_token(host: &str, token: &str) -> Result<(), String> {
    if std::env::var_os("ABROMUX_JIRA_NO_KEYCHAIN").is_some() {
        return Ok(());
    }
    let origin = abromux_core::links::origin(host)
        .ok_or_else(|| "Enter a valid Jira host first".to_string())?;
    abromux_platform::keychain::set(KEYCHAIN_SERVICE, &origin, token)
}

pub fn delete_token(host: &str) -> Result<(), String> {
    if std::env::var_os("ABROMUX_JIRA_NO_KEYCHAIN").is_some() {
        return Ok(());
    }
    let origin = abromux_core::links::origin(host)
        .ok_or_else(|| "Enter a valid Jira host first".to_string())?;
    abromux_platform::keychain::delete(KEYCHAIN_SERVICE, &origin)
}

/// `(background, text)` colors for a Jira status badge in the sidebar.
pub fn status_colors(cat: StatusCategory, filled: bool) -> (Rgba, Rgba) {
    if filled {
        return match cat {
            StatusCategory::Done => (rgba(0xffffff28), rgb(0xffffff)),
            StatusCategory::Indeterminate => (rgba(0xffffff28), rgb(0xffffff)),
            StatusCategory::New | StatusCategory::Unknown => (rgba(0xffffff20), rgba(0xffffffe6)),
        };
    }
    let dark = crate::theme::is_dark();
    match cat {
        StatusCategory::Done => {
            if dark {
                (rgba(0x35b5972a), rgb(0x5ed6b7))
            } else {
                (rgba(0x1085481f), rgb(0x108548))
            }
        }
        StatusCategory::Indeterminate => {
            if dark {
                (rgba(0x64a7e92a), rgb(0x80bfff))
            } else {
                (rgba(0x0b5cad1a), rgb(0x0b5cad))
            }
        }
        StatusCategory::New | StatusCategory::Unknown => {
            (rgba(pal().hover), rgb(pal().muted))
        }
    }
}

fn read_config(cx: &App) -> Config {
    let s = &cx.global::<Settings>().jira;
    let host = configured_host(cx);
    let provider = std::env::var("ABROMUX_JIRA_PROVIDER")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| s.provider.clone())
        .unwrap_or_else(|| "auto".into())
        .to_ascii_lowercase();
    let email = std::env::var("ABROMUX_JIRA_EMAIL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| s.email.clone())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let token = std::env::var("ABROMUX_JIRA_TOKEN")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            std::env::var("JIRA_API_TOKEN")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .or_else(|| {
            if std::env::var_os("ABROMUX_JIRA_NO_KEYCHAIN").is_some() {
                None
            } else {
                host.as_deref()
                    .and_then(|h| abromux_platform::keychain::get(KEYCHAIN_SERVICE, h))
            }
        });
    let poll_every = match s
        .polling
        .as_deref()
        .unwrap_or("medium")
        .to_ascii_lowercase()
        .as_str()
    {
        "off" | "disabled" => None,
        "low" => Some(Duration::from_secs(240)),
        "high" => Some(Duration::from_secs(15)),
        _ => Some(Duration::from_secs(60)),
    };
    let acli_bin = std::env::var("ABROMUX_ACLI_BIN")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "acli".into());
    Config {
        host,
        provider,
        email,
        token,
        poll_every,
        acli_bin,
    }
}

impl JiraStore {
    pub fn set_watched(&mut self, keys: BTreeSet<String>, cx: &mut Context<Self>) {
        if self.watched == keys {
            return;
        }
        let has_missing = keys.iter().any(|k| !self.issues.contains_key(k));
        self.watched = keys;
        if has_missing && !self.watched.is_empty() {
            self.fetch_now(cx);
        }
    }

    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        self.acli_disabled_until = None;
        self.fetch_now(cx);
    }

    fn start_polling(&mut self, cx: &mut Context<Self>) {
        if self.polling_started {
            return;
        }
        self.polling_started = true;
        cx.spawn(async move |this, cx| {
            loop {
                let wait = cx
                    .update(|cx| {
                        read_config(cx)
                            .poll_every
                            .unwrap_or(Duration::from_secs(60))
                    })
                    .unwrap_or(Duration::from_secs(60));
                cx.background_executor().timer(wait).await;
                let ok = this.update(cx, |this, cx| {
                    let cfg = read_config(cx);
                    if cfg.poll_every.is_none() || this.watched.is_empty() {
                        return;
                    }
                    let due = this
                        .last_fetch
                        .is_none_or(|t| t.elapsed() >= cfg.poll_every.unwrap_or(wait));
                    if due {
                        this.fetch_now(cx);
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn fetch_now(&mut self, cx: &mut Context<Self>) {
        if self.in_flight || self.watched.is_empty() {
            return;
        }
        let cfg = read_config(cx);
        if cfg.poll_every.is_none() {
            return;
        }
        let keys: Vec<String> = self.watched.iter().cloned().collect();
        let skip_acli = self
            .acli_disabled_until
            .is_some_and(|until| Instant::now() < until);
        self.in_flight = true;

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { fetch_issues(&cfg, &keys, skip_acli) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.in_flight = false;
                this.last_fetch = Some(Instant::now());
                match outcome {
                    Ok((provider, list)) => {
                        this.active_provider = Some(provider);
                        this.last_error = None;
                        for issue in list {
                            this.issues.insert(issue.key.clone(), issue);
                        }
                    }
                    Err((disable_acli, err)) => {
                        if disable_acli {
                            this.acli_disabled_until =
                                Some(Instant::now() + Duration::from_secs(300));
                        }
                        this.last_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn is_localhost_url(host: &str) -> bool {
    host.starts_with("http://localhost")
        || host.starts_with("http://127.0.0.1")
        || host.starts_with("http://[::1]")
}

/// Returns `Ok((provider_name, issues))` or `Err((should_cooldown_acli, message))`.
fn fetch_issues(
    cfg: &Config,
    keys: &[String],
    skip_acli: bool,
) -> Result<(&'static str, Vec<JiraIssue>), (bool, String)> {
    let try_acli = match cfg.provider.as_str() {
        "acli" => true,
        "rest" => false,
        _ => !skip_acli,
    };

    let mut acli_err = None;
    let mut cooldown_acli = false;
    if try_acli {
        match fetch_via_acli(&cfg.acli_bin, keys, cfg.host.as_deref()) {
            Ok(issues) => return Ok(("acli", issues)),
            Err(err) => {
                if cfg.provider == "acli" {
                    return Err((false, err));
                }
                cooldown_acli = true;
                acli_err = Some(err);
            }
        }
    }

    let Some(host) = cfg.host.as_deref() else {
        return Err((
            cooldown_acli,
            acli_err.unwrap_or_else(|| "Jira host is not configured".into()),
        ));
    };
    let allow_unauth = is_localhost_url(host);
    if cfg.token.is_none() && !allow_unauth {
        return Err((
            cooldown_acli,
            acli_err.unwrap_or_else(|| "Jira API token is not configured".into()),
        ));
    }

    fetch_via_rest(host, cfg.email.as_deref(), cfg.token.as_deref(), keys)
        .map(|issues| ("rest", issues))
        .map_err(|e| (cooldown_acli, e))
}

fn fetch_via_acli(
    bin: &str,
    keys: &[String],
    host: Option<&str>,
) -> Result<Vec<JiraIssue>, String> {
    let jql = format!("key in ({})", keys.join(","));
    let out = Command::new(bin)
        .args([
            "jira",
            "workitem",
            "search",
            "--jql",
            &jql,
            "--fields",
            "key,summary,status",
            "--json",
        ])
        .output()
        .map_err(|e| format!("acli unavailable: {e}"))?;

    if out.status.success() {
        let val: Value =
            serde_json::from_slice(&out.stdout).map_err(|e| format!("acli JSON: {e}"))?;
        return Ok(parse_issues_value(&val, host));
    }

    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    // Fallback to per-key `acli jira workitem view <KEY> --json` if search flags differ.
    let mut collected = Vec::new();
    for key in keys {
        let view = Command::new(bin)
            .args(["jira", "workitem", "view", key, "--json"])
            .output()
            .map_err(|e| format!("acli unavailable: {e}"))?;
        if !view.status.success() {
            return Err(if stderr.is_empty() {
                String::from_utf8_lossy(&view.stderr).trim().to_string()
            } else {
                stderr
            });
        }
        let val: Value =
            serde_json::from_slice(&view.stdout).map_err(|e| format!("acli view JSON: {e}"))?;
        collected.extend(parse_issues_value(&val, host));
    }
    Ok(collected)
}

fn fetch_via_rest(
    host: &str,
    email: Option<&str>,
    token: Option<&str>,
    keys: &[String],
) -> Result<Vec<JiraIssue>, String> {
    let base = host.trim_end_matches('/');
    let jql = url_encode(&format!("key in ({})", keys.join(",")));
    let paths: &[&str] = if email.is_some() {
        &["/rest/api/3/search/jql", "/rest/api/2/search"]
    } else {
        &["/rest/api/2/search", "/rest/api/3/search/jql"]
    };

    let auth_header = match (email, token) {
        (Some(em), Some(tok)) => {
            let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{em}:{tok}"));
            Some(format!("Authorization: Basic {encoded}"))
        }
        (None, Some(tok)) => Some(format!("Authorization: Bearer {tok}")),
        (_, None) => None,
    };

    let mut last_err = String::new();
    for path in paths {
        let url = format!("{base}{path}?jql={jql}&fields=summary,status");
        match curl_json_get(&url, auth_header.as_deref()) {
            Ok((200..=299, body)) => {
                let val: Value =
                    serde_json::from_slice(&body).map_err(|e| format!("Jira REST JSON: {e}"))?;
                return Ok(parse_issues_value(&val, Some(base)));
            }
            Ok((404 | 410, _)) => {
                last_err = format!("HTTP 404 at {path}");
                continue;
            }
            Ok((status, body)) => {
                let text = String::from_utf8_lossy(&body);
                return Err(format!("Jira HTTP {status}: {}", text.trim()));
            }
            Err(e) => return Err(e),
        }
    }
    Err(if last_err.is_empty() {
        "Jira REST request failed".into()
    } else {
        last_err
    })
}

fn curl_json_get(url: &str, auth_header: Option<&str>) -> Result<(u16, Vec<u8>), String> {
    let mut child = Command::new("curl")
        .args(["-sS", "--max-time", "15", "-w", "\n%{http_code}", "-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("running curl: {e}"))?;
    {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "missing curl stdin".to_string())?;
        writeln!(stdin, "url = \"{}\"", escape_curl_cfg(url))
            .and_then(|_| writeln!(stdin, "header = \"Accept: application/json\""))
            .and_then(|_| {
                if let Some(auth) = auth_header {
                    writeln!(stdin, "header = \"{}\"", escape_curl_cfg(auth))
                } else {
                    Ok(())
                }
            })
            .map_err(|e| format!("writing curl config: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("waiting for curl: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "curl failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let raw = &out.stdout;
    let Some(pos) = raw.iter().rposition(|&b| b == b'\n') else {
        return Err("unexpected curl response".into());
    };
    let status: u16 = std::str::from_utf8(&raw[pos + 1..])
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .ok_or_else(|| "invalid HTTP status from curl".to_string())?;
    Ok((status, raw[..pos].to_vec()))
}

fn escape_curl_cfg(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            other => {
                out.push('%');
                out.push_str(&format!("{other:02X}"));
            }
        }
    }
    out
}

pub fn parse_issues_value(val: &Value, host: Option<&str>) -> Vec<JiraIssue> {
    let items: Vec<&Value> = if let Some(arr) = val.get("issues").and_then(Value::as_array) {
        arr.iter().collect()
    } else if let Some(arr) = val.as_array() {
        arr.iter().collect()
    } else if val.get("key").is_some() {
        vec![val]
    } else {
        vec![]
    };
    items.into_iter().filter_map(|v| parse_issue(v, host)).collect()
}

fn parse_issue(val: &Value, host: Option<&str>) -> Option<JiraIssue> {
    let key = val.get("key")?.as_str()?.trim().to_string();
    if key.is_empty() {
        return None;
    }
    let fields = val.get("fields").unwrap_or(val);
    let summary = fields
        .get("summary")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let status_val = fields.get("status").unwrap_or(&Value::Null);
    let status = status_val
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| status_val.as_str())
        .unwrap_or("Unknown")
        .trim()
        .to_string();

    let cat_key = status_val
        .get("statusCategory")
        .and_then(|c| c.get("key").or_else(|| c.get("name")))
        .and_then(Value::as_str);
    let category = category_from(cat_key, &status);
    let url = host.map(|h| format!("{}/browse/{key}", h.trim_end_matches('/')));

    Some(JiraIssue {
        key,
        status,
        category,
        summary,
        url,
    })
}

pub fn category_from(cat_key: Option<&str>, status_name: &str) -> StatusCategory {
    if let Some(k) = cat_key {
        match k.trim().to_ascii_lowercase().as_str() {
            "new" | "to do" => return StatusCategory::New,
            "indeterminate" | "in progress" => return StatusCategory::Indeterminate,
            "done" => return StatusCategory::Done,
            _ => {}
        }
    }
    let lower = status_name.trim().to_ascii_lowercase();
    if lower.contains("done")
        || lower.contains("closed")
        || lower.contains("resolved")
        || lower.contains("merged")
        || lower.contains("complete")
    {
        StatusCategory::Done
    } else if lower.contains("progress")
        || lower.contains("review")
        || lower.contains("qa")
        || lower.contains("testing")
        || lower.contains("blocked")
    {
        StatusCategory::Indeterminate
    } else if lower.contains("to do") || lower.contains("todo") || lower.contains("open") || lower.contains("backlog") {
        StatusCategory::New
    } else {
        StatusCategory::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_cloud_v3_and_server_v2_responses() {
        let v3 = json!({
            "issues": [
                {
                    "key": "PAY-1423",
                    "fields": {
                        "summary": "Fix browser zoom",
                        "status": {
                            "name": "In Review",
                            "statusCategory": { "key": "indeterminate" }
                        }
                    }
                },
                {
                    "key": "PAY-1425",
                    "fields": {
                        "summary": "Shipped",
                        "status": {
                            "name": "Done",
                            "statusCategory": { "key": "done" }
                        }
                    }
                }
            ]
        });
        let issues = parse_issues_value(&v3, Some("https://acme.atlassian.net"));
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].key, "PAY-1423");
        assert_eq!(issues[0].status, "In Review");
        assert_eq!(issues[0].category, StatusCategory::Indeterminate);
        assert_eq!(issues[0].summary.as_deref(), Some("Fix browser zoom"));
        assert_eq!(
            issues[0].url.as_deref(),
            Some("https://acme.atlassian.net/browse/PAY-1423")
        );
        assert_eq!(issues[1].category, StatusCategory::Done);
    }

    #[test]
    fn parses_acli_array_and_single_object() {
        let arr = json!([
            {
                "key": "PAY-1426",
                "fields": {
                    "summary": "Backlog item",
                    "status": { "name": "To Do", "statusCategory": { "key": "new" } }
                }
            }
        ]);
        let list = parse_issues_value(&arr, None);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].category, StatusCategory::New);

        let single = json!({
            "key": "PAY-1427",
            "status": "In Progress",
            "summary": "Flat acli object"
        });
        let list2 = parse_issues_value(&single, None);
        assert_eq!(list2.len(), 1);
        assert_eq!(list2[0].status, "In Progress");
        assert_eq!(list2[0].category, StatusCategory::Indeterminate);
    }
}

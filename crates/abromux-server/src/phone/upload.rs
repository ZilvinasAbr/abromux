//! Files a phone sends to this machine (a photo, a document), for a
//! terminal to use: written under `~/.abromux/uploads/`, and the phone
//! types the path. Over the phone's WebSocket, in pieces (a message is at
//! most 1 MiB):
//!
//! - `{"method":"file.upload","params":{"name":"IMG_1.jpg","data":"<base64>"}}`
//!   → `{"upload":"<token>","path":"/home/…/IMG_1.jpg"}`, the file started.
//! - then `{"upload":"<token>","data":"<base64>"}` for each next piece, and
//!   `"done":true` on the last (or on the first, for a small file) →
//!   `{"path":..,"size":n}`.
//!
//! A token is only good on the connection that started it.

use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Larger than this, the upload is refused (and what came is removed).
const MAX_SIZE: u64 = 512 << 20;

/// Uploads started on one connection.
#[derive(Default)]
pub struct Uploads {
    open: HashMap<String, (PathBuf, File, u64)>,
    next: u64,
}

impl Drop for Uploads {
    fn drop(&mut self) {
        // Never finished: the connection went first.
        for (_, (path, ..)) in self.open.drain() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Where uploads go: `$ABROMUX_UPLOADS_DIR`, else `~/.abromux/uploads`.
pub fn root() -> PathBuf {
    std::env::var_os("ABROMUX_UPLOADS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| abromux_core::paths::home().join(".abromux/uploads"))
}

/// A file name that stays in its folder: no separators, no leading dots,
/// nothing a shell would trip over left unquoted.
fn clean(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut s: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    while s.starts_with('.') {
        s.remove(0);
    }
    if s.is_empty() {
        s = "upload".into();
    }
    s.chars().take(120).collect()
}

/// `name` in `dir`, numbered if it's taken.
fn free(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (2..)
        .map(|n| dir.join(format!("{stem}-{n}{ext}")))
        .find(|p| !p.exists())
        .unwrap()
}

fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    // Days since 1970 to a civil date (Howard Hinnant's algorithm).
    let z = secs.div_euclid(86400) + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

impl Uploads {
    /// One `file.upload` call: its result.
    pub fn call(&mut self, p: &Value) -> Result<Value, String> {
        let data = base64::engine::general_purpose::STANDARD
            .decode(p["data"].as_str().unwrap_or_default())
            .map_err(|e| format!("file.upload: {e}"))?;
        let token = match p["upload"].as_str() {
            Some(t) => t.to_string(),
            None => {
                let name = clean(p["name"].as_str().unwrap_or("upload"));
                let dir = root().join(today());
                std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                let path = free(&dir, &name);
                let file = File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                self.next += 1;
                let token = format!("u{}", self.next);
                self.open.insert(token.clone(), (path, file, 0));
                token
            }
        };
        let (path, file, size) = self
            .open
            .get_mut(&token)
            .ok_or("file.upload: no such upload")?;
        *size += data.len() as u64;
        if *size > MAX_SIZE {
            let (path, ..) = self.open.remove(&token).unwrap();
            let _ = std::fs::remove_file(path);
            return Err(format!("file.upload: larger than {} MiB", MAX_SIZE >> 20));
        }
        file.write_all(&data)
            .map_err(|e| format!("file.upload: {e}"))?;
        let shown = path.to_string_lossy().into_owned();
        if p["done"] == true {
            let (_, file, size) = self.open.remove(&token).unwrap();
            file.sync_all().ok();
            return Ok(json!({ "path": shown, "size": size }));
        }
        Ok(json!({ "upload": token, "path": shown }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_stay_in_their_folder() {
        assert_eq!(clean("../../etc/passwd"), "passwd");
        assert_eq!(clean(".bashrc"), "bashrc");
        assert_eq!(clean("My Photo (1).HEIC"), "My-Photo--1-.HEIC");
        assert_eq!(clean(""), "upload");
    }

    #[test]
    fn uploads_in_pieces() {
        let dir = std::env::temp_dir().join(format!("abx-up-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // SAFETY: only this test reads it.
        unsafe { std::env::set_var("ABROMUX_UPLOADS_DIR", &dir) };
        let b64 = |s: &[u8]| base64::engine::general_purpose::STANDARD.encode(s);
        let mut u = Uploads::default();
        let first = u
            .call(&json!({ "name": "a b.txt", "data": b64(b"hello ") }))
            .unwrap();
        let token = first["upload"].as_str().unwrap();
        let last = u
            .call(&json!({ "upload": token, "data": b64(b"world"), "done": true }))
            .unwrap();
        let path = last["path"].as_str().unwrap();
        assert!(path.ends_with("a-b.txt"), "{path}");
        assert_eq!(std::fs::read(path).unwrap(), b"hello world");
        assert!(u.call(&json!({ "upload": token, "data": "" })).is_err());
        let again = u
            .call(&json!({ "name": "a b.txt", "data": b64(b"x"), "done": true }))
            .unwrap();
        assert!(
            again["path"].as_str().unwrap().ends_with("a-b-2.txt"),
            "{again}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! Generic secret storage in the OS keychain.

/// Read a saved secret for `(service, account)`.
pub fn get(service: &str, account: &str) -> Option<String> {
    os::get(service, account)
}

/// Save or update a secret for `(service, account)` without placing it in `argv`.
pub fn set(service: &str, account: &str, secret: &str) -> Result<(), String> {
    os::set(service, account, secret)
}

/// Remove a saved secret for `(service, account)`.
pub fn delete(service: &str, account: &str) -> Result<(), String> {
    os::delete(service, account)
}

#[cfg(target_os = "macos")]
mod os {
    use std::{
        io::Write as _,
        process::{Command, Stdio},
    };

    const SECURITY: &str = "/usr/bin/security";

    pub fn get(service: &str, account: &str) -> Option<String> {
        let out = Command::new(SECURITY)
            .args(["find-generic-password", "-s", service, "-a", account, "-w"])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let val = String::from_utf8(out.stdout).ok()?.trim().to_string();
        (out.status.success() && !val.is_empty()).then_some(val)
    }

    pub fn set(service: &str, account: &str, secret: &str) -> Result<(), String> {
        let bad = |s: &str| s.contains(['"', '\\', '\n', '\r']);
        if bad(service) || bad(account) || bad(secret) {
            return Err("the value contains characters a Keychain item cannot take".into());
        }
        let mut child = Command::new(SECURITY)
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("running security: {e}"))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "missing security stdin".to_string())?;
        writeln!(
            stdin,
            "add-generic-password -U -s \"{service}\" -l \"{service}\" -a \"{account}\" -w \"{secret}\""
        )
        .map_err(|e| format!("writing security stdin: {e}"))?;
        drop(stdin);
        let out = child
            .wait_with_output()
            .map_err(|e| format!("waiting for security: {e}"))?;
        let err = String::from_utf8_lossy(&out.stderr);
        if !out.status.success() || !err.trim().is_empty() {
            return Err(format!("couldn't save in Keychain: {}", err.trim()));
        }
        Ok(())
    }

    pub fn delete(service: &str, account: &str) -> Result<(), String> {
        let out = Command::new(SECURITY)
            .args(["delete-generic-password", "-s", service, "-a", account])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("running security: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("could not be found") {
            return Ok(());
        }
        Err(format!("couldn't remove from Keychain: {}", err.trim()))
    }
}

#[cfg(target_os = "linux")]
mod os {
    pub fn get(_service: &str, _account: &str) -> Option<String> {
        None
    }

    pub fn set(_service: &str, _account: &str, _secret: &str) -> Result<(), String> {
        Err("keychain not configured on Linux".into())
    }

    pub fn delete(_service: &str, _account: &str) -> Result<(), String> {
        Err("keychain not configured on Linux".into())
    }
}

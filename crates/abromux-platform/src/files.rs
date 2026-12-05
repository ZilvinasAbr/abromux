//! How many files the app may have open at once.
//!
//! Every terminal tab holds a pty and a few copies of it, so the soft limit
//! a GUI app starts with runs out after a few dozen tabs: 256 on macOS when
//! launched from Finder or the Dock (launchd's default), often 1024 on Linux.
//! Opening another tab then fails with "Too many open files" (EMFILE).
//! [`raise_open_files_limit`] lifts the soft limit to what the hard limit
//! allows, as other terminal apps do.

/// Asked for when the hard limit is unlimited; also macOS's `OPEN_MAX`, the
/// most `setrlimit` takes there for the soft limit on some versions.
const FALLBACK: libc::rlim_t = 10240;

/// Raises this process's soft limit on open files as far as the hard limit
/// allows, and returns the new soft limit, or `None` if it couldn't change
/// it. Never lowers it. Shells started afterwards inherit the new limit.
pub fn raise_open_files_limit() -> Option<libc::rlim_t> {
    let mut rl = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit only writes the struct we pass.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) } != 0 {
        return None;
    }
    let want = if rl.rlim_max == libc::RLIM_INFINITY {
        FALLBACK.max(per_process_max().unwrap_or(0))
    } else {
        rl.rlim_max
    };
    if rl.rlim_cur != libc::RLIM_INFINITY && rl.rlim_cur >= want {
        return Some(rl.rlim_cur);
    }
    // macOS refuses a soft limit over kern.maxfilesperproc (and, on some
    // versions, over OPEN_MAX), so step down until one is taken.
    for cur in [
        want,
        per_process_max().unwrap_or(want).min(want),
        FALLBACK.min(want),
    ] {
        if cur <= rl.rlim_cur {
            continue;
        }
        let new = libc::rlimit {
            rlim_cur: cur,
            rlim_max: rl.rlim_max,
        };
        // SAFETY: setrlimit only reads the struct we pass.
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &new) } == 0 {
            return Some(cur);
        }
    }
    None
}

/// The kernel's per-process cap on open files, where there is one to ask.
#[cfg(target_os = "macos")]
fn per_process_max() -> Option<libc::rlim_t> {
    let mut value: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: the name is NUL-terminated and value/size describe a c_int.
    let ok = unsafe {
        libc::sysctlbyname(
            c"kern.maxfilesperproc".as_ptr(),
            (&mut value as *mut libc::c_int).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } == 0;
    (ok && value > 0).then_some(value as libc::rlim_t)
}

#[cfg(not(target_os = "macos"))]
fn per_process_max() -> Option<libc::rlim_t> {
    None
}

/// Block until any directory in `dirs` changes (entries added, removed or
/// renamed), or `timeout` passes: kqueue on macOS, no wakeups meanwhile.
/// True on a change or the timeout; false when none of `dirs` could be
/// watched or the wait failed (and on other platforms), for the caller to
/// fall back to polling.
#[cfg(target_os = "macos")]
pub fn wait_dirs_changed(
    dirs: &[std::path::PathBuf],
    timeout: Option<std::time::Duration>,
) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    let mut fds = Vec::new();
    for dir in dirs {
        let Ok(c) = CString::new(dir.as_os_str().as_bytes()) else {
            continue;
        };
        // SAFETY: c is NUL-terminated; O_EVTONLY watches the vnode without blocking unmounts.
        let fd = unsafe { libc::open(c.as_ptr(), libc::O_EVTONLY) };
        if fd >= 0 {
            fds.push(fd);
        }
    }
    if fds.is_empty() {
        return false;
    }
    // SAFETY: kqueue + kevent operate on valid fds, all closed before returning.
    let ok = unsafe {
        let kq = libc::kqueue();
        if kq < 0 {
            false
        } else {
            let changes: Vec<libc::kevent> = fds
                .iter()
                .map(|&fd| libc::kevent {
                    ident: fd as usize,
                    filter: libc::EVFILT_VNODE,
                    // EV_RECEIPT: each registration reports back (EV_ERROR,
                    // data 0 when it took) rather than as a pending event.
                    flags: libc::EV_ADD | libc::EV_CLEAR | libc::EV_RECEIPT,
                    fflags: libc::NOTE_WRITE
                        | libc::NOTE_EXTEND
                        | libc::NOTE_LINK
                        | libc::NOTE_RENAME
                        | libc::NOTE_DELETE,
                    data: 0,
                    udata: std::ptr::null_mut(),
                })
                .collect();
            let mut receipts: Vec<libc::kevent> = vec![std::mem::zeroed(); changes.len()];
            let n = libc::kevent(
                kq,
                changes.as_ptr(),
                changes.len() as i32,
                receipts.as_mut_ptr(),
                receipts.len() as i32,
                std::ptr::null(),
            );
            let registered = n > 0 && receipts[..n as usize].iter().any(|r| r.data == 0);
            let ts = timeout.map(|t| libc::timespec {
                tv_sec: t.as_secs() as libc::time_t,
                tv_nsec: t.subsec_nanos() as libc::c_long,
            });
            let ts_ptr = ts.as_ref().map_or(std::ptr::null(), |t| t as *const _);
            // A change, or the timeout (n == 0); an error event or a
            // failed wait is false.
            let changed = registered
                && loop {
                    let mut out: libc::kevent = std::mem::zeroed();
                    let n = libc::kevent(kq, std::ptr::null(), 0, &mut out, 1, ts_ptr);
                    if n < 0
                        && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                    {
                        continue;
                    }
                    break n == 0 || (n > 0 && out.flags & libc::EV_ERROR == 0);
                };
            libc::close(kq);
            changed
        }
    };
    for fd in fds {
        // SAFETY: opened above, closed once.
        unsafe { libc::close(fd) };
    }
    ok
}

#[cfg(not(target_os = "macos"))]
pub fn wait_dirs_changed(
    _dirs: &[std::path::PathBuf],
    _timeout: Option<std::time::Duration>,
) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn soft() -> libc::rlim_t {
        let mut rl = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) }, 0);
        rl.rlim_cur
    }

    #[test]
    fn raises_a_low_soft_limit() {
        // Start where a Finder-launched app does.
        let mut rl = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) };
        let low = libc::rlimit {
            rlim_cur: 256.min(rl.rlim_max),
            rlim_max: rl.rlim_max,
        };
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &low) }, 0);

        let raised = raise_open_files_limit().expect("raised");
        assert_eq!(soft(), raised);
        if rl.rlim_max > 256 {
            assert!(raised > 256, "still {raised}");
        }
        // Again is a no-op, never lower.
        assert_eq!(raise_open_files_limit(), Some(raised));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn wait_dirs_changed_sees_a_new_file_and_times_out() {
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("abx-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("x.sock");
        let f2 = file.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            std::fs::write(f2, b"").unwrap();
        });
        let start = Instant::now();
        assert!(wait_dirs_changed(
            std::slice::from_ref(&dir),
            Some(Duration::from_secs(10))
        ));
        assert!(start.elapsed() < Duration::from_secs(5));
        t.join().unwrap();
        // Nothing changes: back after the timeout, as a change.
        let start = Instant::now();
        assert!(wait_dirs_changed(
            std::slice::from_ref(&dir),
            Some(Duration::from_millis(100))
        ));
        assert!(start.elapsed() >= Duration::from_millis(90));
        // Nothing to watch.
        assert!(!wait_dirs_changed(
            &[dir.join("missing")],
            Some(Duration::from_millis(10))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

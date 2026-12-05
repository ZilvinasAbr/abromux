//! Keeps macOS from App Napping abromux while a terminal is printing.
//! Hidden or covered for a while, the app is napped and its main thread
//! (where output is drawn) slows several times over. A shell printing is
//! work the user asked for, so hold an NSProcessInfo activity while output
//! flows and let it go after a quiet spell.

use objc::{class, msg_send, runtime::Object, sel, sel_impl};
use std::{
    ffi::CString,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// NSActivityUserInitiatedAllowingIdleSystemSleep: no App Nap, but the Mac
/// may still sleep when idle.
const OPTIONS: u64 = 0x00FF_FFFF & !(1 << 20);
/// How long output must stop before the activity ends.
const QUIET: Duration = Duration::from_secs(2);

static EPOCH: OnceLock<Instant> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static LAST_MS: AtomicU64 = AtomicU64::new(0);
static TOKEN: Mutex<usize> = Mutex::new(0);

fn now_ms() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Note that a terminal produced output. Lock-free on the hot path; safe from
/// any thread.
pub fn output() {
    LAST_MS.store(now_ms(), Ordering::Relaxed);
    if ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let mut token = TOKEN.lock().unwrap();
    if *token != 0 {
        return;
    }
    *token = begin();
    ACTIVE.store(true, Ordering::Release);
    drop(token);
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(QUIET);
            let elapsed_ms = now_ms().saturating_sub(LAST_MS.load(Ordering::Relaxed));
            if elapsed_ms >= QUIET.as_millis() as u64 {
                let mut token = TOKEN.lock().unwrap();
                // Re-check under the lock in case output arrived just now.
                if now_ms().saturating_sub(LAST_MS.load(Ordering::Relaxed))
                    >= QUIET.as_millis() as u64
                {
                    let t = std::mem::take(&mut *token);
                    ACTIVE.store(false, Ordering::Release);
                    drop(token);
                    if t != 0 {
                        end(t);
                    }
                    return;
                }
            }
        }
    });
}

fn begin() -> usize {
    let reason = CString::new("Terminal output").unwrap();
    unsafe {
        let reason: *mut Object =
            msg_send![class!(NSString), stringWithUTF8String: reason.as_ptr()];
        let info: *mut Object = msg_send![class!(NSProcessInfo), processInfo];
        let token: *mut Object = msg_send![info, beginActivityWithOptions: OPTIONS reason: reason];
        let token: *mut Object = msg_send![token, retain];
        token as usize
    }
}

fn end(token: usize) {
    unsafe {
        let token = token as *mut Object;
        let info: *mut Object = msg_send![class!(NSProcessInfo), processInfo];
        let _: () = msg_send![info, endActivity: token];
        let _: () = msg_send![token, release];
    }
}

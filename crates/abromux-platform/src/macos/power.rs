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
    // SeqCst with the ender's ACTIVE store and LAST_MS re-check: either this
    // sees ACTIVE false (and starts a new activity once the ender is done),
    // or the ender sees this output and keeps the activity.
    LAST_MS.store(now_ms(), Ordering::SeqCst);
    if ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    let mut token = TOKEN.lock().unwrap();
    if *token != 0 {
        return;
    }
    *token = begin();
    ACTIVE.store(true, Ordering::SeqCst);
    drop(token);
    std::thread::spawn(|| {
        let quiet = |last: u64| now_ms().saturating_sub(last) >= QUIET.as_millis() as u64;
        loop {
            std::thread::sleep(QUIET);
            if !quiet(LAST_MS.load(Ordering::SeqCst)) {
                continue;
            }
            let mut token = TOKEN.lock().unwrap();
            ACTIVE.store(false, Ordering::SeqCst);
            // Output that came before `output()` could see ACTIVE false
            // keeps the activity going.
            if !quiet(LAST_MS.load(Ordering::SeqCst)) {
                ACTIVE.store(true, Ordering::SeqCst);
                continue;
            }
            let t = std::mem::take(&mut *token);
            drop(token);
            if t != 0 {
                end(t);
            }
            return;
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

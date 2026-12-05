//! `ABROMUX_STARTUP_TRACE=1`: how long each part of a launch took, on
//! stderr, in milliseconds since `main` started. For finding what makes
//! the window and control socket slow to come up.

use std::sync::OnceLock;
use std::time::Instant;

static START: OnceLock<Option<Instant>> = OnceLock::new();

/// At the top of `main`.
pub fn begin() {
    START.get_or_init(|| {
        std::env::var_os("ABROMUX_STARTUP_TRACE")
            .is_some_and(|v| v == "1")
            .then(Instant::now)
    });
}

/// `what` just finished.
pub fn mark(what: &str) {
    if let Some(Some(t)) = START.get() {
        eprintln!(
            "startup {:7.1} ms  {what}",
            t.elapsed().as_secs_f64() * 1000.
        );
    }
}

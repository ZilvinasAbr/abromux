//! Where a terminal's program runs, by `"persistence"`:
//!
//! - `Held` (`"abromux"`, the default): a PTY that abromux's holder
//!   keeps (`crate::hold`), so the shell outlives the app; read and written
//!   directly, like a local one.
//! - `Local` (`"cmux-like"`): a PTY of abromux's own (`portable-pty`); the
//!   shell ends with the app.
//! - `Remote`: a terminal on another machine's server, streamed
//!   (`crate::remote`); it runs on there whatever this app does.
//!
//! Output from either goes into a `Feed`, which the view drains on the main
//! thread.

pub use abromux_core::settings::Persistence;
use futures::channel::mpsc;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// Called on each read of a terminal's output (see [`on_output`]).
static ON_OUTPUT: OnceLock<fn()> = OnceLock::new();

/// Call `f` whenever a terminal produces output, from any thread: the app
/// keeps the OS from napping it meanwhile. Once is enough.
pub fn on_output(f: fn()) {
    let _ = ON_OUTPUT.set(f);
}

/// Output waiting for the main thread, and whether the program is gone.
#[derive(Default)]
pub struct Queue {
    /// Output since the last take, for what the view does with it besides
    /// parsing (OSC 99, streams to phones). With a parser installed, only
    /// once parsed, so the terminal already shows what the view hears of.
    pub bytes: Vec<u8>,
    /// Output for the view to parse itself, ahead of the end of `bytes`:
    /// there's no parser ([`Feed::install`]), as before the view installs
    /// one, or after a `reset` or [`Feed::uninstall`] took it away.
    pub unparsed: Vec<u8>,
    pub closed: bool,
    /// The whole screen to start from (libghostty-vt's snapshot), before
    /// `bytes`: what the server parsed, for a view with no screen of its own.
    pub reset: Option<Vec<u8>>,
}

/// Parses output into the view's terminal, on a thread of its own.
pub type Parser = Box<dyn FnMut(&[u8]) + Send>;

#[derive(Default)]
struct State {
    q: Queue,
    /// The parser, while its thread isn't using it.
    parser: Option<Parser>,
    installed: bool,
    /// The parser thread is in a batch.
    parsing: bool,
    /// The parser thread is waiting for output.
    idle: bool,
    /// Bumped by every install and uninstall: a parser thread of an older
    /// one stops.
    generation: u64,
}

/// Where readers put a program's output: appended to one buffer, with a wake
/// for the view, which takes it all at once (a flood costs one repaint).
///
/// With a [`Parser`] installed, a thread of the feed's own parses output as
/// it comes, a batch at a time, so a flood doesn't take the main thread
/// (and with it frames, keystrokes and every other terminal) away; the
/// reader goes on reading meanwhile. The view is woken after each batch.
#[derive(Clone)]
pub struct Feed {
    state: Arc<(Mutex<State>, Condvar)>,
    wake: mpsc::Sender<()>,
}

impl Feed {
    pub fn new() -> (Self, mpsc::Receiver<()>) {
        let (wake, rx) = mpsc::channel(1);
        (
            Self {
                state: Arc::default(),
                wake,
            },
            rx,
        )
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// False once the view is gone.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> bool {
        if let Some(on_output) = ON_OUTPUT.get() {
            on_output();
        }
        let installed = {
            let mut s = self.lock();
            s.q.unparsed.extend_from_slice(bytes);
            if s.installed {
                if s.idle {
                    self.state.1.notify_all();
                }
            } else {
                s.q.bytes.extend_from_slice(bytes);
            }
            s.installed
        };
        // With a parser, its thread wakes the view once it's parsed.
        installed || !matches!(self.wake.try_send(()), Err(e) if e.is_disconnected())
    }

    /// Start over from `snapshot`: what came before it is in it. The view
    /// builds its terminal from it, so output after it waits for the view
    /// to parse it and install a parser again.
    pub(crate) fn reset(&mut self, snapshot: Vec<u8>) -> bool {
        {
            let mut s = self.stop_parser();
            s.q.bytes.clear();
            s.q.unparsed.clear();
            s.q.reset = Some(snapshot);
        }
        !matches!(self.wake.try_send(()), Err(e) if e.is_disconnected())
    }

    pub(crate) fn close(&mut self) {
        self.lock().q.closed = true;
        self.state.1.notify_all();
        let _ = self.wake.try_send(());
    }

    /// What's come since the last take. `unparsed` only while there's no
    /// parser, and `closed` only once all output has been parsed, so the
    /// view sees a program's last words before it hears it ended.
    pub fn take(&self) -> Queue {
        let mut s = self.lock();
        let unparsed = if s.installed {
            Vec::new()
        } else {
            std::mem::take(&mut s.q.unparsed)
        };
        let closed = s.q.closed && s.q.unparsed.is_empty() && !s.parsing;
        Queue {
            bytes: std::mem::take(&mut s.q.bytes),
            unparsed,
            closed,
            reset: s.q.reset.take(),
        }
    }

    /// Parse output with `parse` from here on, on a thread of this feed's.
    /// What came since the view last took it is parsed here, now: it's in
    /// `bytes` already. No-op while a reset waits for the view, or while
    /// one is installed.
    pub fn install(&self, mut parse: Parser) {
        let generation = {
            let mut s = self.lock();
            if s.q.reset.is_some() || s.installed {
                return;
            }
            for slice in std::mem::take(&mut s.q.unparsed).chunks(PARSE_SLICE) {
                parse(slice);
            }
            s.installed = true;
            s.generation += 1;
            s.parser = Some(parse);
            s.generation
        };
        let (state, wake) = (self.state.clone(), self.wake.clone());
        let spawned = std::thread::Builder::new()
            .name("abromux-parse".into())
            .spawn(move || parse_loop(&state, generation, wake));
        if spawned.is_err() {
            // No thread: the view parses, as before there was one.
            self.uninstall();
        }
    }

    pub fn installed(&self) -> bool {
        self.lock().installed
    }

    /// Stop parsing output (the view is done with this feed, or is about to
    /// replace its terminal): output waits for the view again. Returns once
    /// a batch being parsed is in.
    pub fn uninstall(&self) {
        drop(self.stop_parser());
    }

    fn stop_parser(&self) -> std::sync::MutexGuard<'_, State> {
        let mut s = self.lock();
        if s.installed {
            s.installed = false;
            s.generation += 1;
            s.parser = None;
            self.state.1.notify_all();
            while s.parsing {
                s = self.state.1.wait(s).unwrap_or_else(|e| e.into_inner());
            }
            // Read but not parsed: the view's to parse, and to hear of.
            let State { q, .. } = &mut *s;
            q.bytes.extend_from_slice(&q.unparsed);
        }
        s
    }
}

/// Output parsed per hold of the view's terminal (a few ms at most).
const PARSE_SLICE: usize = 128 * 1024;

/// After a batch, how long the parser thread lets output gather before it
/// looks again. Output after a quiet spell (an echo) still wakes it at once.
const GATHER: std::time::Duration = std::time::Duration::from_millis(4);

/// A feed's parser thread: parse what's come, a batch at a time, until the
/// parser is uninstalled or the program ends.
fn parse_loop(state: &(Mutex<State>, Condvar), generation: u64, mut wake: mpsc::Sender<()>) {
    let (lock, cv) = state;
    let relock = || lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut after_batch = false;
    loop {
        let (batch, mut parse) = {
            let mut s = relock();
            loop {
                if s.generation != generation {
                    return;
                }
                if !s.q.unparsed.is_empty() {
                    break;
                }
                if s.q.closed {
                    return;
                }
                if std::mem::take(&mut after_batch) {
                    // More is likely coming: look again shortly, not idle,
                    // so the reader doesn't wake this thread for each of the
                    // pty's small reads (a syscall and a context switch each,
                    // which in a flood cost more than the parsing saved).
                    s = cv
                        .wait_timeout(s, GATHER)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                    continue;
                }
                s.idle = true;
                s = cv.wait(s).unwrap_or_else(|e| e.into_inner());
                s.idle = false;
            }
            let Some(parse) = s.parser.take() else { return };
            s.parsing = true;
            (std::mem::take(&mut s.q.unparsed), parse)
        };
        // A slice at a time: the parser holds the view's terminal while it
        // parses, and the main thread shouldn't wait long for it.
        for slice in batch.chunks(PARSE_SLICE) {
            parse(slice);
        }
        after_batch = true;
        {
            let mut s = relock();
            s.parsing = false;
            s.q.bytes.extend_from_slice(&batch);
            if s.generation == generation {
                s.parser = Some(parse);
            } else {
                // `stop_parser` bumped it and waits for this batch.
                cv.notify_all();
            }
        }
        if matches!(wake.try_send(()), Err(e) if e.is_disconnected()) {
            return;
        }
    }
}

pub enum Pty {
    Local {
        writer: Box<dyn Write + Send>,
        master: Box<dyn MasterPty + Send>,
        child: Box<dyn portable_pty::Child + Send + Sync>,
    },
    Held {
        held: crate::hold::Held,
        file: std::fs::File,
        /// Stops its reader (`freeze`).
        stop: Option<Stop>,
    },
    /// On another machine's server, streamed.
    Remote(crate::remote::Remote),
    /// Nothing runs: the program couldn't be started (`open` failed). The
    /// view keeps one so it can show why instead of a shell.
    Failed,
}

/// A program started or taken back, with what to show first when taken back
/// from the holder.
pub struct Opened {
    pub pty: Pty,
    /// It was running before (a terminal from the last session).
    pub attached: bool,
    /// The holder's terminal as abromux last saw it (`Terminal::snapshot`).
    pub snapshot: Option<Vec<u8>>,
    /// What it printed since.
    pub backlog: Vec<u8>,
}

impl Opened {
    /// What a view holds when `open` failed: no program, nothing to show
    /// but the error.
    pub fn failed() -> Self {
        Opened {
            pty: Pty::Failed,
            attached: false,
            snapshot: None,
            backlog: Vec::new(),
        }
    }
}

impl Pty {
    pub fn write(&mut self, bytes: &[u8]) {
        match self {
            Pty::Local { writer, .. } => {
                let _ = writer.write_all(bytes);
                let _ = writer.flush();
            }
            Pty::Held { file, .. } => {
                let _ = file.write_all(bytes);
            }
            Pty::Remote(r) => r.write(bytes),
            Pty::Failed => {}
        }
    }

    pub fn resize(&self, size: PtySize) {
        match self {
            Pty::Local { master, .. } => {
                let _ = master.resize(size);
            }
            Pty::Held { held, .. } => {
                let ws = libc::winsize {
                    ws_row: size.rows,
                    ws_col: size.cols,
                    ws_xpixel: size.pixel_width,
                    ws_ypixel: size.pixel_height,
                };
                // SAFETY: TIOCSWINSZ reads the winsize it's given.
                unsafe { libc::ioctl(held.fd.as_raw_fd(), libc::TIOCSWINSZ, &ws) };
            }
            Pty::Remote(r) => r.resize(abromux_core::wire::Size {
                cols: size.cols,
                rows: size.rows,
                width: size.pixel_width,
                height: size.pixel_height,
            }),
            Pty::Failed => {}
        }
    }

    /// The shell's pid, if it runs on this machine (the server's do too,
    /// a remote one's don't).
    pub fn pid(&self) -> Option<u32> {
        match self {
            Pty::Local { child, .. } => child.process_id(),
            Pty::Held { held, .. } => Some(held.pid),
            Pty::Remote(_) | Pty::Failed => None,
        }
    }

    /// How the program exited, once its output has ended: its exit status,
    /// or None if it was killed by a signal or that isn't known (a holder
    /// from an older abromux). Waits a moment for it to be reaped.
    pub fn exit_status(&mut self) -> Option<i32> {
        match self {
            Pty::Local { child, .. } => {
                for _ in 0..30 {
                    if let Ok(Some(status)) = child.try_wait() {
                        return status.signal().is_none().then(|| status.exit_code() as i32);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                None
            }
            Pty::Held { held, .. } => held.status(),
            Pty::Remote(r) => r.exit_status(),
            Pty::Failed => None,
        }
    }

    /// End the program for good. Dropping a `Pty` ends a local shell too, but
    /// only lets go of a held one.
    pub fn kill(&mut self) {
        match self {
            Pty::Local { child, .. } => {
                let _ = child.kill();
            }
            Pty::Held { held, stop, .. } => {
                stop_reader(stop);
                held.kill();
            }
            Pty::Remote(r) => r.kill(),
            Pty::Failed => {}
        }
    }

    /// The PTY's device (`/dev/ttys004`), which programs in it see as their tty.
    pub fn tty_name(&self) -> Option<std::path::PathBuf> {
        match self {
            Pty::Local { master, .. } => master.tty_name(),
            Pty::Held { held, .. } => {
                // SAFETY: ptsname returns a static buffer, copied at once.
                let name = unsafe { libc::ptsname(held.fd.as_raw_fd()) };
                (!name.is_null()).then(|| {
                    let s = unsafe { std::ffi::CStr::from_ptr(name) };
                    std::path::PathBuf::from(s.to_string_lossy().into_owned())
                })
            }
            Pty::Remote(_) | Pty::Failed => None,
        }
    }

    pub fn raw_fd(&self) -> Option<i32> {
        match self {
            Pty::Local { master, .. } => master.as_raw_fd(),
            Pty::Held { held, .. } => Some(held.fd.as_raw_fd()),
            Pty::Remote(_) | Pty::Failed => None,
        }
    }

    /// The server's id for it, to take it back next launch.
    pub fn held_id(&self) -> Option<String> {
        match self {
            Pty::Local { .. } | Pty::Failed => None,
            Pty::Held { held, .. } => Some(held.id.clone()),
            Pty::Remote(r) => r.id(),
        }
    }

    /// The server it's on, when that's another machine's.
    pub fn host(&self) -> Option<String> {
        match self {
            Pty::Remote(r) => Some(r.host().to_string()),
            _ => None,
        }
    }

    /// Quitting with a held terminal: stop reading it, so what the view has
    /// processed is all it printed until the server takes over. Returns
    /// where the caller saves the screen for next launch
    /// (`hold::snapshot_path`).
    pub fn freeze(&mut self) -> Option<String> {
        match self {
            Pty::Held { held, stop, .. } => {
                stop_reader(stop);
                Some(held.id.clone())
            }
            Pty::Remote(r) => {
                let id = r.freeze()?;
                // One of this machine's, streamed while shared: kept as a
                // held one is, for the next launch to take back by id.
                if Path::new(r.host()) == crate::hold::socket_path() {
                    return Some(id);
                }
                Some(crate::remote::snapshot_key(r.host(), &id))
            }
            _ => None,
        }
    }
}

fn stop_reader(stop: &mut Option<Stop>) {
    if let Some((stopped, reader)) = stop.take() {
        stopped.store(true, std::sync::atomic::Ordering::Release);
        interrupt(reader);
    }
}

/// Get a reader thread that has been told to stop out of its blocking read
/// (EINTR), and wait for it. Again until it's out: the signal can land just
/// before it enters read.
pub(crate) fn interrupt(reader: std::thread::JoinHandle<()>) {
    use std::os::unix::thread::JoinHandleExt;
    install_wake();
    while !reader.is_finished() {
        // SAFETY: the thread is alive (not finished) and the handler is set.
        unsafe { libc::pthread_kill(reader.as_pthread_t(), WAKE) };
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let _ = reader.join();
}

/// How `freeze` stops a held PTY's reader: a flag it checks after each read,
/// and the thread, whose blocking read `WAKE` interrupts.
type Stop = (
    Arc<std::sync::atomic::AtomicBool>,
    std::thread::JoinHandle<()>,
);

/// The signal that interrupts a held reader's read. Its handler does
/// nothing and is installed without SA_RESTART, so read returns EINTR.
const WAKE: libc::c_int = libc::SIGUSR2;

pub(crate) fn install_wake() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    extern "C" fn nothing(_: libc::c_int) {}
    ONCE.call_once(|| {
        // SAFETY: a handler that does nothing, without SA_RESTART.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = nothing as *const () as usize;
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = 0;
            libc::sigaction(WAKE, &sa, std::ptr::null_mut());
        }
    });
}

/// Start `argv` (the user's login shell) at `size`, or take back the
/// holder's terminal `attach`. `vars` is what abromux sets on top of its own
/// environment. Fails only when not even a local shell could be started.
pub fn open(
    cwd: &str,
    argv: &[String],
    vars: &[(String, String)],
    size: (u16, u16),
    attach: Option<&str>,
    persistence: Persistence,
    feed: &Feed,
) -> anyhow::Result<Opened> {
    let opened = |pty| Opened {
        pty,
        attached: false,
        snapshot: None,
        backlog: Vec::new(),
    };
    if let Some(id) = attach {
        match crate::hold::Held::attach(id) {
            Ok(mut held) => {
                let snapshot = crate::hold::take_snapshot(id);
                let backlog = std::mem::take(&mut held.backlog);
                if let Some(pty) = held_pty(held, feed) {
                    return Ok(Opened {
                        pty,
                        attached: true,
                        snapshot,
                        backlog,
                    });
                }
            }
            // Another app streams it from this machine's server (it asked
            // to share it): this one streams it too, from the same server.
            Err(e) if e.ends_with("is streamed") => {
                let snapshot = crate::hold::take_snapshot(id);
                let fresh = snapshot.is_none();
                return Ok(Opened {
                    pty: stream_local(id, size, fresh, feed),
                    attached: true,
                    snapshot,
                    backlog: Vec::new(),
                });
            }
            Err(e) => eprintln!("abromux: held terminal {id}: {e}"),
        }
    }

    if persistence == Persistence::Abromux {
        // The holder starts programs with exactly the environment it's
        // given, so it gets all of ours.
        let env: Vec<(String, String)> = std::env::vars()
            .chain(vars.iter().cloned())
            .collect::<std::collections::BTreeMap<_, _>>()
            .into_iter()
            .collect();
        match crate::hold::Held::spawn(argv, cwd, &env, size) {
            Ok(held) => {
                if let Some(pty) = held_pty(held, feed) {
                    return Ok(opened(pty));
                }
            }
            Err(e) => eprintln!("abromux: abromux hold: {e}; starting the shell here instead"),
        }
    }
    Ok(opened(local(cwd, argv, vars, size, feed)?))
}

/// A terminal on the server at `host` (another machine's): `attach`'s if
/// it's still running there, else a new one. Returns at once; connecting
/// happens on the reader thread. Fails only for a host that isn't one.
pub fn open_remote(
    host: &str,
    attach: Option<&str>,
    spawn: crate::remote::SpawnSpec,
    (cols, rows): (u16, u16),
    feed: &Feed,
) -> anyhow::Result<Opened> {
    let endpoint = crate::remote::Endpoint::parse(host).map_err(anyhow::Error::msg)?;
    // The screen this app saved when it quit; the backlog comes once
    // connected.
    let snapshot =
        attach.and_then(|id| crate::hold::take_snapshot(&crate::remote::snapshot_key(host, id)));
    let size = abromux_core::wire::Size {
        cols,
        rows,
        width: 0,
        height: 0,
    };
    // Taken back with no screen of its own: the server's, if it parsed it.
    let fresh = attach.is_some() && snapshot.is_none();
    let remote = crate::remote::Remote::start(
        host.to_string(),
        endpoint,
        attach.map(String::from),
        spawn,
        size,
        fresh,
        feed,
    );
    Ok(Opened {
        pty: Pty::Remote(remote),
        attached: attach.is_some(),
        snapshot,
        backlog: Vec::new(),
    })
}

/// Take terminal `id` of this machine's server back as held (its PTY here),
/// with the screen the server left and what came after. None if it can't
/// be (it ended, or it's still shared).
pub fn reattach(id: &str, feed: &Feed) -> Option<Opened> {
    let mut held = crate::hold::Held::attach(id).ok()?;
    let snapshot = crate::hold::take_snapshot(id);
    let backlog = std::mem::take(&mut held.backlog);
    Some(Opened {
        pty: held_pty(held, feed)?,
        attached: true,
        snapshot,
        backlog,
    })
}

/// Terminal `id` of this machine's server, streamed rather than held: while
/// another app shares it (docs/server-plan.md, phase 4). The server reads
/// the PTY for both.
pub fn stream_local(id: &str, (cols, rows): (u16, u16), fresh: bool, feed: &Feed) -> Pty {
    let path = crate::hold::socket_path();
    let size = abromux_core::wire::Size {
        cols,
        rows,
        width: 0,
        height: 0,
    };
    let spec = crate::remote::SpawnSpec {
        command: None,
        cwd: String::new(),
        env: vec![],
    };
    Pty::Remote(crate::remote::Remote::start(
        path.to_string_lossy().into_owned(),
        crate::remote::Endpoint::Unix(path),
        Some(id.to_string()),
        spec,
        size,
        fresh,
        feed,
    ))
}

fn local(
    cwd: &str,
    argv: &[String],
    vars: &[(String, String)],
    (cols, rows): (u16, u16),
    feed: &Feed,
) -> anyhow::Result<Pty> {
    use anyhow::Context as _;
    let pty = native_pty_system()
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .context("couldn't open a pty")?;
    // Before the shell starts, so failing here leaves nothing running.
    let mut reader = pty
        .master
        .try_clone_reader()
        .context("couldn't read the pty")?;
    let writer = pty.master.take_writer().context("couldn't write the pty")?;
    let mut cmd = CommandBuilder::new(&argv[0]);
    cmd.args(&argv[1..]);
    for (k, v) in vars {
        cmd.env(k, v);
    }
    cmd.cwd(cwd);
    let child = pty
        .slave
        .spawn_command(cmd)
        .with_context(|| format!("couldn't start {} in {cwd}", argv[0]))?;
    drop(pty.slave);

    let mut feed = feed.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 64 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if !feed.push(&buf[..n]) {
                        return;
                    }
                }
            }
        }
        feed.close();
    });
    Ok(Pty::Local {
        writer,
        master: pty.master,
        child,
    })
}

/// A held PTY, read on a thread that `freeze` can stop between reads.
///
/// It reads exactly as a local PTY's reader does, one blocking read per
/// chunk: macOS PTYs give small chunks, so anything more per chunk (a poll
/// first, or a non-blocking read that comes back empty) costs throughput.
/// `freeze` interrupts the read with a signal instead.
fn held_pty(held: crate::hold::Held, feed: &Feed) -> Option<Pty> {
    install_wake();
    let read_fd = held.fd.try_clone().ok()?;
    // SAFETY: fcntl on a descriptor we own: blocking, whatever an earlier
    // owner left it as.
    unsafe {
        let flags = libc::fcntl(read_fd.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(
            read_fd.as_raw_fd(),
            libc::F_SETFL,
            flags & !libc::O_NONBLOCK,
        );
    }
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = stopped.clone();
    let mut feed = feed.clone();
    let reader = std::thread::spawn(move || {
        use std::sync::atomic::Ordering;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            // SAFETY: reads into `buf`, valid for its length.
            let n = unsafe { libc::read(read_fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n > 0 && !feed.push(&buf[..n as usize]) {
                return;
            }
            if stop_flag.load(Ordering::Acquire) {
                return; // frozen: the holder takes over, no exit
            }
            if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            if n <= 0 {
                break; // the program ended (EIO)
            }
        }
        feed.close();
    });
    Some(Pty::Held {
        file: std::fs::File::from(held.fd.try_clone().ok()?),
        stop: Some((stopped, reader)),
        held,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shell_that_isnt_there_is_an_error_not_a_panic() {
        let (feed, _wake) = Feed::new();
        let argv = ["/nonexistent/abromux-test-sh".to_string()];
        let opened = open(
            "/",
            &argv,
            &[],
            (80, 24),
            None,
            Persistence::CmuxLike,
            &feed,
        );
        let e = opened.err().expect("no shell that isn't there");
        assert!(format!("{e:#}").contains("abromux-test-sh"), "{e:#}");
    }
}

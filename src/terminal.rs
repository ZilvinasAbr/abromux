//! A terminal pane: a PTY running the user's shell, parsed by libghostty-vt,
//! drawn cell-by-cell with gpui.

use crate::pty::{Feed, Opened, Pty};
use crate::{
    actions::{Find, FindNext, FindPrevious, Reload, UseSelectionForFind},
    agent::{self, Agent, Kind},
    config::{Config, CursorStyle as ConfigCursor},
    find_bar::{FindBar, Step},
    ghostty::{
        self, CursorStyle as Caret, Frame, ImageLayer, ImagePixels, MouseAction, MouseGeometry,
        Rgb, ffi,
    },
    link,
    osc99::{self, Found},
    program_resume::{self, Restart},
    program_status,
    settings::{Persistence, Settings},
    sprite,
    theme::*,
};
use futures::{StreamExt, channel::mpsc};
use gpui::{prelude::*, *};
use gpui_component::input::{self, InputEvent, InputState};
use portable_pty::PtySize;
use std::any::Any;
use std::collections::HashMap;

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

/// Fonts for characters the terminal's face lacks, before macOS's own: the
/// Ghostty config's further `font-family` lines, then the Nerd Fonts
/// installed. Ghostty has Nerd Font symbols built in, so programs that draw
/// icons with them (Neovim's file trees and status lines, eza, starship)
/// expect them; macOS has no font with those private-use characters.
fn font_fallbacks(config: &crate::config::Config, cx: &App) -> FontFallbacks {
    static NERD: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let nerd = NERD.get_or_init(|| nerd_fonts(cx.text_system().all_font_names()));
    let mut list = config.font_fallbacks.clone();
    list.extend(
        nerd.iter()
            .filter(|f| !list.contains(f))
            .cloned()
            .collect::<Vec<_>>(),
    );
    FontFallbacks::from_fonts(list)
}

/// The Nerd Font families among `names`: the symbols-only ones first, and
/// the single-width ("Mono") version of each before its wider one, so an
/// icon keeps to its cell as in Ghostty.
fn nerd_fonts(names: Vec<String>) -> Vec<String> {
    let mut nerd: Vec<String> = names
        .into_iter()
        .filter(|n| n.contains("Nerd Font") && !n.starts_with('.'))
        .collect();
    nerd.sort_by_key(|n| (!n.starts_with("Symbols"), !n.ends_with("Mono"), n.clone()));
    nerd.dedup();
    nerd
}
const LINE_HEIGHT: f32 = 1.25;
const PADDING: f32 = 6.;
/// The scrollbar's strip at the right edge, which takes its clicks.
const SCROLLBAR_WIDTH: f32 = 12.;
/// The kitty keyboard protocol's "report event types" flag: the program
/// wants repeats and releases.
const KITTY_REPORT_EVENTS: u8 = 2;

actions!(
    terminal,
    [
        Copy,
        Paste,
        IncreaseFontSize,
        DecreaseFontSize,
        ResetFontSize,
        ClearScrollback,
        RestartShell
    ]
);

// Ghostty's default search colours.
const MATCH_BG: Rgb = Rgb(0xff, 0xe0, 0x82);
const MATCH_SELECTED_BG: Rgb = Rgb(0xf2, 0xa5, 0x7e);
const MATCH_FG: Rgb = Rgb(0, 0, 0);

/// An app a terminal tab was opened to run, full-screen, that presents the
/// tab as something other than a shell (terminal-browser shows a web page).
/// The tab bar, the keymap and the session ask it instead of reading the
/// terminal; the app's module keeps its own state behind it. Each method is
/// a cheap read: they run as the tab draws.
pub trait TerminalApp: Any {
    /// The tab's icon (an `icons/` name).
    fn icon(&self) -> &'static str;
    /// The tab's title, unless the user named the tab.
    fn title(&self) -> String;
    /// The terminal's key context, to bind keys for this app only.
    fn key_context(&self) -> &'static str {
        "Terminal"
    }
    /// ⌘-keys left unbound in that context go to the program, not the app.
    fn takes_cmd_keys(&self) -> bool {
        false
    }
    /// A web page the tab shows: ⌘-clicked links open beside it as they do
    /// beside a browser, and the session saves it as a browser tab there.
    fn page_url(&self) -> Option<&str> {
        None
    }
    /// The key to send the program in place of `ks`, if the app knows it by
    /// another (terminal-browser's find is ⇧⌘F where abromux has ⌘F).
    fn translate_key(&self, _ks: &Keystroke) -> Option<Keystroke> {
        None
    }
    /// A ⌘-key that's the program's even when it can't be sent: it stops
    /// here rather than going on to the app's menu.
    fn keeps_key(&self, _ks: &Keystroke) -> bool {
        false
    }
    /// Reload the page another way than its key; false if it can't.
    fn reload(&self) -> bool {
        false
    }
    /// Whether the session saves the tab as a browser tab on `page_url`
    /// rather than as the terminal it is.
    fn saves_as_page(&self) -> bool {
        self.page_url().is_some()
    }
    /// The file the tab's editor has open (`crate::editor`): the session
    /// saves the tab as a terminal that opens it again.
    fn edits(&self) -> Option<&std::path::Path> {
        None
    }
}

pub enum TerminalEvent {
    TitleChanged,
    Bell,
    /// OSC 9 / 99 / 777 from the program.
    Notification {
        title: String,
        body: String,
    },
    /// The program's status records changed (OSC 7501, OSC 9;4): what it
    /// was before, as shown.
    ProgramStatus(Option<program_status::Shown>),
    /// A command the shell ran finished (OSC 133 D), with its exit status.
    CommandFinished(Option<i32>),
    /// ⌘-click on a link.
    OpenLink(link::Target),
    Exited,
    Focused,
    /// The shell was restarted in place (`respawn-pane`).
    Respawned,
}

/// The commands the shell runs, from its OSC 133 marks (abromux's shell
/// integration, or the shell's own).
#[derive(Default, Clone, Copy)]
pub struct Commands {
    /// The shell marks its commands: without that, nothing below is known.
    pub marked: bool,
    /// A command is running (between its C and D marks).
    pub running: bool,
    /// How many have finished.
    pub finished: u64,
    /// The last one's exit status.
    pub last_exit: Option<i32>,
}

/// The link under the pointer while ⌘ is held: its viewport row, columns
/// and target.
#[derive(Clone)]
struct HoverLink {
    y: u16,
    x: Range<u16>,
    target: link::Target,
}

pub struct TerminalView {
    /// Parsed on the reader's thread once the feed has a parser
    /// (`Feed::install`, done by `drain`); everything else here locks it.
    term: SharedTerm,
    /// Its entity id, which phones watching it know it by (stream.rs).
    stream_id: u64,
    pty: Pty,
    /// Where the program's output waits for the main thread.
    feed: Feed,
    /// It reattached to a shell that ran on in the holder
    /// while abromux was away, so there's nothing to replay or resume.
    pub attached: bool,
    /// Closed or left for the next launch: its reader's end isn't an exit.
    frozen: bool,
    /// Leaving out the program's images while its tab can't be seen
    /// (`skip_frames`).
    frame_skip: Option<crate::frame_skip::FrameSkip>,
    /// Its tab is drawn ([`set_on_screen`](Self::set_on_screen)). Output to
    /// one that isn't marks it dirty without asking for a frame.
    on_screen: bool,
    focus: FocusHandle,
    /// Shared with the paint that draws it, so a paint doesn't copy it.
    frame: Rc<Frame>,
    dirty: bool,
    /// The size the PTY has: the owner's (size_owner.rs).
    grid: (u16, u16),
    /// The size the pane has room for, the Mac's claim.
    layout_grid: (u16, u16),
    /// Who sets the size: the Mac pane, or a phone showing it.
    sizing: crate::size_owner::Sizing,
    cell: Size<Pixels>,
    /// The cell size the program is told, in device pixels, so images it
    /// sends are sharp on Retina screens.
    cell_px: (u32, u32),
    scale: f32,
    /// Device pixels per point to tell the program, instead of the window's
    /// scale factor, for one that can't follow a change of it (see
    /// `terminal_browser::SCALE`).
    pub pixel_scale: Option<f32>,
    /// Textures of the Kitty images on screen, by (generation, source rect).
    images: HashMap<(u64, [u32; 4]), Arc<RenderImage>>,
    /// Textures no longer on screen, freed at the next paint.
    stale_images: Vec<Arc<RenderImage>>,
    /// The window whose atlas holds the textures, to free them on close.
    window: Option<AnyWindowHandle>,
    /// A task will repaint when an animated image's next frame is due.
    animation_timer: bool,
    /// The last copy, for the shine across the selection (`motion`).
    shine: Option<(std::time::Instant, crate::motion::Motion)>,
    bounds: Bounds<Pixels>,
    pub title: String,
    pub cwd: String,
    selecting: Option<(u16, u16)>,
    config: Config,
    font_size: f32,
    /// ⌘K: the shell's redraw after ^L lands in scrollback, so wipe it again.
    clear_pending: bool,
    /// IME composition in progress (shown at the cursor, not yet sent).
    marked: Option<String>,
    /// Where the cursor cell is on screen, for placing the IME candidate window.
    ime_cursor: Bounds<Pixels>,
    /// Bitmask of mouse buttons held while reporting to the program.
    mouse_buttons: u8,
    /// ⌘ is down as far as the program knows: we sent it a press (only
    /// programs that asked the kitty keyboard protocol for lone modifiers
    /// get one) and owe it a release.
    cmd_down: bool,
    /// Keys sent to the program as presses that it will want a release
    /// for (kitty keyboard protocol with event types), by gpui key name.
    pressed: Vec<String>,
    /// The focus the program was last told of (mode 1004).
    focus_reported: bool,
    /// The focus in/out listeners are registered (on the first render,
    /// which has the window).
    focus_hooked: bool,
    /// Sub-column horizontal wheel/trackpad deltas carried between events.
    scroll_accum_x: f32,
    /// Sub-line wheel/trackpad deltas carried between events.
    scroll_accum: f32,
    /// Whether the shell reports its cwd itself (OSC 7); if not, it's polled.
    osc7: bool,
    cwd_checked: std::time::Instant,
    /// The ⌘F bar; its count's index is from the newest match.
    find: FindBar,
    /// A task is stepping the search through scrollback.
    searching: bool,
    /// The coding agent running here, as its hooks last reported it.
    pub agent: Option<Agent>,
    osc99: osc99::Scanner,
    /// What programs here report about themselves (OSC 7501, OSC 9;4).
    pub program: program_status::Records,
    /// The token its shell has in `OSC7577_TOKEN` (empty for a remote one,
    /// which has none), and the resume commands programs reported with it.
    pub resume_token: String,
    pub resume: program_resume::Records,
    /// A task checks that the records' owners still run.
    owner_watch: bool,
    /// The restore command went to the shell's integration, which runs it.
    resume_handed: bool,
    pub commands: Commands,
    /// The program's exit status, once it has exited (None if unknown).
    pub exit_code: Option<i32>,
    /// Last pointer position over the terminal, for ⌘ pressed without moving.
    pointer: Option<Point<Pixels>>,
    link: Option<HoverLink>,
    /// Set by `rename-tab`; shown instead of the program's title.
    pub custom_title: Option<String>,
    /// Text held back by paste protection until the user confirms it.
    pending_paste: Option<String>,
    /// What the shell runs instead of an interactive session (`$SHELL -l -c`).
    command: Option<String>,
    /// Keep `command` running in abromux's server too, as a shell is
    /// (a terminal-browser tab, taken back next launch).
    hold_command: bool,
    /// An app this terminal was opened to run, which presents the tab
    /// (`terminal_browser::Tab`); None for a shell.
    pub app: Option<Box<dyn TerminalApp>>,
    /// Kept to start the shell again the same way (`respawn-pane`).
    env: Vec<(String, String)>,
    /// The server on another machine its program runs on
    /// (`ssh://host`), None for this machine's.
    pub host: Option<String>,
    /// Bumped on respawn so the old shell's output and exit are ignored.
    generation: usize,
    /// A task will repaint once the program's hold on the screen times out.
    hold_timer: bool,
    /// When the viewport last scrolled; the scrollbar shows for a moment after.
    scrolled_at: Option<std::time::Instant>,
    /// Dragging the scrollbar thumb: where in it (0–1 of the track) it was grabbed.
    scrollbar_grab: Option<f32>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalView {
    /// A login shell in `cwd`; with a `command`, the shell runs it and the
    /// terminal closes when it ends. With `attach`, the server's terminal
    /// from the last session, if it's still running (a new shell if not).
    /// With `host`, on that machine's server instead of this one's. With
    /// `hold_command`, the server keeps `command` running across a quit.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cwd: Option<String>,
        env: Vec<(String, String)>,
        command: Option<String>,
        hold_command: bool,
        attach: Option<&str>,
        host: Option<String>,
        resume: Option<&Restart>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (cols, rows) = (80, 24);
        let cwd = cwd.unwrap_or_else(|| crate::paths::home().to_string_lossy().into_owned());
        let resume_token = resume_token(host.as_deref());
        let (opened, feed, resume_handed) = spawn_shell(
            &cwd,
            &env,
            command.as_deref(),
            hold_command,
            (cols, rows),
            0,
            attach,
            host.as_deref(),
            &resume_token,
            resume,
            cx,
        );
        let (opened, failed) = match opened {
            Ok(o) => (o, None),
            Err(e) => (Opened::failed(), Some(e)),
        };
        let focus = cx.focus_handle();
        let config = cx.try_global::<Config>().cloned().unwrap_or_default();
        cx.on_release(Self::free_images).detach();
        // Its parser thread ends with it.
        cx.on_release(|this: &mut Self, _| this.feed.uninstall())
            .detach();
        // A phone watching it (stream.rs) hears it's gone.
        let id = cx.entity_id().as_u64();
        cx.on_release(move |_, _| crate::stream::closed(id))
            .detach();
        // The config changes with the app's appearance (`main::sync_appearance`).
        cx.observe_global::<Config>(|this, cx| {
            if let Some(c) = cx.try_global::<Config>().cloned() {
                this.recolor(c, cx);
            }
        })
        .detach();
        // A held terminal comes back as it was left, plus what it printed since.
        let mut term = opened
            .snapshot
            .and_then(|s| ghostty::Terminal::from_snapshot(&s, crate::theme::is_dark()).ok())
            .map(|t| configure(t, &config))
            .unwrap_or_else(|| new_term(cols, rows, &config));
        term.write(&opened.backlog);
        if let Some(e) = failed {
            term.write(&open_failed_text(&e));
        }
        let _ = term.take_effects();
        Self {
            term: Arc::new(std::sync::Mutex::new(term)),
            stream_id: id,
            pty: opened.pty,
            attached: opened.attached,
            feed,
            frozen: false,
            frame_skip: None,
            on_screen: true,
            focus,
            frame: Rc::default(),
            dirty: true,
            grid: (cols, rows),
            layout_grid: (cols, rows),
            sizing: Default::default(),
            cell: size(px(8.), px(16.)),
            cell_px: (0, 0),
            scale: 1.,
            pixel_scale: None,
            images: HashMap::new(),
            stale_images: Vec::new(),
            window: None,
            animation_timer: false,
            shine: None,
            bounds: Bounds::default(),
            title: String::new(),
            cwd,
            selecting: None,
            font_size: config.font_size,
            config,
            clear_pending: false,
            marked: None,
            ime_cursor: Bounds::default(),
            mouse_buttons: 0,
            cmd_down: false,
            pressed: Vec::new(),
            focus_reported: false,
            focus_hooked: false,
            scroll_accum_x: 0.,
            scroll_accum: 0.,
            osc7: false,
            cwd_checked: std::time::Instant::now(),
            find: FindBar::default(),
            searching: false,
            agent: None,
            osc99: Default::default(),
            program: Default::default(),
            resume_token,
            resume: Default::default(),
            owner_watch: false,
            resume_handed,
            commands: Commands::default(),
            exit_code: None,
            pointer: None,
            link: None,
            custom_title: None,
            pending_paste: None,
            command,
            hold_command,
            app: None,
            env,
            host,
            generation: 0,
            hold_timer: false,
            scrolled_at: None,
            scrollbar_grab: None,
        }
    }

    /// Free the closed terminal's image textures from its window's atlas
    /// (after this update, while the window isn't borrowed).
    /// Take `config`'s colors (the appearance changed): the theme's
    /// defaults, then the user's, and repaint.
    fn recolor(&mut self, config: Config, cx: &mut Context<Self>) {
        set_colors(&lock(&self.term), &config);
        self.config.foreground = config.foreground;
        self.config.background = config.background;
        self.config.cursor_color = config.cursor_color;
        self.config.cursor_text = config.cursor_text;
        self.config.selection_background = config.selection_background;
        self.config.selection_foreground = config.selection_foreground;
        self.config.palette = config.palette;
        self.dirty = true;
        cx.notify();
    }

    fn free_images(&mut self, cx: &mut App) {
        let textures: Vec<_> = self
            .images
            .drain()
            .map(|(_, t)| t)
            .chain(self.stale_images.drain(..))
            .collect();
        if let Some(w) = self.window
            && !textures.is_empty()
        {
            cx.defer(move |cx| {
                let _ = w.update(cx, |_, window, _| {
                    for t in textures {
                        let _ = window.drop_image(t);
                    }
                });
            });
        }
    }

    /// The PTY's device (`/dev/ttys004`), which programs in it see as their tty.
    pub fn tty_name(&self) -> Option<std::path::PathBuf> {
        self.pty.tty_name()
    }

    /// The tab's app as its concrete type, for the module that owns it.
    pub fn app_mut<A: TerminalApp>(&mut self) -> Option<&mut A> {
        let app: &mut dyn Any = self.app.as_deref_mut()?;
        app.downcast_mut()
    }

    /// Whether its tab is drawn: the app says so on every render. While it
    /// isn't, output doesn't notify. The window reads every terminal while
    /// it renders (titles, agents), so each notify would redraw all of it:
    /// a busy agent in another workspace would keep the window drawing every
    /// frame, and the main thread from the browser panes' pages. What the
    /// sidebar shows comes with events (`TitleChanged`, `ProgramStatus`).
    pub fn set_on_screen(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.on_screen != on {
            self.on_screen = on;
            if on {
                cx.notify();
            }
        }
    }

    pub fn on_screen(&self) -> bool {
        self.on_screen
    }

    /// The tab's app as its concrete type, to read.
    pub fn app_ref<A: TerminalApp>(&self) -> Option<&A> {
        let app: &dyn Any = self.app.as_deref()?;
        app.downcast_ref()
    }

    /// Whether the program's images are being left out ([`skip_frames`](Self::skip_frames)).
    pub fn skips_frames(&self) -> bool {
        self.frame_skip.is_some()
    }

    /// Leave out the program's Kitty images while `skip` (its tab isn't
    /// drawn), so taking them in doesn't hold up the app; see
    /// `crate::frame_skip`. Once they're let in again, a program that sent
    /// some meanwhile is asked for its screen again: the terminal is a row
    /// shorter for a moment, which terminal-browser redraws the page for.
    pub fn skip_frames(&mut self, skip: bool, cx: &mut Context<Self>) {
        if skip == self.frame_skip.is_some() {
            return;
        }
        if skip {
            self.frame_skip = Some(Default::default());
            return;
        }
        let Some(f) = self.frame_skip.take() else {
            return;
        };
        let dropped = f.dropped;
        let held = f.finish();
        if !held.is_empty() {
            self.process(&held, cx);
        }
        let (cols, rows) = self.grid;
        if dropped == 0 || rows < 2 {
            return;
        }
        self.pty.resize(self.pty_size(cols, rows - 1));
        cx.spawn(async move |this, cx| {
            Timer::after(std::time::Duration::from_millis(150)).await;
            let _ = this.update(cx, |t, _| {
                let (cols, rows) = t.grid;
                t.pty.resize(t.pty_size(cols, rows));
            });
        })
        .detach();
    }

    /// The PTY size for a grid of `cols` × `rows` cells, in pixels too.
    fn pty_size(&self, cols: u16, rows: u16) -> PtySize {
        let (cw, ch) = self.cell_px;
        PtySize {
            rows,
            cols,
            pixel_width: cols * cw as u16,
            pixel_height: rows * ch as u16,
        }
    }

    /// The app changed how the tab should look.
    pub fn app_changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(TerminalEvent::TitleChanged);
        cx.notify();
    }

    /// Kill the shell (and whatever it runs) and start a fresh one in its
    /// cwd, on a clean screen, like `tmux respawn-pane -k`.
    pub fn respawn(&mut self, cx: &mut Context<Self>) {
        let cwd = self.live_cwd();
        self.pty.kill();
        // The old shell's last words mustn't land in the new terminal.
        self.feed.uninstall();
        self.generation += 1;
        self.resume_token = resume_token(self.host.as_deref());
        self.resume = Default::default();
        let (opened, feed, _) = spawn_shell(
            &cwd,
            &self.env,
            self.command.as_deref(),
            self.hold_command,
            self.grid,
            self.generation,
            None,
            self.host.as_deref(),
            &self.resume_token,
            None,
            cx,
        );
        let (opened, failed) = match opened {
            Ok(o) => (o, None),
            Err(e) => (Opened::failed(), Some(e)),
        };
        (self.pty, self.feed) = (opened.pty, feed);
        self.attached = false;
        *lock(&self.term) = new_term(self.grid.0, self.grid.1, &self.config);
        if let Some(e) = failed {
            lock(&self.term).write(&open_failed_text(&e));
            let _ = lock(&self.term).take_effects();
        }
        // Size the new PTY and terminal to the pane, cell pixels included.
        let (cols, rows) = std::mem::take(&mut self.grid);
        self.resize(cols, rows);
        self.cwd = cwd;
        self.osc7 = false;
        self.title.clear();
        self.agent = None;
        self.clear_pending = false;
        self.marked = None;
        self.mouse_buttons = 0;
        self.cmd_down = false;
        self.pressed.clear();
        self.focus_reported = false;
        self.selecting = None;
        self.link = None;
        self.pending_paste = None;
        self.find.open = false;
        self.find.count = (0, None);
        // What the old program left half-sent isn't the new one's.
        if self.frame_skip.is_some() {
            self.frame_skip = Some(Default::default());
        }
        self.osc99 = Default::default();
        self.commands = Commands::default();
        let was = self.program.shown();
        self.program.reset();
        if was.is_some() {
            cx.emit(TerminalEvent::ProgramStatus(was));
        }
        self.dirty = true;
        cx.emit(TerminalEvent::Respawned);
        cx.emit(TerminalEvent::TitleChanged);
        cx.notify();
    }

    fn process(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        let kept;
        let bytes = match &mut self.frame_skip {
            Some(f) => {
                kept = f.filter(bytes);
                &kept[..]
            }
            None => bytes,
        };
        let mut kitty = vec![];
        let was = self.program.shown();
        let mut status_changed = false;
        for found in self.osc99.feed(bytes) {
            match found {
                Found::Notification(title, body) => kitty.push((title, body)),
                Found::Status(program_status::Report::Query) => {
                    self.pty.write(program_status::DETECT_REPLY)
                }
                Found::Status(report) => status_changed |= self.program.apply(report),
                Found::Progress(record) => status_changed |= self.program.conemu(record),
                Found::Prompt => {
                    self.commands.marked = true;
                    status_changed |= self.program.prompt();
                }
                Found::CommandStart => {
                    self.commands.marked = true;
                    self.commands.running = true;
                }
                Found::Resume(body) => self.resume_report(&body, cx),
                Found::CommandDone(code) => {
                    // The command resumed at the first prompt ended
                    // without reporting itself (the integration marks it).
                    self.resume.restored_ended();
                    let c = &mut self.commands;
                    // A D with no C before it (the first prompt, a ⌃C at
                    // the prompt) ran nothing.
                    if std::mem::take(&mut c.running) {
                        c.finished += 1;
                        c.last_exit = code;
                        cx.emit(TerminalEvent::CommandFinished(code));
                    }
                    c.marked = true;
                }
            }
        }
        // Parsed already, on the reader's thread (`drain`).
        crate::stream::output(self.stream_id, bytes);
        if std::mem::take(&mut self.clear_pending) {
            lock(&self.term).write(b"\x1b[3J");
        }
        let fx = lock(&self.term).take_effects();
        if !fx.pty_response.is_empty() {
            self.pty.write(&fx.pty_response);
        }
        if fx.title_changed {
            self.title = lock(&self.term).title();
            cx.emit(TerminalEvent::TitleChanged);
        }
        if fx.pwd_changed {
            let pwd = lock(&self.term).pwd();
            if !pwd.is_empty() {
                self.osc7 = true;
                self.cwd = pwd;
                cx.emit(TerminalEvent::TitleChanged);
            }
        } else if !self.osc7 && self.cwd_checked.elapsed() > std::time::Duration::from_millis(500) {
            // Shells without OSC 7 integration (stock zsh/bash): ask macOS
            // where the shell is, at most twice a second while it's printing.
            self.cwd_checked = std::time::Instant::now();
            if let Some(cwd) = self.pty.pid().and_then(abromux_platform::process::cwd)
                && cwd != self.cwd
            {
                self.cwd = cwd;
                cx.emit(TerminalEvent::TitleChanged);
            }
        }
        if fx.bell {
            cx.emit(TerminalEvent::Bell);
        }
        for (title, body) in fx.notifications.into_iter().chain(kitty) {
            cx.emit(TerminalEvent::Notification { title, body });
        }
        if let Some(text) = fx.clipboard {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if status_changed {
            cx.emit(TerminalEvent::ProgramStatus(was));
        }
        self.run_search(cx);
        self.watch_hold(cx);
        self.dirty = true;
        if self.link.is_some() {
            // Output may have moved the text under the pointer.
            self.link = None;
            self.update_link(true);
        }
        if self.on_screen {
            cx.notify();
        }
    }

    /// `surface.stream`'s start (stream.rs): the viewport as VT text that
    /// paints it on a blank terminal of the same size, with its size and
    /// default colors. Taken on the main thread, as output is processed, so
    /// a tap opened in the same turn misses nothing between the two.
    pub fn stream_start(&mut self) -> serde_json::Value {
        let (alt, mouse, cursor) = {
            let term = lock(&self.term);
            (term.alt_screen(), term.mouse_tracking(), term.cursor_at())
        };
        let frame = self.frame().clone();
        let (cols, rows) = self.grid;
        serde_json::json!({
            "cols": cols,
            "rows": rows,
            // On the alternate screen the normal one isn't in `vt`: the
            // client starts over when the program leaves it.
            "alt": alt,
            "mouse": mouse,
            "vt": crate::stream::frame_vt(&frame, alt, cursor),
            "fg": crate::stream::hex(frame.foreground),
            "bg": crate::stream::hex(frame.background),
            "cursor": frame.cursor_color.map(crate::stream::hex),
            "title": self.shown_title(),
            "owner": self.sizing.owner(),
        })
    }

    pub fn stream_id(&self) -> u64 {
        self.stream_id
    }

    /// The client that owns the size; None while the Mac's pane does.
    pub fn size_owner(&self) -> Option<&str> {
        self.sizing.owner()
    }

    /// `client` opened a stream of this terminal (`surface.stream`).
    pub fn watch_size(&mut self, client: &str) {
        self.sizing.watch(client);
    }

    /// One of `client`'s streams ended; with its last it gives up the size.
    pub fn unwatch_size(&mut self, client: &str, cx: &mut Context<Self>) {
        if self.sizing.unwatch(client) {
            self.apply_owner(cx);
        }
    }

    /// `client` asks for `cols`×`rows` (`surface.own`): with `take` it
    /// owns the size now, else it keeps its place with the new size.
    pub fn claim_size(
        &mut self,
        client: &str,
        (cols, rows): (u16, u16),
        take: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), crate::size_owner::NotOpen> {
        if self.sizing.claim(client, (cols, rows), take)? {
            self.apply_owner(cx);
        }
        Ok(())
    }

    /// `client` typed here: the size is its again, if it asked for one.
    pub fn retake_size(&mut self, client: &str, cx: &mut Context<Self>) {
        if self.sizing.retake(client) {
            self.apply_owner(cx);
        }
    }

    /// Someone typed in the Mac's pane: it sizes the terminal again.
    fn take_size_local(&mut self, cx: &mut Context<Self>) {
        if self.sizing.take_local() {
            self.apply_owner(cx);
        }
    }

    /// Size the PTY for the owner now, not at the next paint: the tab may
    /// be hidden on the Mac, which doesn't paint it.
    fn apply_owner(&mut self, cx: &mut Context<Self>) {
        let (cols, rows) = self.sizing.size().unwrap_or(self.layout_grid);
        self.resize(cols, rows);
        crate::stream::owner(self.stream_id, self.sizing.owner());
        cx.notify();
    }

    /// The program's title for tabs and the sidebar: Claude Code's without
    /// its state glyph, which the tab shows with Claude's logo instead.
    pub fn shown_title(&self) -> &str {
        match &self.agent {
            Some(a) if a.kind == Kind::Claude.as_str() => agent::strip_status_glyph(&self.title),
            _ => &self.title,
        }
    }

    /// The shell's pid, while it runs.
    pub fn shell_pid(&self) -> Option<u32> {
        self.pty.pid()
    }

    /// A Claude Code session is open here, working or not.
    pub fn has_claude(&self) -> bool {
        self.agent
            .as_ref()
            .is_some_and(|a| a.kind == Kind::Claude.as_str() && a.alive())
    }

    /// Claude Code is working here: its title starts with a spinner glyph
    /// rather than the idle `✳`.
    pub fn claude_running(&self) -> bool {
        self.agent.as_ref().is_some_and(|a| {
            a.kind == Kind::Claude.as_str()
                && a.alive()
                && self.title != agent::strip_status_glyph(&self.title)
                && !self.title.starts_with('✳')
        })
    }

    pub fn send(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.pty.write(bytes);
        }
    }

    /// Give the program `text` to send, as if pasted and then Return was
    /// pressed. With bracketed paste on (agents' input boxes ask for it)
    /// the Return is outside the paste, so it sends; the paste skips the
    /// paste protection prompt, as abromux is the one typing. Returns false
    /// when the program has no bracketed paste: then it can't tell a
    /// Return right after the text from one in it, and the caller sends
    /// the Return itself a moment later.
    pub fn submit(&mut self, text: &str) -> bool {
        if !lock(&self.term).bracketed_paste() {
            self.send(text.as_bytes());
            return false;
        }
        let mut bytes = lock(&self.term).encode_paste(text);
        bytes.push(b'\r');
        self.send(&bytes);
        true
    }

    /// Closing its tab: end the shell, which a held one wouldn't on its own
    /// (dropping the view only lets go, as quitting does).
    pub fn close(&mut self) {
        self.frozen = true;
        self.pty.kill();
    }

    /// Make the program draw its screen again by changing its size for a
    /// moment: for one taken back from the server whose screen the snapshot
    /// can't give back whole (terminal-browser's page, an image), at a size
    /// it already had, so the resize at layout told it nothing.
    pub fn nudge_size(&mut self, cx: &mut Context<Self>) {
        let (cols, rows) = self.grid;
        if rows < 2 {
            return;
        }
        let (cw, ch) = (self.cell_px.0 as u16, self.cell_px.1 as u16);
        let size = move |rows: u16| PtySize {
            rows,
            cols,
            pixel_width: cols * cw,
            pixel_height: rows * ch,
        };
        self.pty.resize(size(rows - 1));
        cx.spawn(async move |this, cx| {
            Timer::after(std::time::Duration::from_millis(150)).await;
            let _ = this.update(cx, |t, _| {
                // A layout since then sized it already.
                if t.grid == (cols, rows) {
                    t.pty.resize(size(rows));
                }
            });
        })
        .detach();
    }

    /// The server's id for this terminal, to take it back next launch.
    pub fn held_id(&self) -> Option<String> {
        self.pty.held_id()
    }

    /// Start over from a whole screen (libghostty-vt's snapshot): the
    /// server's, for a terminal this view had no screen of.
    fn load_snapshot(&mut self, snap: &[u8], cx: &mut Context<Self>) {
        let Ok(t) = ghostty::Terminal::from_snapshot(snap, crate::theme::is_dark()) else {
            return;
        };
        let (cols, rows) = self.grid;
        *lock(&self.term) = configure(t, &self.config);
        lock(&self.term).resize(cols, rows, self.cell_px.0, self.cell_px.1);
        self.dirty = true;
        cx.notify();
    }

    /// Another app wants this terminal too (its server asked,
    /// crate::control_link): let go of the PTY, leaving the screen for the
    /// server, and stream it from the server from here on, which reads it
    /// for both. Only a terminal this view holds.
    pub fn restream(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.pty, Pty::Held { .. }) {
            return;
        }
        let Some(id) = self.pty.held_id() else {
            return;
        };
        self.freeze();
        self.frozen = false;
        self.generation += 1;
        let (feed, wake) = Feed::new();
        self.pty = crate::pty::stream_local(&id, self.grid, false, &feed);
        self.feed = feed.clone();
        drain(feed, wake, self.generation, cx);
        self.pty.resize(PtySize {
            rows: self.grid.1,
            cols: self.grid.0,
            pixel_width: 0,
            pixel_height: 0,
        });
        cx.notify();
    }

    /// Nobody else streams this terminal now (its server says): hold its PTY
    /// again, so the server is out of the way as before. Only one streamed
    /// from this machine's server.
    pub fn reclaim(&mut self, cx: &mut Context<Self>) {
        let local = crate::hold::socket_path();
        let ours = matches!(&self.pty, Pty::Remote(r) if std::path::Path::new(r.host()) == local);
        let Some(id) = self.pty.held_id().filter(|_| ours) else {
            return;
        };
        self.freeze();
        let (feed, wake) = Feed::new();
        let Some(opened) = crate::pty::reattach(&id, &feed) else {
            // Still shared after all: stream it again.
            self.frozen = false;
            self.restream_from_server(&id, cx);
            return;
        };
        self.frozen = false;
        self.generation += 1;
        if let Some(snap) = &opened.snapshot {
            self.load_snapshot(snap, cx);
        }
        self.process(&opened.backlog, cx);
        self.pty = opened.pty;
        self.feed = feed.clone();
        drain(feed, wake, self.generation, cx);
        self.pty.resize(PtySize {
            rows: self.grid.1,
            cols: self.grid.0,
            pixel_width: 0,
            pixel_height: 0,
        });
        cx.notify();
    }

    fn restream_from_server(&mut self, id: &str, cx: &mut Context<Self>) {
        self.generation += 1;
        let (feed, wake) = Feed::new();
        self.pty = crate::pty::stream_local(id, self.grid, false, &feed);
        self.feed = feed.clone();
        drain(feed, wake, self.generation, cx);
    }

    /// Quitting: a held terminal stops reading, takes in what was already
    /// read, and leaves its state for the next launch (`hold::snapshot_path`).
    /// The holder takes the PTY over once the app is gone.
    pub fn freeze(&mut self) {
        if self.frozen {
            return;
        }
        let Some(id) = self.pty.freeze() else { return };
        self.frozen = true;
        self.feed.uninstall();
        let q = self.feed.take();
        lock(&self.term).write(&q.unparsed);
        if let Some(snap) = lock(&self.term).snapshot() {
            let path = crate::hold::snapshot_path(&id);
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let tmp = path.with_extension("tmp");
            if std::fs::write(&tmp, snap).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
    }

    fn input(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        // Typing here is seeing what finished or failed.
        let was = self.program.shown();
        if self.program.seen() {
            cx.emit(TerminalEvent::ProgramStatus(was));
        }
        lock(&self.term).clear_selection();
        lock(&self.term).scroll_to_bottom();
        self.dirty = true;
        self.send(bytes);
        cx.notify();
    }

    /// Paste from the clipboard. Text that could run commands waits for a
    /// confirmation first, as with Ghostty's `clipboard-paste-protection`.
    pub fn paste(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.config.paste_protection
            && !lock(&self.term).paste_is_safe(text, self.config.paste_bracketed_safe)
        {
            self.pending_paste = Some(text.to_string());
            cx.notify();
            return;
        }
        self.paste_now(text, cx);
    }

    fn paste_now(&mut self, text: &str, cx: &mut Context<Self>) {
        let bytes = lock(&self.term).encode_paste(text);
        self.input(&bytes, cx);
    }

    /// Answer the paste confirmation: paste the held text or drop it.
    fn confirm_paste(&mut self, paste: bool, cx: &mut Context<Self>) {
        if let Some(text) = self.pending_paste.take() {
            if paste {
                self.paste_now(&text, cx);
            }
            cx.notify();
        }
    }

    /// Files dropped on the terminal: type their paths, shell-escaped, as
    /// Ghostty does.
    fn drop_paths(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        let text: Vec<String> = paths
            .paths()
            .iter()
            .map(|p| shell_escape(&p.to_string_lossy()))
            .collect();
        if text.is_empty() {
            return;
        }
        abromux_platform::window::focus_gpui(window);
        window.focus(&self.focus);
        cx.emit(TerminalEvent::Focused);
        self.paste_now(&format!("{} ", text.join(" ")), cx);
    }

    /// The selected text, if any (`read-selection`).
    pub fn selection_text(&self) -> Option<String> {
        lock(&self.term).selection_text()
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        match lock(&self.term).selection_text() {
            Some(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.shine = crate::motion::current(crate::motion::Kind::CopyShine, cx)
                    .map(|m| (std::time::Instant::now(), m));
                cx.notify();
                true
            }
            None => false,
        }
    }

    /// Text just selected with the mouse: to the primary selection, and to
    /// the clipboard too with `copy-on-select = clipboard`.
    fn copy_selected(&self, cx: &mut App) {
        let Some(text) = lock(&self.term).selection_text() else {
            return;
        };
        if self.config.select_to_primary {
            abromux_platform::primary::write(cx, text.clone());
        }
        if self.config.copy_on_select {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let (cw, ch) = (
            (f32::from(self.cell.width) * self.scale).round().max(1.) as u32,
            (f32::from(self.cell.height) * self.scale).round().max(1.) as u32,
        );
        if (cols, rows) == self.grid && (cw, ch) == self.cell_px {
            return;
        }
        if (cols, rows) != self.grid {
            crate::stream::resized(self.stream_id, cols, rows);
        }
        self.grid = (cols, rows);
        self.cell_px = (cw, ch);
        lock(&self.term).resize(cols, rows, cw, ch);
        self.pty.resize(self.pty_size(cols, rows));
        // A program with in-band size reports (mode 2048) gets its report
        // now, not when it next prints.
        let reply = lock(&self.term).take_pty_response();
        if !reply.is_empty() {
            self.pty.write(&reply);
        }
        self.dirty = true;
    }

    fn frame(&mut self) -> &Rc<Frame> {
        if self.dirty {
            // Refill in place unless the last paint still holds it.
            match Rc::get_mut(&mut self.frame) {
                Some(frame) => lock(&self.term).update_frame(frame),
                None => self.frame = Rc::new(lock(&self.term).frame()),
            }
            self.dirty = false;
            self.load_images();
        }
        &self.frame
    }

    /// Make textures for the frame's images that don't have one yet; the
    /// pixels are only readable until the next write to the terminal.
    fn load_images(&mut self) {
        let mut kept = HashMap::new();
        for im in &self.frame.images {
            let key = (im.generation, im.src);
            if kept.contains_key(&key) {
                continue;
            }
            let texture = match self.images.remove(&key) {
                Some(t) => t,
                None => match lock(&self.term).image_pixels(im.id, im.src) {
                    Some(p) => render_image(p),
                    None => continue,
                },
            };
            kept.insert(key, texture);
        }
        let gone = std::mem::replace(&mut self.images, kept);
        self.stale_images.extend(gone.into_values());
    }

    fn cell_at(&self, pos: Point<Pixels>) -> (u16, u16) {
        let local = pos - self.bounds.origin - point(px(PADDING), px(PADDING));
        let x = (f32::from(local.x) / f32::from(self.cell.width))
            .floor()
            .max(0.) as u16;
        let y = (f32::from(local.y) / f32::from(self.cell.height))
            .floor()
            .max(0.) as u16;
        (
            x.min(self.grid.0.saturating_sub(1)),
            y.min(self.grid.1.saturating_sub(1)),
        )
    }

    /// Clear the screen and scrollback, like Ghostty's ⌘K: drop history and
    /// have the shell redraw its prompt (^L). No-op in full-screen programs.
    pub fn clear_scrollback(&mut self, cx: &mut Context<Self>) {
        if lock(&self.term).alt_screen() {
            return;
        }
        lock(&self.term).write(b"\x1b[3J");
        self.clear_pending = true;
        self.input(b"\x0c", cx);
    }

    /// The shell's cwd right now (OSC 7 if it reports one, else asked of macOS).
    pub fn live_cwd(&self) -> String {
        if self.osc7 {
            return self.cwd.clone();
        }
        self.pty
            .pid()
            .and_then(abromux_platform::process::cwd)
            .unwrap_or_else(|| self.cwd.clone())
    }

    pub fn font_size(&self) -> f32 {
        self.font_size
    }

    /// The last `lines` of screen and scrollback as VT text, for session
    /// restore. None while a full-screen program owns the screen.
    pub fn scrollback_vt(&self, lines: usize) -> Option<String> {
        if lock(&self.term).alt_screen() {
            return None;
        }
        let vt = lock(&self.term).screen_vt();
        let all: Vec<&str> = vt.lines().collect();
        let kept = all[all.len().saturating_sub(lines)..].join("\r\n");
        (!kept.trim().is_empty()).then_some(kept)
    }

    /// Take an OSC 7577 report: checked against this terminal's token, from
    /// a process of this user's under its shell.
    fn resume_report(&mut self, body: &[u8], cx: &mut Context<Self>) {
        if self.resume_token.is_empty() {
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let parsed = program_resume::parse(body, &self.resume_token, now);
        let shell = self.pty.pid();
        let agent = self.agent.as_ref().and_then(|a| a.pid);
        if self
            .resume
            .apply(parsed, |pid| reporter(pid, shell?, agent))
        {
            self.watch_owners(cx);
        }
    }

    /// Records saved with a terminal that kept running (held), and the
    /// token its shell has.
    pub fn load_resume(&mut self, saved: program_resume::Saved, cx: &mut Context<Self>) {
        if let Some(token) = saved.token {
            self.resume_token = token;
        }
        self.resume = program_resume::Records::load(saved.records);
        self.watch_owners(cx);
    }

    /// What the session keeps of the records: the token too while the
    /// shell keeps running without the app.
    pub fn saved_resume(&self) -> Option<program_resume::Saved> {
        let token = (self.held_id().is_some() && !self.resume_token.is_empty())
            .then(|| self.resume_token.clone());
        let records = self.resume.list().to_vec();
        (token.is_some() || !records.is_empty()).then_some(program_resume::Saved { token, records })
    }

    /// Check now and then that the records' owners still run, and drop a
    /// record a moment after its owner is gone.
    fn watch_owners(&mut self, cx: &mut Context<Self>) {
        if self.owner_watch {
            return;
        }
        self.owner_watch = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let more = this.update(cx, |this, _| {
                    this.resume
                        .check_owners(std::time::Instant::now(), owner_alive);
                    this.owner_watch = this.resume.list().iter().any(|r| r.owner.is_some());
                    this.owner_watch
                });
                if !more.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Replay saved output above the new shell's prompt, reapply zoom, and
    /// resume what was running: `restart`, which the shell integration runs
    /// if the terminal was started with it (it's kept as this terminal's
    /// record until the program reports or ends), else the agent's command,
    /// typed ahead for the shell to read once it starts.
    pub fn restore(
        &mut self,
        scrollback: Option<&str>,
        font_size: Option<f32>,
        agent: Option<Agent>,
        restart: Option<&Restart>,
        cx: &mut Context<Self>,
    ) {
        if let Some(vt) = scrollback {
            lock(&self.term).write(vt.as_bytes());
            lock(&self.term).write(b"\x1b[0m\r\n");
            // Old output: nothing it asks for (a reply, a clipboard write)
            // is for now.
            let _ = lock(&self.term).take_effects();
            self.dirty = true;
        }
        if let Some(size) = font_size {
            self.set_font_size(size, cx);
        }
        if std::mem::take(&mut self.resume_handed) {
            if let Some(r) = restart
                && agent.is_none()
            {
                self.resume.restored(r);
            }
            // Kept until its hooks report in, so a quick quit doesn't drop it.
            self.agent = agent;
        } else if let Some(agent) = agent
            && let Some(cmd) = agent.resume_command(&self.cwd)
        {
            self.send(format!("{cmd}\r").as_bytes());
            self.agent = Some(agent);
        }
    }

    fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        self.font_size = size.clamp(6., 72.);
        self.dirty = true;
        cx.notify();
    }

    /// Visible viewport text, or the whole buffer with `scrollback`;
    /// `lines` keeps only the last n lines.
    pub fn read_text(&mut self, scrollback: bool, lines: Option<usize>) -> String {
        let text = if scrollback {
            lock(&self.term).screen_text()
        } else {
            let rows: Vec<String> = self
                .frame()
                .rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|c| {
                            if c.text.is_empty() && !c.spacer {
                                " "
                            } else {
                                &c.text
                            }
                        })
                        .collect::<String>()
                        .trim_end()
                        .to_string()
                })
                .collect();
            rows.join("\n").trim_end().to_string()
        };
        match lines {
            Some(n) => {
                let all: Vec<&str> = text.lines().collect();
                all[all.len().saturating_sub(n)..].join("\n")
            }
            None => text,
        }
    }

    /// ⌘F: show the find bar (or focus it) with its last search.
    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = match &self.find.input {
            Some(input) => input.clone(),
            None => {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
                cx.subscribe_in(
                    &input,
                    window,
                    |this, input, ev: &InputEvent, _, cx| match ev {
                        InputEvent::Change => {
                            let needle = input.read(cx).value();
                            lock(&this.term).set_search(&needle);
                            this.run_search(cx);
                        }
                        // Return steps up, to older output, like ⌘G.
                        InputEvent::PressEnter { .. } => this.find_step(Step::Up, cx),
                        InputEvent::Focus => cx.emit(TerminalEvent::Focused),
                        _ => {}
                    },
                )
                .detach();
                self.find.input = Some(input.clone());
                input
            }
        };
        if !self.find.open {
            self.find.open = true;
            let needle = input.read(cx).value();
            lock(&self.term).set_search(&needle);
            self.run_search(cx);
        }
        abromux_platform::window::focus_gpui(window);
        input.update(cx, |i, cx| i.focus(window, cx));
        // Runs once the input has focus, so retyping replaces the old search.
        window.dispatch_action(Box::new(input::SelectAll), cx);
        cx.notify();
    }

    /// ⌘E: search for the selected text.
    fn find_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = lock(&self.term).selection_text() else {
            return;
        };
        let text = text.lines().next().unwrap_or_default().to_string();
        self.open_find(window, cx);
        if let Some(input) = &self.find.input {
            input.update(cx, |i, cx| i.set_value(text.clone(), window, cx));
        }
        lock(&self.term).set_search(&text);
        self.run_search(cx);
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.close();
        lock(&self.term).end_search();
        self.dirty = true;
        window.focus(&self.focus);
        cx.notify();
    }

    /// ⌘G / ⇧⌘G: select the next match up (older) or down the screen.
    fn find_step(&mut self, step: Step, cx: &mut Context<Self>) {
        if !self.find.open {
            return;
        }
        lock(&self.term).search_select(step == Step::Up);
        self.find.count = lock(&self.term).search_count();
        self.dirty = true;
        cx.notify();
    }

    /// While the program holds the screen (synchronized output), repaint
    /// now and then so a hold it never ends still times out and gets drawn.
    /// Show the frame each playing Kitty animation is on, and repaint when
    /// the next one is due.
    fn animate(&mut self, cx: &mut Context<Self>) {
        let Some(delay) = lock(&self.term).tick_animations() else {
            return;
        };
        self.dirty = true;
        if self.animation_timer {
            return;
        }
        self.animation_timer = true;
        cx.spawn(async move |this, cx| {
            // No faster than a 120 Hz display draws.
            let delay = delay.max(std::time::Duration::from_millis(8));
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                this.animation_timer = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn watch_hold(&mut self, cx: &mut Context<Self>) {
        if !lock(&self.term).held() || self.hold_timer {
            return;
        }
        self.hold_timer = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(ghostty::HOLD_TIMEOUT).await;
                let held = this.update(cx, |this, cx| {
                    this.dirty = true;
                    if this.on_screen {
                        cx.notify();
                    }
                    this.hold_timer = lock(&this.term).held();
                    this.hold_timer
                });
                if !held.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Step the search until it has caught up with the terminal, a slice at
    /// a time so a long scrollback doesn't stall the UI.
    fn run_search(&mut self, cx: &mut Context<Self>) {
        if !self.find.open || self.searching {
            return;
        }
        self.searching = true;
        cx.spawn(async move |this, cx| {
            loop {
                let done = this.update(cx, |this, cx| {
                    let done = !this.find.open || lock(&this.term).search_step();
                    this.find.count = lock(&this.term).search_count();
                    this.searching = !done;
                    this.dirty = true;
                    cx.notify();
                    done
                });
                if done.unwrap_or(true) {
                    return;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1))
                    .await;
            }
        })
        .detach();
    }

    /// The find bar, floating over the terminal's top right corner.
    fn render_find_bar(&self, input: Entity<InputState>, cx: &mut Context<Self>) -> Stateful<Div> {
        self.find
            .render(&input, Self::find_step, Self::close_find, cx)
            .absolute()
            .top(px(PADDING))
            .right(px(PADDING * 2.))
            .w(px(300.))
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(pal().border))
            .shadow_md()
            .cursor_default()
            // Keep clicks from reaching the terminal (selection, mouse reports).
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
    }

    /// The paste protection prompt, over the top of the terminal.
    fn render_paste_prompt(&self, text: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        let lines: Vec<&str> = text.lines().collect();
        let mut preview = lines
            .iter()
            .take(6)
            .map(|l| l.chars().take(200).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        if lines.len() > 6 {
            preview.push_str(&format!("\n… {} more lines", lines.len() - 6));
        }
        let title = match lines.len() {
            0 | 1 => "Paste this text?".to_string(),
            n => format!("Paste {n} lines?"),
        };
        let button = |id: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .px(px(12.))
                .py(px(4.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(primary, |d| {
                    d.bg(rgb(pal().accent)).text_color(rgb(0xffffff))
                })
                .when(!primary, |d| {
                    d.border_1()
                        .border_color(rgb(pal().border))
                        .hover(|d| d.bg(rgba(pal().hover)))
                })
                .child(label)
        };
        div()
            .id("paste-prompt")
            .absolute()
            .top(px(PADDING * 2.))
            .left(px(PADDING * 2.))
            .right(px(PADDING * 2.))
            .max_w(px(520.))
            .mx_auto()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(8.))
            .bg(rgb(pal().tabbar_bg))
            .border_1()
            .border_color(rgb(pal().border))
            .shadow_md()
            .cursor_default()
            .text_size(px(12.))
            .text_color(rgb(pal().text))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                div()
                    .text_color(rgb(pal().muted))
                    .child("It could run commands as soon as it lands in the shell."),
            )
            .child(
                div()
                    .p_2()
                    .rounded(px(5.))
                    .bg(rgba(pal().field_bg))
                    .font_family(self.config.font_family.clone())
                    .text_size(px(11.))
                    .max_h(px(140.))
                    .overflow_hidden()
                    .children(preview.lines().map(|l| {
                        div().w_full().overflow_hidden().whitespace_nowrap().child(
                            if l.is_empty() {
                                " ".into()
                            } else {
                                l.to_string()
                            },
                        )
                    })),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("paste-cancel", "Cancel", false)
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_paste(false, cx))),
                    )
                    .child(
                        button("paste-confirm", "Paste", true)
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_paste(true, cx))),
                    ),
            )
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Keys typed into the find bar bubble up here; they aren't the shell's.
        if !self.focus.is_focused(window) {
            return;
        }
        let ks = &ev.keystroke;
        // The paste confirmation takes the keyboard while it shows.
        if self.pending_paste.is_some() {
            match ks.key.as_str() {
                "enter" => self.confirm_paste(true, cx),
                "escape" => self.confirm_paste(false, cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }
        // Plain text is left to the input handler (TerminalInput) so IMEs and
        // dead keys can compose it, unless a keybind or the kitty keyboard
        // protocol needs the key itself.
        let m = ks.modifiers;
        let text_like = ks.key_char.is_some()
            && !matches!(ks.key.as_str(), "enter" | "tab")
            && !m.control
            && !m.platform
            && !m.function;
        if text_like && self.config.keybind(ks).is_none() && lock(&self.term).kitty_flags() == 0 {
            // Typing here takes the size back from a phone.
            self.take_size_local(cx);
            return;
        }
        let action = if ev.is_held {
            ffi::GHOSTTY_KEY_ACTION_REPEAT
        } else {
            ffi::GHOSTTY_KEY_ACTION_PRESS
        };
        if self.send_key(ks, action, cx) {
            self.take_size_local(cx);
            cx.stop_propagation();
        } else if self.app.as_ref().is_some_and(|a| a.keeps_key(ks)) {
            // Not on to the menu, whose ⌘C copies the grid, not the page.
            if ks.key == "c" {
                self.copy(cx);
            }
            cx.stop_propagation();
        }
    }

    /// ⌘R in a tab whose program shows a page (terminal-browser): the key,
    /// else the app's other way to reload. False if it's no such tab.
    fn reload_page(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(app) = self.app.as_ref() else {
            return false;
        };
        let Some(url) = app.page_url() else {
            return false;
        };
        // terminal-browser's ⌘R does nothing on a local file; its CLI's
        // reload does.
        if url.starts_with("file:") && app.reload() {
            return true;
        }
        if !self.send_page_key("r", cx)
            && let Some(app) = self.app.as_ref()
        {
            app.reload();
        }
        true
    }

    /// ⌘`key` sent to a tab's program that shows a page (terminal-browser),
    /// for an edit action (Copy, Cut, Select All) the Edit menu
    /// handles before the key reaches the tab: the page or its address bar
    /// has the selection, not the grid. False if it's no such tab or the key
    /// couldn't be sent. Paste isn't one: terminal-browser takes pasted
    /// text, as a shell does, and ignores ⌘V.
    fn send_page_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if !self.app.as_ref().is_some_and(|a| a.page_url().is_some()) {
            return false;
        }
        let ks = Keystroke {
            modifiers: Modifiers {
                platform: true,
                ..Default::default()
            },
            key: key.into(),
            key_char: None,
        };
        self.send_keystroke(&ks, cx)
    }

    /// A key let go: its release, to a program that was sent its press and
    /// asked for releases (kitty keyboard protocol, "report event types").
    /// Web pages in terminal-browser get their `keyup` from these.
    fn on_key_up(&mut self, ev: &KeyUpEvent, _: &mut Window, _: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let Some(i) = self.pressed.iter().position(|k| *k == ks.key) else {
            return;
        };
        self.pressed.swap_remove(i);
        self.send_release(&ks.key, mods(ks.modifiers));
    }

    fn send_release(&mut self, key: &str, mods: ffi::GhosttyMods) {
        let Some((code, unshifted)) = map_key(key) else {
            return;
        };
        let bytes = lock(&self.term).encode_key_action(
            ffi::GHOSTTY_KEY_ACTION_RELEASE,
            code,
            mods,
            None,
            unshifted,
        );
        if !bytes.is_empty() {
            self.send(&bytes);
        }
    }

    /// Release every key and ⌘ the program thinks is still down, as focus
    /// leaves: the key-ups will go to another view.
    fn release_all(&mut self) {
        for key in std::mem::take(&mut self.pressed) {
            self.send_release(&key, 0);
        }
        self.sync_cmd(false);
    }

    /// Encode a keystroke for the shell (Ghostty keybinds first) and write
    /// it. False if it maps to nothing, including unbound ⌘-shortcuts, which
    /// belong to the app.
    pub fn send_keystroke(&mut self, ks: &Keystroke, cx: &mut Context<Self>) -> bool {
        self.send_key(ks, ffi::GHOSTTY_KEY_ACTION_PRESS, cx)
    }

    /// `send_keystroke` as a press or a repeat. A tab whose app takes
    /// ⌘-keys sends them too: the ones bound to nothing in its key context
    /// reach here.
    fn send_key(
        &mut self,
        ks: &Keystroke,
        action: ffi::GhosttyKeyAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(bytes) = self.config.keybind(ks).map(<[u8]>::to_vec) {
            self.input(&bytes, cx);
            return true;
        }
        let m = ks.modifiers;
        if m.platform && !self.app.as_ref().is_some_and(|a| a.takes_cmd_keys()) {
            return false;
        }
        let translated = self.app.as_ref().and_then(|a| a.translate_key(ks));
        // A translated key's release would be for another key: don't owe one.
        let owes_release = translated.is_none();
        let ks = translated.as_ref().unwrap_or(ks);
        let m = ks.modifiers;
        let Some((key, unshifted)) = map_key(&ks.key) else {
            return false;
        };
        let mods = mods(m);
        // Like Ghostty's default (macos-option-as-alt = false), Option composes
        // characters; named keys (enter, arrows, …) carry no text, and
        // neither does a ⌘-shortcut.
        let printable = ks.key.chars().count() == 1 || ks.key == "space";
        let text = ks
            .key_char
            .as_deref()
            .filter(|_| printable && !m.control && !m.platform);
        let bytes = lock(&self.term).encode_key_action(action, key, mods, text, unshifted);
        if bytes.is_empty() {
            return false;
        }
        // Owe the program a release if it asked for them.
        if owes_release
            && lock(&self.term).kitty_flags() & KITTY_REPORT_EVENTS != 0
            && !self.pressed.contains(&ks.key)
        {
            self.pressed.push(ks.key.clone());
        }
        self.input(&bytes, cx);
        true
    }

    /// Run a synthetic mouse event through the handlers (ABROMUX_SCRIPT tests).
    pub fn simulate_mouse(
        &mut self,
        ev: PlatformInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            // gpui's hit test would give the scrollbar its strip.
            PlatformInput::MouseDown(e)
                if self.scrollbar_visible()
                    && e.position.x >= self.bounds.right() - px(SCROLLBAR_WIDTH) =>
            {
                self.on_scrollbar_down(&e, window, cx)
            }
            PlatformInput::MouseDown(e) => self.on_mouse_down(&e, window, cx),
            PlatformInput::MouseUp(e) => self.on_mouse_up(&e, window, cx),
            PlatformInput::MouseMove(e) => self.on_mouse_move(&e, window, cx),
            PlatformInput::ScrollWheel(e) => self.on_scroll(&e, window, cx),
            _ => {}
        }
    }

    /// Bring the program up to date on focus: this pane focused in the
    /// active window. A program with mode 1004 gets `CSI I` / `CSI O`; any
    /// program losing focus gets the releases of keys still down.
    fn update_focus(&mut self, window: &Window) {
        let focused = self.focus.is_focused(window) && window.is_window_active();
        if focused == self.focus_reported {
            return;
        }
        self.focus_reported = focused;
        if !focused {
            self.release_all();
        }
        if lock(&self.term).focus_reporting() {
            self.send(if focused { b"\x1b[I" } else { b"\x1b[O" });
        }
    }

    /// Watch focus and window activation for `update_focus`, once the view
    /// has a window.
    fn hook_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.focus_hooked, true) {
            return;
        }
        let focus = self.focus.clone();
        cx.on_focus_in(&focus, window, |this, window, _| {
            abromux_platform::window::focus_gpui(window);
            this.update_focus(window);
        })
        .detach();
        cx.on_focus_out(&focus, window, |this, _, window, _| {
            this.update_focus(window)
        })
        .detach();
        cx.observe_window_activation(window, |this, window, _| this.update_focus(window))
            .detach();
        self.update_focus(window);
    }

    /// Tell the program ⌘ went down or up, as a lone-modifier key event.
    /// Mouse reports can't carry ⌘, so a program that wants ⌘-click (like
    /// terminal-browser's open-in-new-tab) tracks the key itself. Programs
    /// that didn't ask for such events get no bytes.
    fn sync_cmd(&mut self, down: bool) {
        if down == self.cmd_down {
            return;
        }
        let (action, mods) = if down {
            (
                ffi::GHOSTTY_KEY_ACTION_PRESS,
                ffi::GHOSTTY_MODS_SUPER as u16,
            )
        } else {
            (ffi::GHOSTTY_KEY_ACTION_RELEASE, 0)
        };
        let bytes =
            lock(&self.term).encode_key_action(action, ffi::GHOSTTY_KEY_META_LEFT, mods, None, 0);
        // Only count a press the program was sent, so a release follows it.
        self.cmd_down = down && !bytes.is_empty();
        // Not `input`: ⌘ on its own mustn't clear a selection (⌘C is next)
        // or scroll.
        if !bytes.is_empty() {
            self.send(&bytes);
        }
    }

    /// The pointer over the grid: a hand on a ⌘-hovered link, else the
    /// shape the program asked for (OSC 22), the I-beam by default.
    fn pointer_style(&self) -> gpui::CursorStyle {
        use gpui::CursorStyle as C;
        if self.link.is_some() {
            return C::PointingHand;
        }
        match lock(&self.term).mouse_shape() {
            ffi::GHOSTTY_MOUSE_SHAPE_DEFAULT
            | ffi::GHOSTTY_MOUSE_SHAPE_HELP
            | ffi::GHOSTTY_MOUSE_SHAPE_PROGRESS
            | ffi::GHOSTTY_MOUSE_SHAPE_WAIT
            | ffi::GHOSTTY_MOUSE_SHAPE_ZOOM_IN
            | ffi::GHOSTTY_MOUSE_SHAPE_ZOOM_OUT => C::Arrow,
            ffi::GHOSTTY_MOUSE_SHAPE_POINTER => C::PointingHand,
            ffi::GHOSTTY_MOUSE_SHAPE_CONTEXT_MENU => C::ContextualMenu,
            ffi::GHOSTTY_MOUSE_SHAPE_CELL | ffi::GHOSTTY_MOUSE_SHAPE_CROSSHAIR => C::Crosshair,
            ffi::GHOSTTY_MOUSE_SHAPE_VERTICAL_TEXT => C::IBeamCursorForVerticalLayout,
            ffi::GHOSTTY_MOUSE_SHAPE_ALIAS => C::DragLink,
            ffi::GHOSTTY_MOUSE_SHAPE_COPY => C::DragCopy,
            ffi::GHOSTTY_MOUSE_SHAPE_NO_DROP | ffi::GHOSTTY_MOUSE_SHAPE_NOT_ALLOWED => {
                C::OperationNotAllowed
            }
            ffi::GHOSTTY_MOUSE_SHAPE_MOVE
            | ffi::GHOSTTY_MOUSE_SHAPE_GRAB
            | ffi::GHOSTTY_MOUSE_SHAPE_ALL_SCROLL => C::OpenHand,
            ffi::GHOSTTY_MOUSE_SHAPE_GRABBING => C::ClosedHand,
            ffi::GHOSTTY_MOUSE_SHAPE_COL_RESIZE | ffi::GHOSTTY_MOUSE_SHAPE_EW_RESIZE => {
                C::ResizeLeftRight
            }
            ffi::GHOSTTY_MOUSE_SHAPE_ROW_RESIZE | ffi::GHOSTTY_MOUSE_SHAPE_NS_RESIZE => {
                C::ResizeUpDown
            }
            ffi::GHOSTTY_MOUSE_SHAPE_E_RESIZE => C::ResizeRight,
            ffi::GHOSTTY_MOUSE_SHAPE_W_RESIZE => C::ResizeLeft,
            ffi::GHOSTTY_MOUSE_SHAPE_N_RESIZE => C::ResizeUp,
            ffi::GHOSTTY_MOUSE_SHAPE_S_RESIZE => C::ResizeDown,
            ffi::GHOSTTY_MOUSE_SHAPE_NE_RESIZE
            | ffi::GHOSTTY_MOUSE_SHAPE_SW_RESIZE
            | ffi::GHOSTTY_MOUSE_SHAPE_NESW_RESIZE => C::ResizeUpRightDownLeft,
            ffi::GHOSTTY_MOUSE_SHAPE_NW_RESIZE
            | ffi::GHOSTTY_MOUSE_SHAPE_SE_RESIZE
            | ffi::GHOSTTY_MOUSE_SHAPE_NWSE_RESIZE => C::ResizeUpLeftDownRight,
            _ => C::IBeam,
        }
    }

    /// Whether mouse events go to the program; Shift forces local selection
    /// and scrollback, like Ghostty.
    fn reporting(&self, m: Modifiers) -> bool {
        !m.shift && lock(&self.term).mouse_tracking()
    }

    /// Find the link under the pointer while ⌘ is held (`cmd`), or clear it.
    /// True if the underline changed.
    fn update_link(&mut self, cmd: bool) -> bool {
        let found = self.pointer.filter(|_| cmd).and_then(|pos| {
            let (x, y) = self.cell_at(pos);
            // Not in the `if let`: its lock would last through the block.
            let uri = lock(&self.term).hyperlink(x, y);
            if let Some(uri) = uri {
                // An OSC 8 link spans the neighbouring cells with the same URI.
                let same = |x: u16| lock(&self.term).hyperlink(x, y).as_ref() == Some(&uri);
                let start = (0..x).rev().take_while(|&x| same(x)).last().unwrap_or(x);
                let end = (x + 1..self.grid.0)
                    .take_while(|&x| same(x))
                    .last()
                    .unwrap_or(x)
                    + 1;
                return Some(HoverLink {
                    y,
                    x: start..end,
                    target: link::Target::Url(uri),
                });
            }
            let cwd = self.live_cwd();
            let row = self.frame().rows.get(y as usize)?;
            link::find(row, x, &cwd).map(|(x, target)| HoverLink { y, x, target })
        });
        let changed = found.as_ref().map(|l| (l.y, l.x.clone()))
            != self.link.as_ref().map(|l| (l.y, l.x.clone()));
        self.link = found;
        changed
    }

    fn report_mouse(
        &mut self,
        action: MouseAction,
        button: Option<u8>,
        m: Modifiers,
        pos: Point<Pixels>,
    ) {
        let (geometry, at) = mouse_space(
            pos - self.bounds.origin,
            self.cell,
            self.cell_px,
            self.scale,
            self.grid,
        );
        let bytes = lock(&self.term).encode_mouse(
            action,
            button,
            mods(m),
            at,
            self.mouse_buttons != 0,
            geometry,
        );
        self.send(&bytes);
    }

    fn on_scroll(&mut self, ev: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let multiplier = match ev.delta {
            ScrollDelta::Pixels(_) => self.config.scroll_precision,
            ScrollDelta::Lines(_) => self.config.scroll_discrete,
        };
        // Sideways: wheel left/right (buttons 6/7), one per column, to a
        // program that takes the mouse. Scrollback has no sideways.
        if self.reporting(ev.modifiers) {
            let dx = f32::from(ev.delta.pixel_delta(self.cell.height).x)
                / f32::from(self.cell.width).max(1.)
                * multiplier;
            if dx * self.scroll_accum_x < 0. {
                self.scroll_accum_x = 0.;
            }
            self.scroll_accum_x += dx;
            let cols = self.scroll_accum_x.trunc() as isize;
            self.scroll_accum_x -= cols as f32;
            for _ in 0..cols.unsigned_abs() {
                self.report_mouse(
                    MouseAction::Press,
                    Some(if cols > 0 { 6 } else { 7 }),
                    ev.modifiers,
                    ev.position,
                );
            }
        }
        let delta = f32::from(ev.delta.pixel_delta(self.cell.height).y)
            / f32::from(self.cell.height)
            * multiplier;
        if delta * self.scroll_accum < 0. {
            self.scroll_accum = 0.;
        }
        self.scroll_accum += delta;
        let lines = self.scroll_accum.trunc() as isize;
        if lines == 0 {
            return;
        }
        self.scroll_accum -= lines as f32;
        if self.reporting(ev.modifiers) {
            // Wheel up/down are buttons 4/5, one press per line.
            for _ in 0..lines.unsigned_abs() {
                self.report_mouse(
                    MouseAction::Press,
                    Some(if lines > 0 { 4 } else { 5 }),
                    ev.modifiers,
                    ev.position,
                );
            }
        } else if lock(&self.term).alt_screen() && !ev.modifiers.shift {
            // Alternate scroll (mode 1007, on by default in Ghostty): pagers
            // and other full-screen apps without mouse support get arrows.
            let key = Keystroke::parse(if lines > 0 { "up" } else { "down" }).unwrap();
            for _ in 0..lines.unsigned_abs() {
                self.send_keystroke(&key, cx);
            }
        } else {
            lock(&self.term).scroll(-lines);
            self.dirty = true;
            self.show_scrollbar(cx);
        }
    }

    /// Show the scrollbar now and hide it a moment after scrolling stops,
    /// like macOS's overlay scrollbars.
    fn show_scrollbar(&mut self, cx: &mut Context<Self>) {
        const LINGER: std::time::Duration = std::time::Duration::from_millis(1000);
        self.scrolled_at = Some(std::time::Instant::now());
        cx.notify();
        cx.spawn(async move |this, cx| {
            Timer::after(LINGER).await;
            let _ = this.update(cx, |this, cx| {
                if this.scrolled_at.is_some_and(|t| t.elapsed() >= LINGER) {
                    this.scrolled_at = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Scroll so the thumb's grab point sits at window y `y`.
    fn drag_scrollbar(&mut self, y: Pixels, grab: f32, cx: &mut Context<Self>) {
        let sb = lock(&self.term).scrollbar();
        let h = f32::from(self.bounds.size.height).max(1.);
        let frac = f32::from(y - self.bounds.origin.y) / h - grab;
        let max = sb.total.saturating_sub(sb.len);
        let row = (frac * sb.total as f32).round().clamp(0., max as f32) as u64;
        lock(&self.term).scroll_to_row(row);
        self.dirty = true;
        self.show_scrollbar(cx);
    }

    fn on_scrollbar_down(&mut self, ev: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let sb = lock(&self.term).scrollbar();
        if sb.total == 0 {
            return;
        }
        let h = f32::from(self.bounds.size.height).max(1.);
        let frac = f32::from(ev.position.y - self.bounds.origin.y) / h;
        let (top, len) = (
            sb.offset as f32 / sb.total as f32,
            sb.len as f32 / sb.total as f32,
        );
        // Grabbing the thumb keeps it under the pointer; clicking the track
        // jumps there, centred.
        let grab = if (top..top + len).contains(&frac) {
            frac - top
        } else {
            len / 2.
        };
        self.scrollbar_grab = Some(grab);
        self.drag_scrollbar(ev.position.y, grab, cx);
    }

    /// The program is reading a password: the PTY doesn't echo but reads
    /// whole lines, the same test Ghostty uses for its lock icon.
    fn password_input(&self) -> bool {
        let Some(fd) = self.pty.raw_fd() else {
            return false;
        };
        // SAFETY: tcgetattr only writes the termios it's given.
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        let ok = unsafe { libc::tcgetattr(fd, &mut t) } == 0;
        ok && t.c_lflag & libc::ECHO == 0 && t.c_lflag & libc::ICANON != 0
    }

    /// Shown while scrolled back, just after scrolling, or while dragged.
    fn scrollbar_visible(&self) -> bool {
        let sb = lock(&self.term).scrollbar();
        let scrolled_back = sb.offset + sb.len < sb.total;
        self.config.scrollbar
            && sb.total > sb.len
            && (scrolled_back || self.scrolled_at.is_some() || self.scrollbar_grab.is_some())
    }

    fn render_scrollbar(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.scrollbar_visible() {
            return None;
        }
        let sb = lock(&self.term).scrollbar();
        let total = sb.total as f32;
        Some(
            div()
                .id("scrollbar")
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(SCROLLBAR_WIDTH))
                .cursor_default()
                .on_mouse_down(MouseButton::Left, cx.listener(Self::on_scrollbar_down))
                .child(
                    div()
                        .absolute()
                        .right(px(3.))
                        .w(px(6.))
                        .top(relative(sb.offset as f32 / total))
                        .h(relative(sb.len as f32 / total))
                        .min_h(px(20.))
                        .rounded_full()
                        .bg({
                            // Light on a dark terminal, dark on a light one,
                            // whatever its theme.
                            let ghostty::Rgb(r, g, b) = self.frame.background;
                            let light = r as u32 * 299 + g as u32 * 587 + b as u32 * 114 > 128_000;
                            rgba(if light { 0x00000040 } else { 0xffffff59 })
                        }),
                ),
        )
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        abromux_platform::window::focus_gpui(window);
        window.focus(&self.focus);
        cx.emit(TerminalEvent::Focused);
        // ⌘-click (Ctrl-click on Linux) opens the link under the pointer.
        if ev.button == MouseButton::Left && ev.modifiers.secondary() {
            self.pointer = Some(ev.position);
            self.update_link(true);
            if let Some(l) = self.link.take() {
                cx.emit(TerminalEvent::OpenLink(l.target));
                cx.notify();
                return;
            }
        }
        if self.reporting(ev.modifiers)
            && let Some(b) = button_code(ev.button)
        {
            // ⌘ may have gone down while another pane had focus.
            self.sync_cmd(ev.modifiers.platform);
            self.mouse_buttons |= 1 << b;
            self.report_mouse(MouseAction::Press, Some(b), ev.modifiers, ev.position);
            return;
        }
        // A middle click pastes the primary selection (Linux).
        if ev.button == MouseButton::Middle {
            if let Some(text) = abromux_platform::primary::read(cx) {
                self.paste(&text, cx);
            }
            return;
        }
        if ev.button != MouseButton::Left {
            return;
        }
        let cell = self.cell_at(ev.position);
        if ev.click_count >= 2 {
            lock(&self.term).select_word(cell.0, cell.1);
            self.selecting = None;
            self.copy_selected(cx);
        } else {
            lock(&self.term).clear_selection();
            self.selecting = Some(cell);
        }
        self.dirty = true;
        cx.notify();
    }

    fn on_mouse_up(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.scrollbar_grab = None;
        // A click without a drag leaves no selection, so nothing is copied.
        if self.selecting.take().is_some() {
            self.copy_selected(cx);
        }
        if let Some(b) = button_code(ev.button)
            && (self.mouse_buttons & (1 << b) != 0 || self.reporting(ev.modifiers))
        {
            self.mouse_buttons &= !(1 << b);
            self.report_mouse(MouseAction::Release, Some(b), ev.modifiers, ev.position);
        }
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(grab) = self.scrollbar_grab {
            if ev.pressed_button == Some(MouseButton::Left) {
                return self.drag_scrollbar(ev.position.y, grab, cx);
            }
            self.scrollbar_grab = None;
        }
        self.pointer = Some(ev.position);
        if self.update_link(ev.modifiers.secondary() && ev.pressed_button.is_none()) {
            cx.notify();
        }
        if self.reporting(ev.modifiers) {
            // The encoder drops motion the program's tracking mode doesn't want.
            let held = ev
                .pressed_button
                .and_then(button_code)
                .filter(|b| self.mouse_buttons & (1 << b) != 0);
            if ev.pressed_button.is_none() || held.is_some() {
                self.report_mouse(MouseAction::Motion, held, ev.modifiers, ev.position);
            }
            return;
        }
        if let (Some(start), Some(MouseButton::Left)) = (self.selecting, ev.pressed_button) {
            let end = self.cell_at(ev.position);
            if end != start {
                lock(&self.term).select(start, end);
                self.dirty = true;
                cx.notify();
            }
        }
    }
}

impl TerminalView {
    /// While a phone owns the size: the room past its grid dimmed, and a
    /// badge that gives the size back to the pane (as typing here does).
    fn render_phone_sized(&self, cx: &mut Context<Self>) -> Option<Vec<AnyElement>> {
        self.sizing.owner()?;
        let (cols, rows) = self.grid;
        let w = PADDING + f32::from(self.cell.width) * f32::from(cols);
        let h = PADDING + f32::from(self.cell.height) * f32::from(rows);
        let dim = rgba(0x00000059);
        let right = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(w))
            .right_0()
            .bg(dim);
        let below = div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(h))
            .bottom_0()
            .bg(dim);
        let badge = div()
            .id("phone-sized")
            .absolute()
            .bottom(px(PADDING * 2.))
            .right(px(PADDING * 2. + 4.))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(rgba(0x000000c0))
            .text_size(px(12.))
            .text_color(rgb(0xd8d8d8))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(0x000000e0)))
            .child(
                svg()
                    .path("icons/smartphone.svg")
                    .size(px(13.))
                    .text_color(rgb(0xd0d0d0)),
            )
            .child(format!(
                "Sized for a phone ({cols}×{rows}) · Type or click to take back"
            ))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| this.take_size_local(cx)));
        Some(vec![
            right.into_any_element(),
            below.into_any_element(),
            badge.into_any_element(),
        ])
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.hook_focus(window, cx);
        let bg = self.frame.background;
        let find_bar = self
            .find
            .shown()
            .map(|input| self.render_find_bar(input, cx));
        let paste_prompt = self
            .pending_paste
            .as_deref()
            .map(|text| self.render_paste_prompt(text, cx));
        let scrollbar = self.render_scrollbar(cx);
        let phone_sized = self.render_phone_sized(cx);
        // The find bar sits where the lock would.
        let lock = (!self.find.open && self.password_input()).then(|| {
            div()
                .absolute()
                .top(px(PADDING))
                .right(px(PADDING * 2. + 4.))
                .p(px(4.))
                .rounded(px(5.))
                .bg(rgba(0x000000a0))
                .child(
                    svg()
                        .path("icons/lock.svg")
                        .size(px(13.))
                        .text_color(rgb(0xd0d0d0)),
                )
        });
        div()
            .id("terminal")
            .relative()
            .key_context(self.app.as_ref().map_or("Terminal", |a| a.key_context()))
            .track_focus(&self.focus)
            .size_full()
            .bg(rgb_to_hsla(if bg == Rgb::default() {
                Rgb(0x1a, 0x19, 0x18)
            } else {
                bg
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_action(cx.listener(|this, _: &Copy, _, cx| {
                if !this.send_page_key("c", cx) {
                    this.copy(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &gpui_component::input::Cut, _, cx| {
                if !this.send_page_key("x", cx) {
                    cx.propagate();
                }
            }))
            .on_action(
                cx.listener(|this, _: &gpui_component::input::SelectAll, _, cx| {
                    if !this.send_page_key("a", cx) {
                        cx.propagate();
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &Reload, _, cx| {
                if !this.reload_page(cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &IncreaseFontSize, _, cx| {
                this.set_font_size(this.font_size + 1., cx)
            }))
            .on_action(cx.listener(|this, _: &DecreaseFontSize, _, cx| {
                this.set_font_size(this.font_size - 1., cx)
            }))
            .on_action(cx.listener(|this, _: &ResetFontSize, _, cx| {
                this.set_font_size(this.config.font_size, cx)
            }))
            .on_action(cx.listener(|this, _: &ClearScrollback, _, cx| this.clear_scrollback(cx)))
            .on_action(cx.listener(|this, _: &RestartShell, _, cx| this.respawn(cx)))
            .on_drop(cx.listener(Self::drop_paths))
            .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(rgba(0x1f6fe522)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(window, cx)))
            // In a terminal "next" is the next older match, up the screen.
            .on_action(cx.listener(|this, _: &FindNext, _, cx| this.find_step(Step::Up, cx)))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.find_step(Step::Down, cx)))
            .on_action(cx.listener(|this, _: &UseSelectionForFind, window, cx| {
                this.find_selection(window, cx)
            }))
            .on_action(cx.listener(|this, _: &Paste, _, cx| {
                let Some(item) = cx.read_from_clipboard() else {
                    return;
                };
                this.take_size_local(cx);
                if let Some(text) = item.text() {
                    this.paste(&text, cx);
                } else if item
                    .entries()
                    .iter()
                    .any(|e| matches!(e, ClipboardEntry::Image(_)))
                {
                    // No text to paste, so hand the app a raw Ctrl+V: TUIs like
                    // Claude Code read the image from the system clipboard on it.
                    this.input(b"\x16", cx);
                }
            }))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered {
                    this.pointer = None;
                    if this.update_link(false) {
                        cx.notify();
                    }
                }
            }))
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, window, cx| {
                // A press only to the focused terminal; a release to any
                // that was told of a press.
                let cmd = ev.modifiers.platform;
                if !cmd || this.focus.is_focused(window) {
                    this.sync_cmd(cmd);
                }
                if this.update_link(ev.modifiers.secondary()) {
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .cursor(self.pointer_style())
            .child(TerminalElement { view: cx.entity() })
            .children(scrollbar)
            .children(lock)
            .children(phone_sized.into_iter().flatten())
            .children(find_bar)
            .children(paste_prompt)
    }
}

/// Paints the libghostty-vt render snapshot.
struct TerminalElement {
    view: Entity<TerminalView>,
}

impl IntoElement for TerminalElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

struct Prepaint {
    marked: Option<String>,
    frame: Rc<Frame>,
    /// Each of the frame's images with its texture, in drawing order.
    images: Vec<(ghostty::Image, Arc<RenderImage>)>,
    /// Logical pixels per image pixel, across and down.
    image_scale: (f32, f32),
    cell: Size<Pixels>,
    font: Font,
    font_size: Pixels,
    focused: bool,
    selection: (Rgb, Option<Rgb>),
    cursor_text: Option<Rgb>,
    /// The ⌘-hovered link's row and columns, underlined.
    link: Option<(u16, Range<u16>)>,
    /// How far the copy shine has crossed the selection, while it runs.
    shine: Option<f32>,
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            size: Size::full(),
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        let view = self.view.read(cx);
        let font = Font {
            fallbacks: Some(font_fallbacks(&view.config, cx)),
            ..font(view.config.font_family.clone())
        };
        let font_size = px(view.font_size);
        let selection = (
            view.config
                .selection_background
                .unwrap_or(Rgb(0x5a, 0x3a, 0x2c)),
            view.config.selection_foreground,
        );
        let cursor_text = view.config.cursor_text;
        let shine = view.shine.and_then(|(at, m)| {
            let elapsed = at.elapsed();
            (elapsed < m.duration).then(|| {
                window.request_animation_frame();
                m.progress(elapsed)
            })
        });
        let link = view.link.as_ref().map(|l| (l.y, l.x.clone()));
        let ts = window.text_system();
        let font_id = ts.resolve_font(&font);
        let cell_w = ts
            .advance(font_id, font_size, 'm')
            .map(|s| s.width)
            .unwrap_or(px(8.));
        let cell = size(cell_w, (font_size * LINE_HEIGHT).round());
        let cols = ((f32::from(bounds.size.width) - PADDING * 2.) / f32::from(cell.width))
            .floor()
            .max(2.) as u16;
        let rows = ((f32::from(bounds.size.height) - PADDING * 2.) / f32::from(cell.height))
            .floor()
            .max(1.) as u16;
        let focused = self.view.read(cx).focus.is_focused(window);
        let (frame, marked, images, image_scale) = self.view.update(cx, |v, cx| {
            v.bounds = bounds;
            v.cell = cell;
            v.scale = v.pixel_scale.unwrap_or_else(|| window.scale_factor());
            v.window = Some(window.window_handle());
            // The pane's room is the Mac's claim; a phone that owns the
            // size gets its own (size_owner.rs).
            v.layout_grid = (cols, rows);
            let (cols, rows) = v.sizing.size().unwrap_or((cols, rows));
            v.resize(cols, rows);
            v.animate(cx);
            let frame = v.frame().clone();
            for texture in v.stale_images.drain(..) {
                let _ = window.drop_image(texture);
            }
            let images = frame
                .images
                .iter()
                .filter_map(|im| Some((*im, v.images.get(&(im.generation, im.src))?.clone())))
                .collect::<Vec<_>>();
            let image_scale = (
                f32::from(cell.width) / v.cell_px.0 as f32,
                f32::from(cell.height) / v.cell_px.1 as f32,
            );
            if let Some(c) = frame.cursor {
                let origin = bounds.origin + point(px(PADDING), px(PADDING));
                v.ime_cursor = Bounds::new(
                    point(
                        origin.x + cell.width * c.x as f32,
                        origin.y + cell.height * c.y as f32,
                    ),
                    cell,
                );
            }
            (frame, v.marked.clone(), images, image_scale)
        });
        Prepaint {
            marked,
            frame,
            images,
            image_scale,
            cell,
            font,
            font_size,
            focused,
            selection,
            cursor_text,
            link,
            shine,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        p: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Prepaint {
            marked,
            frame,
            images,
            image_scale,
            cell,
            font,
            font_size,
            focused,
            selection,
            cursor_text,
            link,
            shine,
        } = p;
        let focus = self.view.read(cx).focus.clone();
        window.handle_input(&focus, TerminalInput(self.view.clone()), cx);
        let font_size = *font_size;
        let origin = bounds.origin + point(px(PADDING), px(PADDING));
        let default_fg = frame.foreground;
        let default_bg = frame.background;
        let (selection_bg, selection_fg) = *selection;

        let paint_images = |layers: &[ImageLayer], window: &mut Window| {
            for (im, texture) in images.iter().filter(|(im, _)| layers.contains(&im.layer)) {
                let (sx, sy) = *image_scale;
                let b = Bounds::new(
                    point(
                        origin.x + cell.width * im.col as f32 + px(im.offset.0 as f32 * sx),
                        origin.y + cell.height * im.row as f32 + px(im.offset.1 as f32 * sy),
                    ),
                    size(px(im.size.0 as f32 * sx), px(im.size.1 as f32 * sy)),
                );
                let _ = window.paint_image(b, Corners::default(), texture.clone(), 0, false);
            }
        };

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.paint_quad(fill(bounds, rgb_to_hsla(default_bg)));
            paint_images(&[ImageLayer::BelowBackground], window);

            // Two passes: all cell backgrounds, then images meant to sit
            // between backgrounds and text, then all text.
            for text_pass in [false, true] {
                if text_pass {
                    paint_images(&[ImageLayer::BelowText], window);
                    if let Some(t) = *shine {
                        paint_shine(&frame.rows, origin, *cell, t, window);
                    }
                }
                for (y, row) in frame.rows.iter().enumerate() {
                    let row_y = origin.y + cell.height * y as f32;
                    // Some(selected) for cells inside a find-bar match.
                    let mut hits = vec![None; row.len()];
                    for m in frame.matches.iter().filter(|m| m.y as usize == y) {
                        for h in hits
                            .iter_mut()
                            .take(m.x.end as usize)
                            .skip(m.x.start as usize)
                        {
                            *h = Some(m.selected);
                        }
                    }
                    let colors = |x: usize, c: &ghostty::Cell| {
                        let (mut fg, mut bg) = (c.fg.unwrap_or(default_fg), c.bg);
                        if c.inverse {
                            (fg, bg) = (bg.unwrap_or(default_bg), Some(fg));
                        }
                        if let Some(selected) = hits[x] {
                            bg = Some(if selected {
                                MATCH_SELECTED_BG
                            } else {
                                MATCH_BG
                            });
                            fg = MATCH_FG;
                        }
                        if c.selected {
                            bg = Some(selection_bg);
                            fg = selection_fg.unwrap_or(fg);
                        }
                        (fg, bg)
                    };

                    // Backgrounds: merge runs of equal colour into one quad.
                    let mut x = 0;
                    while !text_pass && x < row.len() {
                        let (_, bg) = colors(x, &row[x]);
                        let start = x;
                        while x < row.len() && colors(x, &row[x]).1 == bg {
                            x += 1;
                        }
                        if let Some(bg) = bg {
                            let b = Bounds::new(
                                point(origin.x + cell.width * start as f32, row_y),
                                size(cell.width * (x - start) as f32, cell.height),
                            );
                            window.paint_quad(fill(b, rgb_to_hsla(bg)));
                        }
                    }
                    if !text_pass {
                        continue;
                    }

                    // Text: one shaped line per chunk, each glyph snapped onto the
                    // cell grid (fallback fonts have other advances, e.g. ⎿ or ⏺).
                    // Snapping goes by glyph index, so wide cells and multi-codepoint
                    // cells get their own chunk.
                    let mut text = String::new();
                    let mut runs: Vec<TextRun> = Vec::new();
                    let mut chunk_col = 0usize;
                    // `span` is set for a cell shaped alone: its glyphs are centred
                    // across that many columns as a whole.
                    let flush = |text: &mut String,
                                 runs: &mut Vec<TextRun>,
                                 col: usize,
                                 span: Option<usize>,
                                 window: &mut Window,
                                 cx: &mut App| {
                        if text.trim().is_empty() {
                            text.clear();
                            runs.clear();
                            return;
                        }
                        let mut line = window.text_system().shape_line(
                            SharedString::from(std::mem::take(text)),
                            font_size,
                            runs,
                            None,
                        );
                        runs.clear();
                        *line = std::sync::Arc::new(snap_to_grid(&line, cell.width, span));
                        let _ = line.paint(
                            point(origin.x + cell.width * col as f32, row_y),
                            cell.height,
                            window,
                            cx,
                        );
                    };
                    for (x, c) in row.iter().enumerate() {
                        if c.spacer {
                            continue;
                        }
                        // Box drawing and blocks are drawn, not shaped, so they
                        // fill the cell and join up with their neighbours.
                        if let Some(ch) = sprite_char(c) {
                            flush(&mut text, &mut runs, chunk_col, None, window, cx);
                            chunk_col = x + 1;
                            let (fg, bg) = colors(x, c);
                            let mut color = rgb_to_hsla(fg);
                            if c.faint {
                                color.a *= 0.6;
                            }
                            let b =
                                Bounds::new(point(origin.x + cell.width * x as f32, row_y), *cell);
                            sprite::paint(
                                ch,
                                b,
                                font_size,
                                color,
                                rgb_to_hsla(bg.unwrap_or(default_bg)),
                                window,
                            );
                            continue;
                        }
                        let alone = c.wide || c.text.chars().nth(1).is_some();
                        if alone {
                            flush(&mut text, &mut runs, chunk_col, None, window, cx);
                            chunk_col = x;
                        }
                        let glyph: &str = if c.text.is_empty() || c.invisible {
                            " "
                        } else {
                            &c.text
                        };
                        let (fg, _) = colors(x, c);
                        let mut color = rgb_to_hsla(fg);
                        if c.faint {
                            color.a *= 0.6;
                        }
                        let mut f = font.clone();
                        if c.bold {
                            f.weight = FontWeight::BOLD;
                        }
                        if c.italic {
                            f.style = FontStyle::Italic;
                        }
                        let run = TextRun {
                            len: glyph.len(),
                            font: f,
                            color,
                            background_color: None,
                            underline: (c.underline
                                || link.as_ref().is_some_and(|(ly, lx)| {
                                    *ly as usize == y && lx.contains(&(x as u16))
                                }))
                            .then(|| UnderlineStyle {
                                thickness: px(1.),
                                color: Some(color),
                                wavy: false,
                            }),
                            strikethrough: c.strikethrough.then(|| StrikethroughStyle {
                                thickness: px(1.),
                                color: Some(color),
                            }),
                        };
                        match runs.last_mut() {
                            Some(last)
                                if last.font == run.font
                                    && last.color == run.color
                                    && last.underline == run.underline
                                    && last.strikethrough == run.strikethrough =>
                            {
                                last.len += run.len
                            }
                            _ => runs.push(run),
                        }
                        text.push_str(glyph);
                        if alone {
                            let span = if c.wide { 2 } else { 1 };
                            flush(&mut text, &mut runs, chunk_col, Some(span), window, cx);
                            chunk_col = x + span;
                        }
                    }
                    flush(&mut text, &mut runs, chunk_col, None, window, cx);
                }
            }
            paint_images(&[ImageLayer::AboveText], window);

            if let Some(cur) = frame.cursor {
                let color = rgb_to_hsla(frame.cursor_color.unwrap_or(default_fg));
                let pos = point(
                    origin.x + cell.width * cur.x as f32,
                    origin.y + cell.height * cur.y as f32,
                );
                let wide = frame
                    .rows
                    .get(cur.y as usize)
                    .and_then(|r| r.get(cur.x as usize))
                    .is_some_and(|c| c.wide);
                let w = if wide { cell.width * 2. } else { cell.width };
                let full = Bounds::new(pos, size(w, cell.height));
                let style = if *focused {
                    cur.style
                } else {
                    Caret::BlockHollow
                };
                match style {
                    Caret::Block => {
                        window.paint_quad(fill(full, color));
                        let under = frame
                            .rows
                            .get(cur.y as usize)
                            .and_then(|r| r.get(cur.x as usize));
                        if let Some(ch) = under.and_then(sprite_char) {
                            sprite::paint(
                                ch,
                                full,
                                font_size,
                                rgb_to_hsla(cursor_text.unwrap_or(default_bg)),
                                color,
                                window,
                            );
                        } else if let Some(c) = under.filter(|c| !c.text.is_empty()) {
                            let run = TextRun {
                                len: c.text.len(),
                                font: font.clone(),
                                color: rgb_to_hsla(cursor_text.unwrap_or(default_bg)),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let line = window.text_system().shape_line(
                                c.text.to_string().into(),
                                font_size,
                                &[run],
                                None,
                            );
                            let _ = line.paint(pos, cell.height, window, cx);
                        }
                    }
                    Caret::BlockHollow => {
                        window.paint_quad(outline(full, color, BorderStyle::Solid))
                    }
                    Caret::Bar => {
                        window.paint_quad(fill(Bounds::new(pos, size(px(2.), cell.height)), color))
                    }
                    Caret::Underline => window.paint_quad(fill(
                        Bounds::new(point(pos.x, pos.y + cell.height - px(2.)), size(w, px(2.))),
                        color,
                    )),
                }
                // IME preedit, underlined, over the cursor.
                if let Some(m) = marked.as_ref().filter(|m| !m.is_empty()) {
                    let fg = rgb_to_hsla(default_fg);
                    let underline = Some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(fg),
                        wavy: false,
                    });
                    let run = TextRun {
                        len: m.len(),
                        font: font.clone(),
                        color: fg,
                        background_color: None,
                        underline,
                        strikethrough: None,
                    };
                    let line =
                        window
                            .text_system()
                            .shape_line(m.clone().into(), font_size, &[run], None);
                    window.paint_quad(fill(
                        Bounds::new(pos, size(line.width.max(cell.width), cell.height)),
                        rgb_to_hsla(default_bg),
                    ));
                    let _ = line.paint(pos, cell.height, window, cx);
                }
            }
        });
    }
}

/// The encoder's geometry and a pointer position (relative to the element)
/// in it. The encoder takes whole-pixel cells, as the PTY's pixel size does,
/// but real cells are fractional (7.8 px), so a truncated width drifts a
/// column every few dozen. Scale the position into a grid of whole-pixel
/// cells instead, so it lands in the same cell it does on screen.
fn render_image(p: ImagePixels) -> Arc<RenderImage> {
    let buf = image::RgbaImage::from_raw(p.width, p.height, p.bgra).expect("w*h*4 bytes");
    Arc::new(RenderImage::new(vec![image::Frame::new(buf)]))
}

/// The pointer in the device-pixel grid the program was told about
/// (`cell_px`), so SGR-pixel reports (mode 1016) match its image coordinates.
fn mouse_space(
    local: Point<Pixels>,
    cell: Size<Pixels>,
    (cw, ch): (u32, u32),
    scale: f32,
    (cols, rows): (u16, u16),
) -> (MouseGeometry, (f32, f32)) {
    let (cw, ch) = (cw.max(1), ch.max(1));
    let pad = (PADDING * scale).round() as u32;
    let geometry = MouseGeometry {
        width: cols as u32 * cw + pad * 2,
        height: rows as u32 * ch + pad * 2,
        cell_width: cw,
        cell_height: ch,
        padding: pad,
    };
    let scale = |v: Pixels, real: Pixels, whole: u32| {
        (f32::from(v) - PADDING) * whole as f32 / f32::from(real) + pad as f32
    };
    (
        geometry,
        (
            scale(local.x, cell.width, cw),
            scale(local.y, cell.height, ch),
        ),
    )
}

/// The character of a visible cell drawn by `sprite` rather than the font.
/// Puts glyph `i` exactly at column `i`, centred in it when its own advance
/// differs from the cell's. GPUI's `force_width` only moves glyphs that are
/// more than a pixel off, so a fallback glyph left the rest of its chunk a
/// fraction of a pixel out, and Claude Code's spinner, cycling through
/// glyphs of different widths, made the text after it shuffle sideways.
/// With `span`, the line is one cell of that many columns instead, and is
/// centred in it as a whole.
fn snap_to_grid(layout: &LineLayout, cell_w: Pixels, span: Option<usize>) -> LineLayout {
    let shaped: Vec<Pixels> = layout
        .runs
        .iter()
        .flat_map(|r| r.glyphs.iter().map(|g| g.position.x))
        .collect();
    let (xs, width) = match span {
        Some(span) => {
            let dx = (cell_w * span as f32 - layout.width) / 2.;
            (
                shaped.iter().map(|&x| x + dx).collect(),
                cell_w * span as f32,
            )
        }
        None => (
            grid_xs(&shaped, layout.width, cell_w),
            cell_w * shaped.len() as f32,
        ),
    };
    let mut xs = xs.into_iter();
    let runs = layout
        .runs
        .iter()
        .map(|r| ShapedRun {
            font_id: r.font_id,
            glyphs: r
                .glyphs
                .iter()
                .map(|g| ShapedGlyph {
                    position: point(xs.next().unwrap(), g.position.y),
                    ..g.clone()
                })
                .collect(),
        })
        .collect();
    LineLayout {
        runs,
        width,
        ..*layout
    }
}

/// Where glyphs shaped at `xs` (in a line `width` wide) go on the grid: glyph
/// `i` in column `i`, centred by its own advance.
fn grid_xs(xs: &[Pixels], width: Pixels, cell_w: Pixels) -> Vec<Pixels> {
    xs.iter()
        .enumerate()
        .map(|(i, &x)| {
            let advance = xs.get(i + 1).copied().unwrap_or(width) - x;
            cell_w * i as f32 + (cell_w - advance) / 2.
        })
        .collect()
}

fn sprite_char(c: &ghostty::Cell) -> Option<char> {
    let mut chars = c.text.chars();
    let ch = chars.next()?;
    (chars.next().is_none() && !c.invisible && sprite::covers(ch)).then_some(ch)
}

/// Start the user's login shell at `size` (running `command` if there is
/// one), or take back `attach`, and drain its output into the view on the
/// main thread. With `host`, on that machine's server; with `hold_command`,
/// a `command` is kept running in the server as a shell is. Output and the exit
/// of a shell from an older `generation` (one `respawn` replaced) are
/// dropped. When nothing could be started, the error, for the view to show
/// in place of the shell.
#[allow(clippy::too_many_arguments)]
fn spawn_shell(
    cwd: &str,
    env_in: &[(String, String)],
    command: Option<&str>,
    hold_command: bool,
    size: (u16, u16),
    generation: usize,
    attach: Option<&str>,
    host: Option<&str>,
    token: &str,
    resume: Option<&Restart>,
    cx: &mut Context<TerminalView>,
) -> (anyhow::Result<Opened>, Feed, bool) {
    if let Some(host) = host {
        // The host's own shell and environment: only what describes this
        // terminal goes along. Its socket and CLI are the host's server's
        // (which sets ABROMUX_SOCKET_PATH and ABROMUX_BIN there and hands
        // what comes in to this app), so agent hooks there report to it.
        let mut env: Vec<(String, String)> = [
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("TERM_PROGRAM", "abromux"),
        ]
        .map(|(k, v)| (k.into(), v.into()))
        .into();
        env.extend(
            env_in
                .iter()
                .filter(|(k, _)| {
                    matches!(
                        k.as_str(),
                        "COMPOSE_PROJECT_NAME"
                            | "ABROMUX_SURFACE_ID"
                            | "ABROMUX_WORKSPACE_ID"
                            | "ABROMUX_WORKSPACE_DIR"
                    )
                })
                .cloned(),
        );
        let spec = abromux_term::remote::SpawnSpec {
            command: command.map(String::from),
            cwd: cwd.to_string(),
            env,
        };
        let (feed, wake) = Feed::new();
        let opened = crate::pty::open_remote(host, attach, spec, size, &feed);
        if let Err(e) = &opened {
            eprintln!("abromux: terminal on {host}: {e:#}");
        }
        drain(feed.clone(), wake, generation, cx);
        return (opened, feed, false);
    }
    let shell = abromux_core::paths::user_shell();
    let mut argv = vec![shell, "-l".into()];
    if let Some(c) = command {
        argv.extend(["-c".into(), c.to_string()]);
    }
    let mut vars: Vec<(String, String)> = [
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("TERM_PROGRAM", "abromux"),
    ]
    .map(|(k, v)| (k.into(), v.into()))
    .into();
    vars.extend(env_in.iter().cloned());
    // Its own token, never one this app was given by the terminal it was
    // started from.
    if !token.is_empty() {
        vars.push((program_resume::ENV.into(), token.into()));
    }
    let mut integrated = false;
    if cx
        .try_global::<Config>()
        .is_none_or(|c| c.shell_integration)
    {
        let more = crate::shell::inject(&mut argv, env_in);
        integrated = !more.is_empty();
        vars.extend(more);
    }
    // The command to resume, for the integration to run at the first prompt.
    let resume_file = resume
        .filter(|_| integrated && command.is_none())
        .and_then(|r| {
            crate::shell::resume_file(r)
                .inspect_err(|e| eprintln!("abromux: resume: {e}"))
                .ok()
        });
    if let Some(f) = &resume_file {
        vars.push((
            "ABROMUX_RESUME_FILE".into(),
            f.to_string_lossy().into_owned(),
        ));
    }
    // A terminal running a command (an editor) is made again each launch,
    // so it isn't held, unless it asks to be (a terminal-browser tab, taken
    // back with its page as it was).
    let hold = cx.try_global::<HoldShells>().is_some_and(|h| h.0);
    let persistence = if hold && (command.is_none() || hold_command) {
        cx.try_global::<Settings>()
            .map_or(Persistence::default(), |s| s.persistence)
    } else {
        Persistence::CmuxLike
    };
    let (feed, wake) = Feed::new();
    let opened = crate::pty::open(cwd, &argv, &vars, size, attach, persistence, &feed);
    if let Err(e) = &opened {
        eprintln!("abromux: terminal: {e:#}");
    }
    // The shell that was kept running, or none, won't read it.
    let handed = resume_file.is_some_and(|f| {
        let read = opened.as_ref().is_ok_and(|o| !o.attached);
        if !read {
            let _ = std::fs::remove_file(f);
        }
        read
    });
    drain(feed.clone(), wake, generation, cx);
    (opened, feed, handed)
}

/// A new shell's OSC 7577 token. None (empty) for one on another machine,
/// whose processes this app can't check, or when abromux runs as root,
/// which the spec says shouldn't take reports.
fn resume_token(host: Option<&str>) -> String {
    if host.is_some() || abromux_platform::process::uid() == 0 {
        return String::new();
    }
    program_resume::new_token()
}

/// What to know of a process reporting to a terminal whose shell is
/// `shell`: only this user's, from the shell or below it. `agent` is the
/// pid of the terminal's coding agent, to note one running under it.
fn reporter(pid: u32, shell: u32, agent: Option<u32>) -> Option<program_resume::Checked> {
    use abromux_platform::process;
    let me = process::info(pid)?;
    if me.uid != process::uid() {
        return None;
    }
    let (mut at, mut info, mut depth, mut under_agent) = (pid, me, 0, false);
    while at != shell {
        if depth >= 64 || info.parent <= 1 {
            return None;
        }
        depth += 1;
        at = info.parent;
        under_agent |= agent == Some(at) && at != shell;
        info = process::info(at)?;
    }
    Some(program_resume::Checked {
        started: Some(me.started),
        depth,
        cwd: process::cwd(pid),
        under_agent,
    })
}

/// The record's owner is still the process that reported (not gone, and
/// its pid not taken by another).
fn owner_alive(o: &program_resume::Owner) -> bool {
    abromux_platform::process::info(o.pid).is_some_and(|i| o.started.is_none_or(|s| s == i.started))
}

/// Whether this run may hold shells past quitting (`settings.persistence`).
/// Held shells are for taking back next launch, so the app says yes only
/// when it will restore a session: not with ABROMUX_NO_RESTORE, in demos
/// or in scripted tests, where they'd only be left running unseen. Unset,
/// nothing is held.
pub struct HoldShells(pub bool);

impl Global for HoldShells {}

/// Why a terminal has no shell, in red, as its screen shows it.
fn open_failed_text(e: &anyhow::Error) -> Vec<u8> {
    format!("\x1b[31mabromux: {e:#}\x1b[0m\r\n").into_bytes()
}

/// Take the program's output on the main thread, all that's queued at once,
/// so a flood of output costs one repaint.
fn drain(
    feed: Feed,
    mut wake: mpsc::Receiver<()>,
    generation: usize,
    cx: &mut Context<TerminalView>,
) {
    cx.spawn(async move |this, cx| {
        loop {
            let woke = wake.next().await.is_some();
            let q = feed.take();
            if !q.bytes.is_empty() || q.reset.is_some() || !feed.installed() {
                let live = this.update(cx, |this, cx| {
                    let live = this.generation == generation;
                    if live {
                        if let Some(snap) = &q.reset {
                            this.load_snapshot(snap, cx);
                        }
                        // Read before there was a parser (or since a reset
                        // took it away): in order, ahead of what it parses.
                        lock(&this.term).write(&q.unparsed);
                        // From here on the reader parses: after what the
                        // view put in first (a backlog, restored scrollback).
                        if !feed.installed() {
                            let term = this.term.clone();
                            feed.install(Box::new(move |bytes| lock(&term).write(bytes)));
                        }
                        this.process(&q.bytes, cx);
                    }
                    live
                });
                if !matches!(live, Ok(true)) {
                    return;
                }
            }
            if q.closed || !woke {
                let _ = this.update(cx, |this, cx| {
                    if this.generation == generation && !this.frozen {
                        this.exit_code = this.pty.exit_status();
                        cx.emit(TerminalEvent::Exited)
                    }
                });
                return;
            }
        }
    })
    .detach();
}

/// A view's terminal, shared with the thread that parses its output.
type SharedTerm = Arc<std::sync::Mutex<ghostty::Terminal>>;

fn lock(term: &SharedTerm) -> std::sync::MutexGuard<'_, ghostty::Terminal> {
    term.lock().unwrap_or_else(|e| e.into_inner())
}

/// A libghostty-vt terminal with the config's colors and cursor.
fn new_term(cols: u16, rows: u16, config: &Config) -> ghostty::Terminal {
    let term = ghostty::Terminal::new(cols, rows, crate::theme::is_dark())
        .expect("libghostty-vt terminal");
    configure(term, config)
}

/// The theme's and the config's colors on a terminal.
fn set_colors(term: &ghostty::Terminal, config: &Config) {
    term.apply_theme(crate::theme::is_dark());
    term.set_colors(
        config.foreground,
        config.background,
        config.cursor_color,
        &config.palette,
    );
}

/// The config's colors and cursor on a new or restored terminal.
fn configure(mut term: ghostty::Terminal, config: &Config) -> ghostty::Terminal {
    term.set_clipboard_write(config.clipboard_write);
    set_colors(&term, config);
    // DECSCUSR as the starting cursor; programs can still change it.
    match config.cursor_style {
        Some(ConfigCursor::Block) => term.write(b"\x1b[2 q"),
        Some(ConfigCursor::Underline) => term.write(b"\x1b[4 q"),
        Some(ConfigCursor::Bar) => term.write(b"\x1b[6 q"),
        _ => {}
    }
    term
}

/// A path as a shell word: Ghostty's backslash escapes for the characters
/// shells treat specially. Control characters (a newline in a file name)
/// become `?`, which globs back to the same file instead of running it.
fn shell_escape(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_control() {
            out.push('?');
            continue;
        }
        if " \t\\'\"`!#$&;|*?()[]{}<>~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn mods(m: Modifiers) -> ffi::GhosttyMods {
    ((m.shift as u16) * ffi::GHOSTTY_MODS_SHIFT as u16)
        | ((m.control as u16) * ffi::GHOSTTY_MODS_CTRL as u16)
        | ((m.alt as u16) * ffi::GHOSTTY_MODS_ALT as u16)
        | ((m.platform as u16) * ffi::GHOSTTY_MODS_SUPER as u16)
}

fn button_code(b: MouseButton) -> Option<u8> {
    match b {
        MouseButton::Left => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Middle => Some(3),
        _ => None,
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// macOS text input for a terminal: committed text goes to the PTY, marked
/// (composing) text is drawn at the cursor until the IME commits it.
/// Implemented directly rather than via `ElementInputHandler` so press-and-hold
/// can be turned off: held keys repeat instead of opening the accent menu.
struct TerminalInput(Entity<TerminalView>);

impl InputHandler for TerminalInput {
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        let end = self.0.read(cx).marked.as_deref().map_or(0, utf16_len);
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, _: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.0.read(cx).marked.as_deref().map(|m| 0..utf16_len(m))
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        let marked: Vec<u16> = self.0.read(cx).marked.as_deref()?.encode_utf16().collect();
        let range = range.start.min(marked.len())..range.end.min(marked.len());
        *adjusted = Some(range.clone());
        Some(String::from_utf16_lossy(&marked[range]))
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut App,
    ) {
        self.0.update(cx, |t, cx| {
            t.marked = None;
            if t.pending_paste.is_none() {
                t.input(text.as_bytes(), cx);
            }
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) {
        self.0.update(cx, |t, cx| {
            t.marked = (!text.is_empty()).then(|| text.to_string());
            cx.notify();
        });
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut App) {
        self.0.update(cx, |t, cx| {
            t.marked = None;
            cx.notify();
        });
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        Some(self.0.read(cx).ime_cursor)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }

    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }
}

pub fn rgb_to_hsla(c: Rgb) -> Hsla {
    Rgba {
        r: c.0 as f32 / 255.,
        g: c.1 as f32 / 255.,
        b: c.2 as f32 / 255.,
        a: 1.,
    }
    .into()
}

/// Map a gpui key name to a libghostty physical key + unshifted codepoint.
fn map_key(key: &str) -> Option<(ffi::GhosttyKey, u32)> {
    use ffi::*;
    let named = match key {
        "enter" => GHOSTTY_KEY_ENTER,
        "tab" => GHOSTTY_KEY_TAB,
        "backspace" => GHOSTTY_KEY_BACKSPACE,
        "escape" => GHOSTTY_KEY_ESCAPE,
        "space" => return Some((GHOSTTY_KEY_SPACE, ' ' as u32)),
        "up" => GHOSTTY_KEY_ARROW_UP,
        "down" => GHOSTTY_KEY_ARROW_DOWN,
        "left" => GHOSTTY_KEY_ARROW_LEFT,
        "right" => GHOSTTY_KEY_ARROW_RIGHT,
        "home" => GHOSTTY_KEY_HOME,
        "end" => GHOSTTY_KEY_END,
        "pageup" => GHOSTTY_KEY_PAGE_UP,
        "pagedown" => GHOSTTY_KEY_PAGE_DOWN,
        "delete" => GHOSTTY_KEY_DELETE,
        "insert" => GHOSTTY_KEY_INSERT,
        k if k.len() > 1
            && k.starts_with('f')
            && k[1..].parse::<u32>().is_ok_and(|n| (1..=12).contains(&n)) =>
        {
            GHOSTTY_KEY_F1 + (k[1..].parse::<u32>().unwrap() - 1) as GhosttyKey
        }
        _ => {
            let mut chars = key.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            let k = match ch {
                'a'..='z' => GHOSTTY_KEY_A + (ch as u32 - 'a' as u32) as GhosttyKey,
                '0'..='9' => GHOSTTY_KEY_DIGIT_0 + (ch as u32 - '0' as u32) as GhosttyKey,
                '`' => GHOSTTY_KEY_BACKQUOTE,
                '\\' => GHOSTTY_KEY_BACKSLASH,
                '[' => GHOSTTY_KEY_BRACKET_LEFT,
                ']' => GHOSTTY_KEY_BRACKET_RIGHT,
                ',' => GHOSTTY_KEY_COMMA,
                '=' => GHOSTTY_KEY_EQUAL,
                '-' => GHOSTTY_KEY_MINUS,
                '.' => GHOSTTY_KEY_PERIOD,
                '\'' => GHOSTTY_KEY_QUOTE,
                ';' => GHOSTTY_KEY_SEMICOLON,
                '/' => GHOSTTY_KEY_SLASH,
                _ => GHOSTTY_KEY_UNIDENTIFIED,
            };
            return Some((k, ch as u32));
        }
    };
    Some((named, 0))
}

#[cfg(test)]
mod tests {
    #[test]
    fn dropped_paths_are_shell_words() {
        assert_eq!(super::shell_escape("/tmp/a b/c.txt"), "/tmp/a\\ b/c.txt");
        assert_eq!(
            super::shell_escape("/x/it's (1)$.md"),
            "/x/it\\'s\\ \\(1\\)\\$.md"
        );
        assert_eq!(super::shell_escape("/x/a\nb"), "/x/a?b");
    }

    /// A report is taken from the shell or a process under it, with how
    /// deep it is, and not from one elsewhere.
    #[test]
    fn reporters_are_under_the_shell() {
        // This test stands in for the shell; `sh` runs `sleep` under it.
        let mut child = std::process::Command::new("sh")
            .args(["-c", "sleep 5; true"])
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let me = std::process::id();
        let sh = child.id();
        let sleep = abromux_platform::process::children(sh)[0];
        assert_eq!(super::reporter(me, me, None).unwrap().depth, 0);
        assert_eq!(super::reporter(sh, me, None).unwrap().depth, 1);
        let r = super::reporter(sleep, me, None).unwrap();
        assert!(!r.under_agent);
        // `sh` as the agent: `sleep` runs under it, `sh` itself doesn't.
        assert!(super::reporter(sleep, me, Some(sh)).unwrap().under_agent);
        assert!(!super::reporter(sh, me, Some(sh)).unwrap().under_agent);
        assert_eq!(r.depth, 2);
        let owner = super::program_resume::Owner {
            pid: sleep,
            started: r.started,
        };
        assert!(super::owner_alive(&owner));
        // Not under `sh`'s child, or reused.
        assert!(super::reporter(me, sleep, None).is_none());
        assert!(!super::owner_alive(&super::program_resume::Owner {
            started: r.started.map(|s| s + 1),
            ..owner.clone()
        }));
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::process::Command::new("kill")
            .arg(sleep.to_string())
            .status();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!super::owner_alive(&owner));
    }

    #[test]
    fn mouse_reports_land_in_the_cell_under_the_pointer() {
        use crate::ghostty::{MouseAction, Terminal};
        use gpui::{point, px, size};
        // Cells are 7.9 px wide on screen; truncated to 7 px the encoder
        // used to report column ~170 for a click on column 150.
        let cell = size(px(7.9), px(17.6));
        let mut t = Terminal::new(200, 40, crate::theme::is_dark()).unwrap();
        t.write(b"\x1b[?1000h\x1b[?1006h");
        for (col, row) in [(0u16, 0u16), (150, 30), (199, 39)] {
            let at = point(
                px(super::PADDING + 7.9 * (col as f32 + 0.9)),
                px(super::PADDING + 17.6 * (row as f32 + 0.9)),
            );
            let (g, pos) = super::mouse_space(at, cell, (8, 18), 1., (200, 40));
            let got = t.encode_mouse(MouseAction::Press, Some(1), 0, pos, false, g);
            assert_eq!(
                got,
                format!("\x1b[<0;{};{}M", col + 1, row + 1).into_bytes()
            );
        }
    }

    #[test]
    fn pixel_mouse_reports_use_the_device_pixels_the_program_was_told() {
        use crate::ghostty::{MouseAction, Terminal};
        use gpui::{point, px, size};
        // On a 2x screen 7.9x17.6 pt cells are 16x35 px to the program
        // (terminal-browser draws its page in those pixels).
        let cell = size(px(7.9), px(17.6));
        let mut t = Terminal::new(200, 40, crate::theme::is_dark()).unwrap();
        t.write(b"\x1b[?1003h\x1b[?1016h");
        let at = point(
            px(super::PADDING + 7.9 * 100.),
            px(super::PADDING + 17.6 * 20.),
        );
        let (g, pos) = super::mouse_space(at, cell, (16, 35), 2., (200, 40));
        let got = t.encode_mouse(MouseAction::Motion, None, 0, pos, false, g);
        assert_eq!(got, b"\x1b[<35;1600;700M");
    }

    #[test]
    fn nerd_fonts_come_symbols_and_mono_first() {
        let names = [
            "Menlo",
            "JetBrainsMono Nerd Font",
            "JetBrainsMono Nerd Font Mono",
            "Symbols Nerd Font",
            "Symbols Nerd Font Mono",
            ".Hidden Nerd Font",
        ];
        assert_eq!(
            super::nerd_fonts(names.iter().map(|s| s.to_string()).collect()),
            [
                "Symbols Nerd Font Mono",
                "Symbols Nerd Font",
                "JetBrainsMono Nerd Font Mono",
                "JetBrainsMono Nerd Font"
            ]
        );
    }

    #[test]
    fn glyphs_after_a_fallback_glyph_sit_exactly_on_the_grid() {
        use gpui::px;
        // A spinner glyph 8.6 px wide in 7.8 px cells: the text after it is
        // 0.8 px out, under the 1 px GPUI's force_width would correct.
        let got = super::grid_xs(&[px(0.), px(8.6), px(16.4)], px(24.2), px(7.8));
        let got: Vec<f32> = got
            .into_iter()
            .map(|x| (f32::from(x) * 100.).round() / 100.)
            .collect();
        assert_eq!(got, [-0.4, 7.8, 15.6]);
    }
}

/// A soft band of light sweeping left to right across the selected cells,
/// `t` of the way, slanted so lower rows trail. Painted over the selection
/// background, under the text.
fn paint_shine(
    rows: &[Vec<ghostty::Cell>],
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    t: f32,
    window: &mut Window,
) {
    // Each run of selected cells: (row, first column, end column).
    let mut runs = vec![];
    for (y, row) in rows.iter().enumerate() {
        let mut x = 0;
        while x < row.len() {
            if !row[x].selected {
                x += 1;
                continue;
            }
            let start = x;
            while x < row.len() && row[x].selected {
                x += 1;
            }
            runs.push((y, start, x));
        }
    }
    let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
        return;
    };
    let (cw, ch) = (f32::from(cell.width), f32::from(cell.height));
    let left = runs.iter().map(|r| r.1).min().unwrap_or(0) as f32 * cw;
    let right = runs.iter().map(|r| r.2).max().unwrap_or(0) as f32 * cw;
    let band = (cw * 8.).max(64.);
    let slant = 0.5 * ch;
    let travel = right - left + band * 2. + slant * (last.0 - first.0) as f32;
    let light = hsla(0., 0., 1., 0.4);
    let clear = hsla(0., 0., 1., 0.);
    for &(y, a, b) in &runs {
        let center = left - band + travel * t - slant * (y - first.0) as f32;
        let row_y = origin.y + cell.height * y as f32;
        let mask = Bounds::new(
            point(origin.x + cell.width * a as f32, row_y),
            size(cell.width * (b - a) as f32, cell.height),
        );
        let half = |from: f32| {
            Bounds::new(
                point(origin.x + px(from), row_y),
                size(px(band / 2.), cell.height),
            )
        };
        window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
            window.paint_quad(fill(
                half(center - band / 2.),
                linear_gradient(
                    90.,
                    linear_color_stop(clear, 0.),
                    linear_color_stop(light, 1.),
                ),
            ));
            window.paint_quad(fill(
                half(center),
                linear_gradient(
                    90.,
                    linear_color_stop(light, 0.),
                    linear_color_stop(clear, 1.),
                ),
            ));
        });
    }
}

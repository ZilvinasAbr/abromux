mod about;
mod actions;
mod activity;
mod alert;
mod api;
mod appearance;
mod attention;
mod bench;
mod browser;
mod channel;
mod claude_chat;
mod cli_app;
mod config;
mod control_link;
mod crash;
mod csd;
mod debug;
mod editor;
mod events;
mod find_bar;
mod float_tab;
mod folder;
mod forward;
mod frame_skip;
mod gitlab;
mod icon;
mod ipc;
mod jira;
mod keymap;
mod keys;
mod link;
mod lua;
mod markdown;
mod menu;
mod motion;
mod naming;
mod notification;
mod palette;
mod pins;
mod placement;
mod plugins;
mod quit;
mod remote;
mod server;
mod server_status;
mod servers;
mod session;
mod settings;
mod settings_window;
mod shell;
mod sidebar;
mod size_owner;
mod sprite;
mod startup_trace;
mod status;
mod stream;
mod tabs;
mod task_launcher;
mod terminal;
mod terminal_browser;
mod terminal_browser_panes;
mod theme;
mod titlebar;
mod update;
mod update_view;
mod vscode;
mod workspace;
mod worktree;

use abromux_browser::{
    auto as browser_auto, downloads, find as browser_find, history as browser_history,
};
use abromux_core::{agent, notify_hook, osc99, paths, program_resume, program_status};
use abromux_term::{ghostty, hold, pty};
use browser::{BrowserEvent, BrowserView};
use futures::StreamExt;
use gpui::{prelude::*, *};
use gpui_component::{
    Root, WindowExt,
    input::{Input, InputEvent, InputState, SelectAll},
    notification::Notification,
};
use paths::tilde;
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};
use terminal::{TerminalEvent, TerminalView};
use theme::*;
use workspace::{Dir, Head, Node, Pane, Surface, TabDrop, Workspace};

actions!(
    abromux,
    [
        About,
        OpenSettings,
        OpenConfig,
        OpenInitLua,
        Quit,
        NewWorkspace,
        NewWorktreeWorkspace,
        NewFolderWorkspace,
        CleanUpWorkspaceFolder,
        StartTask,
        LinkJiraTicket,
        LinkMergeRequest,
        CloseWorkspace,
        RenameWorkspace,
        NextWorkspace,
        PrevWorkspace,
        NewTerminal,
        NewBrowser,
        NewClaudeChat,
        ToggleClaudeView,
        SplitRight,
        SplitDown,
        CloseTab,
        CloseAndUnpinTab,
        MoveTabToNewWorkspace,
        TogglePaneLayout,
        NextTab,
        PrevTab,
        ToggleSidebar,
        FocusAddressBar,
        Ws1,
        Ws2,
        Ws3,
        Ws4,
        Ws5,
        Ws6,
        Ws7,
        Ws8,
        Ws9,
        Tab1,
        Tab2,
        Tab3,
        Tab4,
        Tab5,
        Tab6,
        Tab7,
        Tab8,
        Tab9,
        Link1,
        Link2,
        Link3,
        Link4,
        Link5,
        Link6,
        Link7,
        Link8,
        Link9,
        TrackTab,
        OpenAllLinks,
        FocusLeft,
        FocusRight,
        FocusUp,
        FocusDown,
        ResizeLeft,
        ResizeRight,
        ResizeUp,
        ResizeDown,
        FlashPane,
        ToggleZoom,
        ToggleActivity,
        JumpToUnread,
        OpenAttention,
        ToggleUnread,
        ToggleWorkspaceUnread,
        MarkOldestUnreadAndJumpNext,
        CommandPalette,
        WorkspaceSwitcher,
        RenameTab,
        ReloadConfig,
        PersistenceCmuxLike,
        PersistenceAbromux,
        LastPane,
        NavigateBack,
        NavigateForward,
        SwapLeft,
        SwapRight,
        SwapUp,
        SwapDown,
        EditDescription,
        MoveWorkspaceUp,
        MoveWorkspaceDown,
        NewGroup,
        GroupByFolder,
        GroupByServer,
        Ungroup,
        ToggleGroup,
        CollapseAllGroups,
        ExpandAllGroups,
        ReopenSession,
        GoToMergeRequest,
        RefreshMergeRequests,
        ReviewChanges,
        ReviewInHunk,
        OpenInEditor
    ]
);

/// New browsers open blank, with the address bar focused.
const DEFAULT_URL: &str = "";
/// How long a lone ⌘ or ⌃ must be held before shortcut hints show (cmux's value).
const HINT_DELAY: Duration = Duration::from_millis(300);
/// Sidebar width: default and the range its edge can be dragged within.
const SIDEBAR_WIDTH: f32 = abromux_core::session::SIDEBAR_WIDTH;
/// Room for the traffic lights and all the titlebar's buttons.
const SIDEBAR_MIN: f32 = 216.;
const SIDEBAR_MAX: f32 = 480.;
/// Height of the titlebar row the traffic lights sit in.
const TITLEBAR_H: f32 = 38.;
/// The prefs key of "Don't ask again" when closing a tab or workspace
/// running Claude Code.
const SKIP_CLOSE_CLAUDE_KEY: &str = "AbroMuxSkipCloseClaudeWarning";
const TABBAR_H: f32 = 30.;
/// How wide the area is that grabs a pane divider (drawn 1px wide).
const DIVIDER_GRAB: f32 = 9.;
/// The macOS window's corner radius (`-[NSWindow _cornerRadius]` on macOS 26).
const WINDOW_RADIUS: f32 = 16.;
/// How close to the pane area's outer edge a dragged tab splits the whole
/// workspace instead of one pane.
const DROP_EDGE: f32 = 32.;

/// Which shortcut hints are showing: ⌘ numbers workspaces, ⌃ numbers the
/// focused pane's tabs.
#[derive(Clone, Copy, PartialEq)]
enum Hints {
    Command,
    Control,
    /// ⌥⌘: the selected workspace's links (`links.rs`).
    Links,
}

pub(crate) struct Assets;

impl Assets {
    pub(crate) fn embedded(path: &str) -> Option<&'static [u8]> {
        macro_rules! embed {
            ($($name:literal),*) => {
                match path {
                    $(concat!("icons/", $name, ".svg") => Some(include_bytes!(concat!("../assets/icons/", $name, ".svg")).as_slice()),)*
                    _ => None,
                }
            };
        }
        embed!(
            "server",
            "smartphone",
            "terminal",
            "claude",
            "codex",
            "globe",
            "plus",
            "close",
            "x",
            "split-right",
            "split-down",
            "chevron-left",
            "chevron-right",
            "chevron-down",
            "chevron-up",
            "chevrons-down-up",
            "chevrons-up-down",
            "rotate-cw",
            "panel-left",
            "bell",
            "eye",
            "git-branch",
            "corner-down-right",
            "git-pull-request",
            "gitlab",
            "jira",
            "folder",
            "folder-open",
            "folder-plus",
            "search",
            "circle-x",
            "pencil",
            "maximize-2",
            "lock",
            "bot",
            // The Settings window.
            "minus",
            "undo-2",
            "keyboard",
            "sliders-horizontal",
            "palette",
            // gpui-component's menus mark checked items with it.
            "check",
            // The update pill.
            "download",
            "info",
            "triangle-alert",
            "power",
            // Markdown tabs.
            "markdown"
        )
    }
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(Self::embedded(path)
            .or_else(|| plugins::asset(path))
            .map(Cow::Borrowed))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(vec![])
    }
}

/// How a new terminal starts: [`Default`] is a shell in the default folder.
#[derive(Default)]
struct TerminalOpts {
    cwd: Option<String>,
    /// Extra environment for the shell.
    env: Vec<(String, String)>,
    /// Run this instead of a shell session.
    command: Option<String>,
    /// Keep `command` running in the server across a quit, as a shell is
    /// (a terminal-browser tab).
    hold: bool,
    /// Take back a terminal the server kept from the last session: its
    /// surface number and the server's id.
    attach: Option<(usize, String)>,
    /// The server on another machine to start it on (or that `attach` is
    /// on). None: the workspace's, if it has one, else this machine's;
    /// empty: this machine's, whatever the workspace's is.
    host: Option<String>,
    /// A command for a new shell's integration to run at its first prompt
    /// (session restore: `TerminalView::restore`).
    resume: Option<abromux_core::program_resume::Restart>,
}

impl TerminalOpts {
    fn cwd(cwd: Option<String>) -> Self {
        TerminalOpts {
            cwd,
            ..Default::default()
        }
    }
}

struct AbroMux {
    workspaces: Vec<Workspace>,
    active: usize,
    next_id: usize,
    next_ws: usize,
    /// Workspaces another machine's server numbers as one here already is:
    /// (that server's address, its id) → the id here.
    remote_ids: std::collections::HashMap<(String, u64), usize>,
    /// The folder of the workspace whose terminals are being made before
    /// it's in `workspaces` (new or restored), for their env.
    building_home: Option<std::path::PathBuf>,
    /// The same for its `env`.
    building_env: std::collections::BTreeMap<String, String>,
    /// The same for its host (`Workspace::host`).
    building_host: Option<String>,
    next_pane: usize,
    next_surface: usize,
    /// Stable `surface:N` numbers handed out to the control socket.
    surface_refs: HashMap<EntityId, usize>,
    /// Views a change from the server took out of a workspace, until the
    /// change is done (another workspace may take them): by surface number,
    /// with the workspace they were in (crate::server, follow_model).
    set_aside: HashMap<u64, (usize, Surface)>,
    /// A proposal to the servers is on its way (`propose_soon`), and when
    /// the last one went.
    proposing: bool,
    proposed_at: Instant,
    /// Hash of the workspaces' layout, folders and titles last seen in
    /// `render`, so typing and scrolling don't re-run the MR sync.
    last_model_fp: u64,
    persist_tx: Option<futures::channel::mpsc::UnboundedSender<()>>,
    sync_tx: Option<futures::channel::mpsc::UnboundedSender<()>>,
    /// Forwarded ports, by workspace id (crate::forward): closed with it.
    forwards: HashMap<usize, Vec<forward::Forward>>,
    /// How closed terminals' programs exited, by surface number (`abromux
    /// wait`, the `surface.closed` event).
    exits: HashMap<usize, Option<i32>>,
    /// The app as `abromux events` last saw it.
    events: events::State,
    socket: Option<std::path::PathBuf>,
    /// Last seen window frame, for the session file.
    window_bounds: Option<Bounds<Pixels>>,
    /// Where the window was on each arrangement of screens.
    placements: placement::Placements,
    renaming: Option<(usize, Entity<InputState>)>,
    /// The workspace whose description is being edited (⌥⌘E).
    describing: Option<(usize, Entity<InputState>)>,
    /// Sidebar groups, by id; a workspace's `group` names one.
    groups: Vec<workspace::Group>,
    next_group: usize,
    renaming_group: Option<(usize, Entity<InputState>)>,
    /// The new group being named, which Escape takes away again.
    fresh_group: Option<usize>,
    /// Where the next new workspace goes, if not where the settings say.
    place_next: Option<workspace::Place>,
    /// The rank below which the session being restored goes.
    restored_from: i64,
    /// The folded group's place the sidebar row being dragged would go to.
    row_drop: Option<workspace::Place>,
    /// That row, where the pointer is, and its x and how many groups the
    /// row was in when it last moved up or down.
    drag_row: Option<workspace::Row>,
    drag_at: Point<Pixels>,
    drag_from: Option<(Pixels, usize)>,
    /// Where in the row it's held, and how wide the row is.
    drag_grip: Point<Pixels>,
    drag_width: Pixels,
    /// Where everything was before it, until it's dropped.
    drag_home: Option<sidebar::DragHome>,
    /// The sidebar is scrolling for a drag near its edge.
    drag_scrolling: bool,
    /// Counts changes of `row_drop`, for the wait before one unfolds a group.
    spring: usize,
    /// A tab is being dragged over the space below the sidebar's rows,
    /// where dropping it makes a new workspace of it.
    tab_over_new_ws: bool,
    /// Sidebar rows the mouse is over or has just left, fading their
    /// hover look in or out.
    hover_fades: sidebar::HoverFades,
    /// The tab being renamed in its tab bar.
    renaming_tab: Option<(EntityId, Entity<InputState>)>,
    sidebar: bool,
    sidebar_width: f32,
    resizing_sidebar: bool,
    /// The sidebar's workspace list, scrolled to the selected workspace
    /// when `reveal_active` is set (a shortcut or the palette picked one
    /// that may be out of view).
    sidebar_scroll: ScrollHandle,
    reveal_active: std::cell::Cell<bool>,
    split_bounds: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    dragging: Option<(usize, Axis)>,
    /// Where a dragged tab would land: the pane under the cursor, the
    /// target, and the area to highlight.
    tab_drop: Option<(usize, TabDrop, Bounds<Pixels>)>,
    /// The pane area, for drops on its outer edges.
    main_bounds: Rc<Cell<Bounds<Pixels>>>,
    branches: RefCell<HashMap<String, (Instant, Option<Head>)>>,
    /// When each workspace status pill last changed state, for elapsed badges.
    status_since: HashMap<(usize, String), Instant>,
    hints: Option<Hints>,
    /// Bumped on every modifier change so a stale delayed show does nothing.
    hint_gen: usize,
    /// Pane being flashed (⌘⇧H), with a counter that restarts the animation.
    flash: Option<(usize, usize)>,
    /// The `crate::motion` animations running now; see `track_animations`.
    anim: Animations,
    focus: FocusHandle,
    /// Frame timings for `debug.frames`.
    frames: Rc<RefCell<debug::FrameLog>>,
    /// Oldest first (notification.rs).
    notifications: Vec<notification::Notification>,
    next_notification: usize,
    /// Per terminal: the state its agent or program reports, for the
    /// Activity view (activity.rs).
    activity: HashMap<EntityId, activity::Entry>,
    /// The sidebar shows the Activity view (⌘.) instead of the workspaces.
    activity_open: bool,
    /// The sidebar's "Needs attention" tray shows every row, not just the
    /// first few (attention.rs).
    attention_expanded: bool,
    /// A blocked agent's terminal floated over this workspace (float_tab.rs).
    float: Option<float_tab::FloatTab>,
    /// Cross-workspace & tab navigation history (`NavigateBack` / `NavigateForward`).
    nav_back: Vec<(usize, EntityId)>,
    nav_forward: Vec<(usize, EntityId)>,
    navigating: bool,
    /// Surfaces marked unread with no unread notification (⌥⌘U, ⌃⌘U,
    /// `mark-unread`), until you next look at them.
    manual_unread: HashSet<EntityId>,
    /// Per agent terminal: work it left running past its turn
    /// (`abromux_core::pending`), which keeps a `Stop` from notifying.
    agent_pending: HashMap<EntityId, abromux_core::pending::Pending>,
    /// The surface you were looking at on the last render, so looking at
    /// one marks it read once, not on every frame.
    last_viewed: Option<EntityId>,
    /// Unread count last put on the dock icon.
    badge: usize,
    /// What the menu-bar extra shows now, to rebuild it only on change.
    menubar: Option<u64>,
    /// The ⌘⇧P / ⌘P palette, while open.
    palette: Option<palette::Palette>,
    /// The session this launch restored (without scrollback), for ⌘⇧O,
    /// with the id each of its workspaces was built as.
    launch_session: Option<(session::Session, Vec<Option<usize>>)>,
    /// Auto-naming's state per workspace (`naming.rs`); clearing a
    /// workspace's name starts it over.
    naming: HashMap<usize, naming::Naming>,
    /// A task is redrawing the window while Claude's logo turns somewhere.
    spinning: bool,
    /// Last applied `panes.layout`, to migrate open workspaces when it changes.
    last_layout: settings::Layout,
}

impl AbroMux {
    fn new(
        cwd: Option<String>,
        session: Option<session::Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            workspaces: vec![],
            active: 0,
            next_id: 1,
            next_ws: 0,
            remote_ids: Default::default(),
            building_home: None,
            building_env: Default::default(),
            building_host: None,
            next_pane: 0,
            next_surface: 0,
            surface_refs: Default::default(),
            forwards: Default::default(),
            set_aside: HashMap::new(),
            proposing: false,
            proposed_at: Instant::now(),
            last_model_fp: 0,
            persist_tx: None,
            sync_tx: None,
            exits: Default::default(),
            events: Default::default(),
            socket: None,
            window_bounds: None,
            placements: placement::Placements::new(
                session
                    .as_ref()
                    .map(|s| s.placements.clone())
                    .unwrap_or_default(),
            ),
            renaming: None,
            describing: None,
            groups: vec![],
            next_group: 0,
            renaming_group: None,
            fresh_group: None,
            place_next: None,
            restored_from: 0,
            row_drop: None,
            drag_row: None,
            drag_at: Point::default(),
            drag_from: None,
            drag_grip: Point::default(),
            drag_width: px(0.),
            drag_home: None,
            drag_scrolling: false,
            spring: 0,
            tab_over_new_ws: false,
            hover_fades: Default::default(),
            renaming_tab: None,
            sidebar: true,
            sidebar_width: SIDEBAR_WIDTH,
            resizing_sidebar: false,
            sidebar_scroll: ScrollHandle::new(),
            reveal_active: Default::default(),
            split_bounds: Default::default(),
            dragging: None,
            tab_drop: None,
            main_bounds: Default::default(),
            branches: Default::default(),
            status_since: HashMap::new(),
            hints: None,
            hint_gen: 0,
            flash: None,
            anim: Animations::default(),
            focus: cx.focus_handle(),
            frames: Default::default(),
            notifications: vec![],
            next_notification: 0,
            activity: HashMap::new(),
            activity_open: false,
            attention_expanded: false,
            float: None,
            nav_back: vec![],
            nav_forward: vec![],
            navigating: false,
            manual_unread: HashSet::new(),
            agent_pending: HashMap::new(),
            last_viewed: None,
            badge: 0,
            menubar: None,
            palette: None,
            launch_session: None,
            naming: HashMap::new(),
            spinning: false,
            last_layout: cx.global::<settings::Settings>().panes.layout,
        };
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.set_hints(None, cx);
            }
            // Coming back marks what you're looking at as read.
            cx.notify();
        })
        .detach();
        cx.observe(&update::entity(cx), |_, _, cx| cx.notify())
            .detach();
        cx.observe_global_in::<settings::Settings>(window, |this, window, cx| {
            this.migrate_layout(window, cx);
        })
        .detach();
        let mut menubar_picks = abromux_platform::tray::init();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(pick) = menubar_picks.next().await {
                if this
                    .update_in(cx, |this, window, cx| this.menubar_pick(pick, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        // The sidebar's merge request titles follow the cache.
        cx.observe(&gitlab::store(cx), |this, _, cx| {
            this.sync_jira_watched(cx);
            cx.notify();
        })
        .detach();
        jira::init(cx);
        cx.observe(&jira::store(cx), |_, _, cx| cx.notify())
            .detach();
        let mut banner_clicks = abromux_platform::notify::init();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(id) = banner_clicks.next().await {
                if this
                    .update_in(cx, |this, window, cx| {
                        this.open_notification(id, window, cx)
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        // terminal-browser run in a shell becomes a browser tab while it runs.
        // Its socket folders are watched (kqueue on macOS: no wakeups while
        // idle), with a scan a minute besides; polled every 5 s where they
        // can't be watched. A socket that doesn't answer yet is asked again
        // shortly.
        let (tb_tx, mut tb_rx) = futures::channel::mpsc::unbounded();
        std::thread::Builder::new()
            .name("tb-watch".into())
            .spawn(move || {
                let mut seen = HashMap::new();
                let mut retry = false;
                loop {
                    let dirs = terminal_browser::watch_dirs();
                    let wait = Duration::from_millis(if retry { 300 } else { 60_000 });
                    if !abromux_platform::files::wait_dirs_changed(&dirs, Some(wait)) {
                        std::thread::sleep(Duration::from_secs(5));
                    }
                    let found;
                    (found, retry) = terminal_browser::new_browsers(&mut seen);
                    if !found.is_empty() && tb_tx.unbounded_send(found).is_err() {
                        return;
                    }
                }
            })
            .ok();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(found) = tb_rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    for (socket, page) in found {
                        let Some(tty) = page.tty() else { continue };
                        let term = this
                            .workspaces
                            .iter()
                            .flat_map(|w| w.all_surfaces())
                            .find_map(|s| match s {
                                Surface::Terminal(t)
                                    if t.read(cx).app.is_none()
                                        && t.read(cx).tty_name().as_deref() == Some(tty) =>
                                {
                                    Some(t.clone())
                                }
                                _ => None,
                            });
                        if let Some(t) = term {
                            terminal_browser::adopt(&t, socket, page, cx);
                        }
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        // Also while the window isn't drawing (behind others, minimized),
        // which is when render doesn't run it.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                Timer::after(Duration::from_secs(1)).await;
                if this.update(cx, |this, cx| this.sync_terminals(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        // Trackpad pinch: fingers apart zooms the focused pane, together
        // unzooms it, with the trackpad's tick when it does.
        let mut pinches = abromux_platform::window::watch_pinches(window);
        cx.spawn_in(window, async move |this, cx| {
            while let Some(pinch) = pinches.next().await {
                let alive = this.update(cx, |this, cx| {
                    let ws = &mut this.workspaces[this.active];
                    let want = pinch == abromux_platform::window::Pinch::Out;
                    if ws.zoomed().is_some() != want && ws.toggle_zoom() {
                        abromux_platform::window::haptic_tick();
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut clicks = browser::watch_clicks();
        cx.spawn_in(window, async move |this, cx| {
            while clicks.next().await.is_some() {
                if this
                    .update_in(cx, |this, window, cx| this.follow_page_focus(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        // Which projects and branches the workspaces have, for their merge
        // requests, and which GitLab tabs show which: when the workspaces
        // change or GitLab sign-in does, and while signed in every 10 s too,
        // for branches checked out in a terminal.
        let (sync_tx, mut sync_rx) = futures::channel::mpsc::unbounded();
        this.sync_tx = Some(sync_tx.clone());
        // Signing in (found after launch, or later) starts the re-check.
        let mut was_signed_in = None;
        cx.observe(&gitlab::store(cx), move |_, store, cx| {
            let now = store.read(cx).signed_in;
            if now != was_signed_in {
                was_signed_in = now;
                let _ = sync_tx.unbounded_send(());
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let signed_in = this.update_in(cx, |this, window, cx| {
                    this.sync_mr_views(window, cx);
                    this.sync_mr_workspaces(cx);
                    this.sync_jira_watched(cx);
                    gitlab::store(cx).read(cx).signed_in == Some(true)
                });
                let Ok(signed_in) = signed_in else {
                    break;
                };
                if signed_in {
                    let timer = Timer::after(Duration::from_secs(10));
                    futures::select! {
                        _ = futures::FutureExt::fuse(timer) => {}
                        ev = sync_rx.next() => {
                            if ev.is_none() {
                                break;
                            }
                            Timer::after(Duration::from_secs(1)).await;
                        }
                    }
                } else {
                    if sync_rx.next().await.is_none() {
                        break;
                    }
                    Timer::after(Duration::from_secs(1)).await;
                }
                while sync_rx.try_recv().is_ok() {}
            }
        })
        .detach();
        this.place_window(window, cx);
        startup_trace::mark("  AbroMux::new: before server::start");
        this.socket = server::start(window, cx);
        startup_trace::mark("  AbroMux::new: server::start");
        Self::watch_events(cx);
        // Phone access (Settings › Phone Access), once the socket it relays to is up.
        if this.socket.is_some() {
            remote::start(&cx.global::<settings::Settings>().remote);
        }
        startup_trace::mark("  AbroMux::new: setup");
        let restored = session.is_some_and(|s| this.restore(s, window, cx));
        startup_trace::mark("  AbroMux::new: session restored (terminals spawned)");
        if !restored || cwd.is_some() {
            this.new_workspace(cwd, window, cx);
        }
        this.sync_webviews(cx);
        this.persist(window, cx);
        if std::env::var("ABROMUX_DEMO").is_ok() {
            this.demo(window, cx);
        }
        if let Ok(script) = std::env::var("ABROMUX_SCRIPT") {
            debug::run_script(script, Self::script_mouse, window, cx);
        }
        this
    }

    /// A click into a page gives its WKWebView native focus behind gpui's back.
    /// Move gpui focus there too, or the address bar keeps taking ⌘A/⌘C/⌘V.
    fn follow_page_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hit = self
            .ws()
            .panes()
            .filter_map(|p| p.active_surface())
            .find_map(|s| match s {
                Surface::Browser(b) if b.read(cx).page_has_focus(cx) => Some(b.clone()),
                _ => None,
            });
        if let Some(b) = hit {
            // The click may have followed a link.
            b.update(cx, |b, cx| b.watch_loading(cx));
            let focus = b.focus_handle(cx);
            if !focus.is_focused(window) {
                b.update(cx, |b, cx| b.page_focused(window, cx));
                self.focus_surface(b.entity_id(), cx);
            }
        }
    }

    /// Mouse and modifier steps of a test script go to the focused terminal.
    fn script_mouse(&mut self, ev: PlatformInput, window: &mut Window, cx: &mut Context<Self>) {
        if let PlatformInput::ModifiersChanged(m) = &ev {
            self.modifiers_changed(&m.modifiers, window, cx);
        } else if let Some(Surface::Terminal(t)) = self.ws().focused_surface().cloned() {
            t.update(cx, |t, cx| t.simulate_mouse(ev, window, cx));
        }
    }

    fn demo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let send = |s: Option<&Surface>, cmd: &str, cx: &mut Context<Self>| {
            if let Some(Surface::Terminal(t)) = s {
                t.update(cx, |t, _| t.send(cmd.as_bytes()));
            }
        };
        let repo = env!("CARGO_MANIFEST_DIR").to_string();
        send(self.ws().focused_surface(), "ls -la\r", cx);
        self.split(Axis::Horizontal, true, window, cx);
        let first = self.ws().panes().next().unwrap().id;
        self.workspaces[self.active].focused_pane = first;
        self.split(Axis::Vertical, false, window, cx);
        send(
            self.ws().focused_surface(),
            &format!(
                "cd {repo} && printf '\\e[1;32mlibghostty-vt\\e[0m + \\e[1;34mgpui\\e[0m\\n' && ls src\r"
            ),
            cx,
        );
        self.workspaces[self.active].focused_pane = first;

        self.new_workspace(Some(repo.clone()), window, cx);
        self.workspaces[self.active].custom_name = Some("abromux".into());
        send(
            self.ws().focused_surface(),
            "cargo --version && wc -l src/*.rs\r",
            cx,
        );
        let parent = std::path::Path::new(&repo)
            .parent()
            .unwrap()
            .to_string_lossy()
            .to_string();
        self.new_workspace(Some(format!("{parent}/gpui-experiments")), window, cx);
        send(self.ws().focused_surface(), "printf '\\a'\r", cx);
        self.select_workspace(0, window, cx);
    }

    /// Put the window where it was on these screens, and keep track of it:
    /// as it moves, and as monitors come and go via OS notifications (zero
    /// idle polling).
    fn place_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.placements.place(window);
        cx.observe_window_bounds(window, |this, window, _| this.placements.sync(window))
            .detach();
        let mut screen_changes = abromux_platform::window::watch_screens();
        cx.spawn_in(window, async move |this, cx| {
            while screen_changes.next().await.is_some() {
                if this
                    .update_in(cx, |this, window, _| this.placements.sync(window))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Hash of the workspace/tab/pane state the MR sync looks at (projects,
    /// branches by folder, GitLab tabs), to run it only when that changed.
    fn model_fingerprint(&self, cx: &App) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        fn hash_node(
            n: &workspace::Node,
            h: &mut std::collections::hash_map::DefaultHasher,
            cx: &App,
        ) {
            match n {
                workspace::Node::Leaf(p) => {
                    0u8.hash(h);
                    p.id.hash(h);
                    p.active.hash(h);
                    p.tabs.len().hash(h);
                    for s in &p.tabs {
                        s.entity_id().hash(h);
                        match s {
                            Surface::Terminal(t) => {
                                let t = t.read(cx);
                                t.title.hash(h);
                                t.custom_title.hash(h);
                                t.cwd.hash(h);
                                t.host.hash(h);
                                t.agent.as_ref().map(|a| (&a.kind, a.alive())).hash(h);
                                t.program
                                    .shown()
                                    .map(|p| {
                                        (std::mem::discriminant(&p.record.state), p.record.progress)
                                    })
                                    .hash(h);
                            }
                            Surface::Browser(b) => {
                                let b = b.read(cx);
                                b.url.hash(h);
                                b.title.hash(h);
                            }
                            Surface::Plugin(p) => {
                                p.plugin().hash(h);
                                p.title(cx).hash(h);
                            }
                        }
                    }
                }
                workspace::Node::Split {
                    id,
                    axis,
                    ratio,
                    children,
                } => {
                    1u8.hash(h);
                    id.hash(h);
                    matches!(axis, Axis::Vertical).hash(h);
                    ratio.to_bits().hash(h);
                    hash_node(&children[0], h, cx);
                    hash_node(&children[1], h, cx);
                }
            }
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.active.hash(&mut h);
        self.sidebar.hash(&mut h);
        self.sidebar_width.to_bits().hash(&mut h);
        if let Some(b) = self.window_bounds {
            f32::from(b.origin.x).to_bits().hash(&mut h);
            f32::from(b.origin.y).to_bits().hash(&mut h);
            f32::from(b.size.width).to_bits().hash(&mut h);
            f32::from(b.size.height).to_bits().hash(&mut h);
        }
        self.groups.len().hash(&mut h);
        for g in &self.groups {
            g.id.hash(&mut h);
            g.name.hash(&mut h);
            g.collapsed.hash(&mut h);
            g.parent.hash(&mut h);
            g.rank.hash(&mut h);
        }
        self.workspaces.len().hash(&mut h);
        for ws in &self.workspaces {
            ws.id.hash(&mut h);
            ws.focused_pane.hash(&mut h);
            ws.zoom.hash(&mut h);
            ws.custom_name.hash(&mut h);
            ws.description.hash(&mut h);
            ws.group.hash(&mut h);
            ws.host.hash(&mut h);
            ws.home.hash(&mut h);
            ws.worktree.as_ref().map(|w| &w.path).hash(&mut h);
            if let Some(wt) = &ws.worktree {
                self.git_head(&wt.path).hash(&mut h);
            }
            ws.jira_key.hash(&mut h);
            ws.mr_key.hash(&mut h);
            ws.active_tab.hash(&mut h);
            hash_node(&ws.root, &mut h, cx);
            for t in ws.win_tabs.iter().flatten() {
                hash_node(&t.root, &mut h, cx);
            }
        }
        h.finish()
    }

    /// Something on screen changed (a render): propose what changed in the
    /// model to the servers (crate::control_link) a moment later, once for
    /// a burst of renders. The server is the model's source; the app's own
    /// changes reach it at once rather than with the next save.
    fn propose_soon(&mut self, cx: &mut Context<Self>) {
        if self.proposing || control_link::current().is_none() {
            return;
        }
        self.proposing = true;
        // The first change after a quiet spell goes out within 50 ms; while
        // things keep redrawing (output, animation), at most every 250 ms.
        let wait = Duration::from_millis(250)
            .saturating_sub(self.proposed_at.elapsed())
            .max(Duration::from_millis(50));
        cx.spawn(async move |this, cx| {
            Timer::after(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.proposing = false;
                this.proposed_at = Instant::now();
                let model = this.model(cx);
                if let Some(link) = control_link::current() {
                    link.push_model(model.clone());
                }
                for h in control_link::remote_hosts() {
                    if let Some(link) = control_link::remote(&h) {
                        let mut m = model.clone();
                        m.workspaces.retain(|w| {
                            w.host.as_deref() == Some(h.as_str())
                                || w.layout
                                    .tabs()
                                    .iter()
                                    .any(|t| t.host.as_deref() == Some(h.as_str()))
                        });
                        link.push_model(m);
                    }
                }
            });
        })
        .detach();
    }

    /// Keep the session file and the servers current: within 5 s of a
    /// render, when a server link needs it again (it came up or asked), and
    /// every minute besides, for what changes without a render (held
    /// terminals); everything (scrollback too) when the window closes or the
    /// app quits.
    fn persist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if session::path().is_none() {
            return;
        }
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        // Once shortly after startup, so the servers get the first state.
        let _ = tx.unbounded_send(());
        self.persist_tx = Some(tx.clone());
        let mut resync = control_link::on_resync();
        cx.spawn(async move |this, cx| {
            while resync.next().await.is_some() {
                let _ = tx.unbounded_send(());
                if this.update(cx, |this, cx| this.propose_soon(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let mut last = None;
            loop {
                let timer = Timer::after(Duration::from_secs(60));
                futures::select! {
                    _ = futures::FutureExt::fuse(timer) => {}
                    ev = rx.next() => {
                        if ev.is_none() {
                            break;
                        }
                        Timer::after(Duration::from_secs(5)).await;
                    }
                }
                while rx.try_recv().is_ok() {}
                let Ok((s, state, terms, model)) = this.update(cx, |this, cx| {
                    (
                        this.snapshot(false, cx),
                        this.control_state(cx),
                        this.held_terms(cx),
                        this.model(cx),
                    )
                }) else {
                    break;
                };
                // The servers answer for the app from this while it's closed:
                // the local one about everything, each remote one about
                // the workspaces with something on it.
                let session = serde_json::to_value(&s).unwrap_or_default();
                let hosts = control_link_hosts(&state);
                control_link::sync_remotes(&hosts);
                for h in &hosts {
                    if let Some(link) = control_link::remote(h) {
                        let (ws, sess) = for_host(&state, &session, h);
                        link.push_state(ws, sess);
                        // Its replica: the workspaces with something there.
                        let mut m = model.clone();
                        m.workspaces.retain(|w| {
                            w.host.as_deref() == Some(h.as_str())
                                || w.layout
                                    .tabs()
                                    .iter()
                                    .any(|t| t.host.as_deref() == Some(h.as_str()))
                        });
                        link.push_model(m);
                    }
                }
                if let Some(link) = control_link::current() {
                    link.push_state(state, session);
                    link.push_terms(terms);
                    link.push_model(model);
                }
                if last.as_ref() != Some(&s) {
                    session::save(&s);
                    last = Some(s);
                }
            }
        })
        .detach();
        cx.on_app_quit(|this, cx| {
            this.freeze_held(cx);
            let s = this.snapshot(true, cx);
            if let Some(link) = control_link::current() {
                link.push_state(
                    this.control_state(cx),
                    serde_json::to_value(&s).unwrap_or_default(),
                );
            }
            session::save(&s);
            vscode::stop();
            async {}
        })
        .detach();
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            if let Some(this) = this.upgrade() {
                this.update(cx, |this, cx| this.freeze_held(cx));
                session::save(&this.read(cx).snapshot(true, cx));
            }
            true
        });
    }

    /// Before quitting: terminals in abromux's holder leave their state for
    /// the next launch (`TerminalView::freeze`).
    fn freeze_held(&mut self, cx: &mut Context<Self>) {
        // Hidden pinned tabs too: they come back hidden, still running.
        for ws in &self.workspaces {
            for s in ws.all_surfaces() {
                if let Surface::Terminal(t) = s {
                    t.update(cx, |t, _| t.freeze());
                }
            }
        }
    }

    /// Split ids (pane, workspace and surface ids have their own counters).
    fn id(&mut self) -> usize {
        self.next_id += 1;
        self.next_id
    }

    fn pane_id(&mut self) -> usize {
        self.next_pane += 1;
        self.next_pane
    }

    /// A new pane holding `tabs`, showing tab `active`. None without tabs.
    /// Layouts and restored sessions build their trees from this and
    /// [`split_node`](Self::split_node).
    fn leaf_node(&mut self, tabs: Vec<Surface>, active: usize) -> Option<Node> {
        let active = active.min(tabs.len().checked_sub(1)?);
        Some(Node::Leaf(Pane {
            id: self.pane_id(),
            tabs,
            active,
        }))
    }

    /// `a` and `b` side by side along `axis`, `a` taking `ratio` (kept to
    /// 0.1–0.9). A side that came out empty collapses into the other.
    fn split_node(
        &mut self,
        axis: Axis,
        ratio: f32,
        a: Option<Node>,
        b: Option<Node>,
    ) -> Option<Node> {
        match (a, b) {
            (Some(a), Some(b)) => Some(Node::Split {
                id: self.id(),
                axis,
                ratio: ratio.clamp(0.1, 0.9),
                children: Box::new([a, b]),
            }),
            (a, b) => a.or(b),
        }
    }

    // ---- surfaces -------------------------------------------------------

    fn surface_ref(&mut self, id: EntityId) -> usize {
        let next = self.next_surface + 1;
        let r = *self.surface_refs.entry(id).or_insert(next);
        self.next_surface = self.next_surface.max(r);
        r
    }

    /// A new terminal tab, as `opts` says; `ws` is the owning workspace's
    /// id (exported to the shell so `abromux` run inside it targets its own
    /// workspace and surface). A terminal the holder kept from the last
    /// session (`opts.attach`) keeps its surface number, which its shell's
    /// `ABROMUX_SURFACE_ID` still names.
    fn make_terminal(
        &mut self,
        ws: usize,
        opts: TerminalOpts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Surface {
        let TerminalOpts {
            cwd,
            mut env,
            command,
            hold,
            attach,
            host,
            resume,
        } = opts;
        let fresh_surface = self.next_surface + 1;
        let (home, ws_env) = match self.workspaces.iter().find(|w| w.id == ws) {
            Some(w) => (w.home.clone(), w.env.clone()),
            None => (self.building_home.clone(), self.building_env.clone()),
        };
        // A new terminal in a workspace on another machine starts there; one
        // taken back is wherever it was.
        let host = host
            .or_else(|| {
                attach.is_none().then(|| {
                    self.workspaces
                        .iter()
                        .find(|w| w.id == ws)
                        .and_then(|w| w.host.clone())
                        .or_else(|| self.building_host.clone())
                })?
            })
            .filter(|h| !h.is_empty());
        // A remote terminal attaches asynchronously; keep its old surface id
        // if it has one. A local terminal that fails to attach starts a new
        // shell with `fresh_surface` so a late/replayed hook for the old shell
        // can't wipe the new shell's state.
        let env_surface = if host.is_some() {
            attach.as_ref().map_or(fresh_surface, |(n, _)| *n)
        } else {
            fresh_surface
        };
        if let Some(home) = home {
            env.push((
                "ABROMUX_WORKSPACE_DIR".into(),
                home.to_string_lossy().into_owned(),
            ));
        }
        // What the workspace was made with (the workspace folders script
        // gives its compose project name, say).
        env.extend(ws_env);
        // This app's CLI, for programs that call back into it (the stable and
        // nightly apps each have their own).
        if let Ok(exe) = std::env::current_exe() {
            env.push(("ABROMUX_BIN".into(), exe.to_string_lossy().into_owned()));
        }
        env.extend([
            ("ABROMUX_WORKSPACE_ID".into(), format!("workspace:{ws}")),
            (
                "ABROMUX_SURFACE_ID".into(),
                format!("surface:{env_surface}"),
            ),
        ]);
        if let Some(path) = &self.socket {
            env.push((
                "ABROMUX_SOCKET_PATH".into(),
                path.to_string_lossy().into_owned(),
            ));
        }
        let held = attach.as_ref().map(|(_, a)| a.as_str());
        let term = cx
            .new(|cx| TerminalView::new(cwd, env, command, hold, held, host, resume.as_ref(), cx));
        let surface = if term.read(cx).attached {
            attach.as_ref().map_or(env_surface, |(n, _)| *n)
        } else {
            env_surface
        };
        self.surface_refs.insert(term.entity_id(), surface);
        self.next_surface = self.next_surface.max(surface);
        cx.subscribe_in(&term, window, |this, term, ev, window, cx| {
            let id = term.entity_id();
            match ev {
                TerminalEvent::Exited => {
                    if let Some(&n) = this.surface_refs.get(&id) {
                        let code = term.read(cx).exit_code;
                        this.exits.insert(n, code);
                        // Keep the last few hundred for `abromux wait`.
                        if this.exits.len() > 512
                            && let Some(&old) = this.exits.keys().min()
                        {
                            this.exits.remove(&old);
                        }
                    }
                    this.close_surface(id, window, cx)
                }
                TerminalEvent::CommandFinished(code) => {
                    this.emit_for(
                        "command.finished",
                        id,
                        serde_json::json!({ "exit_code": code }),
                    );
                }
                TerminalEvent::Focused => this.focus_surface(id, cx),
                TerminalEvent::OpenLink(target) => this.open_link(id, target.clone(), window, cx),
                TerminalEvent::Bell => {
                    this.emit_for("bell", id, serde_json::json!({}));
                    this.add_notification(
                        id,
                        String::new(),
                        String::new(),
                        notification::Kind::Bell,
                        window,
                        cx,
                    );
                }
                TerminalEvent::Notification { title, body } => {
                    this.add_notification(
                        id,
                        title.clone(),
                        body.clone(),
                        notification::Kind::Message,
                        window,
                        cx,
                    );
                }
                TerminalEvent::ProgramStatus(was) => {
                    this.program_status_changed(id, was.clone(), window, cx);
                }
                TerminalEvent::TitleChanged => {
                    this.name_from_title(id, cx);
                    cx.notify();
                }
                TerminalEvent::Respawned => {
                    // Status pills described what ran in the old shell.
                    this.forget_status(id);
                    this.agent_pending.remove(&id);
                    cx.notify();
                }
            }
        })
        .detach();
        Surface::Terminal(term)
    }

    /// A terminal-browser tab on `url` in workspace `ws`, or None if it isn't
    /// installed. The server keeps it running across a quit; with `attach`
    /// (restore), it's the one the server kept, if that still runs (its
    /// page as it was), else a new one on `url`.
    fn make_terminal_browser(
        &mut self,
        ws: usize,
        url: &str,
        attach: Option<(usize, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Surface> {
        let opts = TerminalOpts {
            command: Some(terminal_browser::command(url)?),
            hold: true,
            attach,
            ..Default::default()
        };
        let s = self.make_terminal(ws, opts, window, cx);
        if let Surface::Terminal(t) = &s {
            terminal_browser::attach(t, url, cx);
        }
        Some(s)
    }

    /// A browser tab for `url`: the built-in one, or when `url`'s engine
    /// (`browser.rules`, else `browser.engine`) is `terminalBrowser`, a
    /// terminal running `terminal-browser` (the built-in one, with a
    /// warning, if it isn't installed).
    fn make_browser(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) -> Surface {
        // Claude and VS Code tabs are the built-in browser's page, whatever
        // the engine.
        if claude_chat::is_chat_url(url) || vscode::is_vscode_url(url) {
            return self.make_builtin_browser(url, window, cx);
        }
        // Markdown tabs' scheme is the built-in browser's; without one
        // (Linux), the page as a file for the engine there is.
        let exported;
        let url = if !abromux_platform::MACOS && markdown::is_markdown_url(url) {
            exported = markdown::export(url).unwrap_or_default();
            exported.as_str()
        } else {
            url
        };
        // Markdown tabs are the built-in browser's.
        if settings::terminal_browser(url, cx) && !markdown::is_markdown_url(url) {
            let ws = self.workspaces.get(self.active).map_or(0, |w| w.id);
            match self.make_terminal_browser(ws, url, None, window, cx) {
                Some(s) => return s,
                None => window.push_notification(
                    Notification::warning(if abromux_platform::MACOS {
                        "This page's browser is terminalBrowser (`browser.engine` or \
                         `browser.rules`), but terminal-browser isn't on PATH or in \
                         ~/.local/bin, so this tab uses the built-in browser."
                    } else {
                        "This page's browser is terminalBrowser (`browser.engine` or \
                         `browser.rules`), but terminal-browser isn't on PATH or in \
                         ~/.local/bin; this tab's address bar opens pages in the \
                         default browser."
                    })
                    .title("terminal-browser not found"),
                    cx,
                ),
            }
        }
        self.make_builtin_browser(url, window, cx)
    }

    /// When `url`'s engine (`browser.rules`, else `browser.engine`) is
    /// `system`, the page opens in the default browser rather than in a tab:
    /// true when `url` did (or failed to, which is said). Markdown tabs open as their rendered file. An empty URL, a
    /// new browser tab, still makes a tab, whose address bar opens what's
    /// typed in it.
    pub(crate) fn open_in_system_browser(
        &self,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if url.is_empty()
            || url == "about:blank"
            || claude_chat::is_chat_url(url)
            || !settings::system_browser(url, cx)
        {
            return false;
        }
        let target = if markdown::is_markdown_url(url) {
            match markdown::export(url) {
                Some(u) => u,
                None => return false,
            }
        } else {
            url.to_string()
        };
        if let Err(e) = abromux_platform::opener::open(&target) {
            window.push_notification(
                Notification::error(format!("{target}: {e}")).title("Couldn't open the page"),
                cx,
            );
        }
        true
    }

    /// A tab of plugin `id` (src/plugins.rs), opened on `params`: what it
    /// saved, or the socket's params, or `{}`.
    fn make_plugin(
        &mut self,
        id: &str,
        params: &serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<Surface> {
        let plugin = plugins::find(id).ok_or_else(|| anyhow::anyhow!("no plugin {id:?}"))?;
        let tab = (plugin.open)(params, window, cx)?;
        self.surface_ref(tab.entity_id());
        Ok(Surface::Plugin(tab))
    }

    /// A link plugin `id` opens, as its new tab in the focused pane.
    pub(crate) fn open_plugin_link(
        &mut self,
        id: &str,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.make_plugin(id, &serde_json::json!({ "url": url }), window, cx) {
            Ok(s) => self.add_tab(s, window, cx),
            Err(e) => window.push_notification(Notification::error(format!("{e:#}")), cx),
        }
    }

    /// GitLab is in use (`gitlab.enabled`); if not, say so and how to
    /// change that.
    pub(crate) fn gitlab_on(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let on = plugins::enabled("gitlab", cx);
        if !on {
            let note = Notification::info("Turn it on in Settings › GitLab › Use GitLab.")
                .title("GitLab is turned off");
            window.push_notification(note, cx);
        }
        on
    }

    /// The git repositories of workspace `wi`: its folder's checkouts and
    /// those its tabs are in, each once, in path order.
    fn workspace_repos(&self, wi: usize, cx: &App) -> Vec<std::path::PathBuf> {
        let ws = &self.workspaces[wi];
        let places = gitlab::places(
            ws.home.as_deref(),
            ws.worktree.as_ref().map(|w| std::path::Path::new(&w.path)),
            &ws.surfaces()
                .filter(|s| !s.is_remote(cx))
                .filter_map(|s| s.cwd(cx))
                .collect::<Vec<_>>(),
        );
        let mut repos = vec![];
        for p in places {
            if let Some(t) = git_top(&p.dir)
                && !repos.contains(&t)
            {
                repos.push(t);
            }
        }
        repos
    }

    /// File › Review Changes in Hunk: every git repository of the workspace
    /// in `hunk diff --watch`, one pane each, stacked in a column to the
    /// right of the focused pane. Each shows what Review Changes would: the
    /// branch's work since it forked from the default branch, committed or
    /// not (the uncommitted changes on the default branch itself).
    fn review_in_hunk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wi = self.active;
        let repos = self.workspace_repos(wi, cx);
        if repos.is_empty() {
            let note = Notification::warning("No tab of this workspace is in a git repository.")
                .title("Nothing to review");
            return window.push_notification(note, cx);
        }
        let n = repos.len();
        let mut pane = self.workspaces[wi].focused_pane;
        for (i, repo) in repos.into_iter().enumerate() {
            let run = format!("hunk diff --watch{}", hunk_target(&repo));
            let cwd = Some(repo.to_string_lossy().into_owned());
            let s = self.terminal_running(cwd, &run, window, cx);
            // The first opens the column, each later one splits the last
            // off the bottom; the ratios keep the panes the same height.
            let (axis, ratio) = match i {
                0 => (Axis::Horizontal, None),
                _ => (Axis::Vertical, Some(1. / (n - i + 1) as f32)),
            };
            let Some(new) = self.split_pane(wi, pane, axis, false, s, i == 0, window, cx) else {
                break;
            };
            let root = &mut self.workspaces[wi].root;
            if let Some(r) = ratio
                && let Some(id) = root.split_along(new, Axis::Vertical)
                && let Some(slot) = root.split_mut(id)
            {
                *slot = r;
            }
            pane = new;
        }
        cx.notify();
    }

    /// A new terminal tab for the active workspace in `cwd`, with `run`
    /// typed into its shell. Typed rather than run as the tab's command, so
    /// the tab is kept across launches like any shell, and quitting the
    /// program leaves a prompt.
    fn terminal_running(
        &mut self,
        cwd: Option<String>,
        run: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Surface {
        let id = self.ws().id;
        let s = self.make_terminal(id, TerminalOpts::cwd(cwd), window, cx);
        if let Surface::Terminal(t) = &s {
            t.update(cx, |t, cx| {
                t.send(format!("{run}\r").as_bytes());
                cx.notify();
            });
        }
        s
    }

    /// ⌥⌘D (File › Review Changes): the diff of the repository being worked
    /// in, in a review tab beside the focused pane (`abromux diff`, without
    /// typing it or asking an agent to). The focused tab's repository, else
    /// each of the workspace folder's checkouts; for each, the branch's work
    /// since it forked from the default branch, committed or not.
    pub(crate) fn review_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use abromux_gitlab::local;
        let wi = self.active;
        let focused = self.workspaces[wi]
            .focused_surface()
            .and_then(|s| s.cwd(cx))
            .and_then(|c| git_top(std::path::Path::new(&c)));
        let repos = match focused {
            Some(t) => vec![t],
            None => self.workspace_repos(wi, cx),
        };
        if repos.is_empty() {
            let note = Notification::warning("No tab of this workspace is in a git repository.")
                .title("Nothing to review");
            return window.push_notification(note, cx);
        }
        for repo in repos {
            let made = local::create(&repo, &local::work_spec(&repo), local::Open::default());
            let id = match made {
                Ok(id) => id,
                Err(e) => {
                    let note = Notification::error(format!("{}: {e:#}", repo.display()))
                        .title("Couldn't open the diff");
                    window.push_notification(note, cx);
                    continue;
                }
            };
            // The tab already showing it comes forward, fetched again.
            let open = self.workspaces[wi].surfaces().find_map(|s| match s {
                Surface::Plugin(t) if t.state(cx)["local"] == serde_json::json!(id) => {
                    Some(t.clone())
                }
                _ => None,
            });
            if let Some(tab) = open {
                let _ = tab.command("refresh", &serde_json::json!({}), window, cx);
                self.focus_surface(tab.entity_id(), cx);
                self.focus_active(window, cx);
                continue;
            }
            let params = serde_json::json!({
                "host": local::host_of(&id), "project": local::PROJECT, "iid": local::IID, "section": "changes",
            });
            let surface = match self.make_plugin("gitlab", &params, window, cx) {
                Ok(s) => s,
                Err(e) => {
                    window.push_notification(Notification::error(format!("{e:#}")), cx);
                    continue;
                }
            };
            // Beside the focused pane: in the pane to its right if that one
            // shows a review or a page, else a new one there.
            let ws = &self.workspaces[wi];
            let pane = ws.focused_pane;
            let right = ws.root.neighbor(pane, Dir::Right).filter(|&r| {
                ws.panes()
                    .find(|p| p.id == r)
                    .and_then(|p| p.active_surface())
                    .is_some_and(|s| s.is_plugin("gitlab") || s.is_browser(cx))
            });
            match right {
                Some(r) => self.add_tab_to(wi, r, surface, true, window, cx),
                None => {
                    self.split_pane(wi, pane, Axis::Horizontal, false, surface, true, window, cx);
                }
            }
        }
        cx.notify();
    }

    /// View › Zoom In / Out / Actual Size on a plugin's tab (a GitLab
    /// tab's own ⌘= / ⌘- / ⌘0 do the same).
    fn zoom_plugin(&mut self, by: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Surface::Plugin(t)) = self.ws().focused_surface().cloned() {
            let _ = t.command("zoom", &serde_json::json!({ "by": by }), window, cx);
        }
    }

    pub(crate) fn open_plugin(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if id == "gitlab" && !self.gitlab_on(window, cx) {
            return;
        }
        match self.make_plugin(id, &serde_json::json!({}), window, cx) {
            Ok(s) => self.add_tab(s, window, cx),
            Err(e) => window.push_notification(Notification::error(format!("{e:#}")), cx),
        }
    }

    fn make_builtin_browser(
        &mut self,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Surface {
        let browser = cx.new(|cx| BrowserView::new(url, window, cx));
        self.surface_ref(browser.entity_id());
        cx.subscribe_in(&browser, window, |this, b, ev, window, cx| match ev {
            BrowserEvent::TitleChanged => cx.notify(),
            BrowserEvent::Focused => this.focus_surface(b.entity_id(), cx),
            BrowserEvent::OpenTab { url, focus } => {
                this.open_tab_beside(b.entity_id(), url, *focus, window, cx)
            }
            BrowserEvent::Chat(n) => this.chat_notice(b.entity_id(), n, window, cx),
            BrowserEvent::NewTab { focus_address } => {
                let focus_address = *focus_address;
                this.open_tab_beside(b.entity_id(), DEFAULT_URL, true, window, cx);
                if focus_address
                    && let Some(Surface::Browser(new_b)) = this.ws().focused_surface().cloned()
                {
                    BrowserView::focus_address(&new_b, window, cx);
                }
            }
            BrowserEvent::CloseTab => {
                this.request_close_surface(b.entity_id(), window, cx);
            }
            BrowserEvent::CycleTab(delta) => {
                this.focus_surface(b.entity_id(), cx);
                this.cycle_tab(*delta, window, cx);
            }
        })
        .detach();
        Surface::Browser(browser)
    }

    /// A Claude tab's state as its sidebar pill, and its notifications, as
    /// a terminal's agent hooks would report them.
    fn chat_notice(
        &mut self,
        surface: EntityId,
        notice: &claude_chat::Notice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use claude_chat::{Notice, State};
        let kind = agent::Kind::Claude;
        let (label, title) = (kind.label(), kind.title());
        match notice {
            Notice::State(state) => {
                let pill = match state {
                    State::Running => Some(("Running", status::RUNNING)),
                    State::Waiting => Some(("Needs input", status::WARNING)),
                    State::Done => Some(("Done", status::SUCCESS)),
                    State::Idle => None,
                };
                self.set_agent_status(surface, label, pill, cx);
            }
            Notice::NeedsInput(message) => {
                self.set_activity_asked(surface, Some(message.clone()));
                self.add_notification(
                    surface,
                    title.into(),
                    message.clone(),
                    notification::Kind::NeedsInput,
                    window,
                    cx,
                );
            }
            Notice::Finished(summary) => {
                let mode = cx
                    .try_global::<settings::Settings>()
                    .map(|s| s.notifications.agent_turn_complete)
                    .unwrap_or_default();
                if mode != abromux_core::pending::TurnComplete::Never {
                    self.add_notification(
                        surface,
                        title.into(),
                        summary.clone(),
                        notification::Kind::Done,
                        window,
                        cx,
                    );
                }
            }
        }
    }

    /// Switch the focused tab's Claude Code session between the terminal
    /// UI and a Claude tab, in place: a terminal running `claude` becomes a
    /// Claude tab on the same conversation, and a Claude tab a terminal
    /// typing `claude --resume <id>` with its model, effort and mode. The
    /// old tab closes, ending its process, so only one side writes to the
    /// session; a pinned tab passes its pin on. Not while Claude is
    /// mid-turn, which closing would cut off.
    fn toggle_claude_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let warn = |title: &str, msg: &str, window: &mut Window, cx: &mut Context<Self>| {
            let note = Notification::warning(msg.to_string()).title(title.to_string());
            window.push_notification(note, cx);
        };
        let ws = self.ws();
        let Some(surface) = ws.focused_surface().cloned() else {
            return;
        };
        let id = surface.entity_id();
        let ws_id = ws.id;
        let Some((pane, _, _)) = ws.tab_position(id) else {
            return;
        };
        let busy = "Claude is working. Switch once it has finished, or stop it first.";
        let new = match &surface {
            Surface::Terminal(t) => {
                let t = t.read(cx);
                // abromux's hooks say which session runs here; without them
                // (not installed, or another channel's binary), Claude
                // Code's own record of its process does.
                let hooked = t
                    .agent
                    .as_ref()
                    .filter(|a| a.kind == agent::Kind::Claude.as_str() && a.alive());
                let (session, cwd, mode, working) = if let Some(a) = hooked {
                    let cwd = if a.cwd.is_empty() { &t.cwd } else { &a.cwd };
                    let cwd = std::path::PathBuf::from(cwd);
                    (
                        a.session_id.clone(),
                        cwd,
                        a.permission_mode.clone(),
                        t.claude_running(),
                    )
                } else if let Some(r) = t.shell_pid().and_then(|pid| {
                    claude_chat::running_under(pid, settings::claude_config_dir(cx).as_deref())
                }) {
                    (r.session, r.cwd, None, r.busy)
                } else {
                    return warn(
                        "No Claude Code session here",
                        "Start `claude` in this terminal first, or switch from a Claude tab.",
                        window,
                        cx,
                    );
                };
                if working {
                    return warn("Claude Code is busy", busy, window, cx);
                }
                let start = claude_chat::Start {
                    session: Some(session),
                    mode,
                    ..Default::default()
                };
                let url = claude_chat::url_for(&cwd, &start);
                self.make_browser(&url, window, cx)
            }
            Surface::Browser(b) if b.read(cx).chat.is_some() => {
                let b = b.read(cx);
                let chat = b.chat.as_ref().unwrap();
                if chat.state == claude_chat::State::Running {
                    return warn("Claude is busy", busy, window, cx);
                }
                let command = claude_chat::terminal_command(&chat.settings());
                let mut opts = TerminalOpts::cwd(Some(chat.cwd.to_string_lossy().into_owned()));
                if let Some(dir) = settings::claude_config_dir(cx) {
                    opts.env.push((
                        "CLAUDE_CONFIG_DIR".into(),
                        dir.to_string_lossy().into_owned(),
                    ));
                }
                let term = self.make_terminal(ws_id, opts, window, cx);
                if let Surface::Terminal(t) = &term {
                    t.update(cx, |t, _| t.send(format!("{command}\r").as_bytes()));
                }
                term
            }
            _ => {
                return warn(
                    "Not a Claude Code tab",
                    "Switch from a terminal running Claude Code, or from a Claude tab.",
                    window,
                    cx,
                );
            }
        };
        let new_id = new.entity_id();
        let wi = self.active;
        for p in self.workspaces[wi].pinned.iter_mut().filter(|p| **p == id) {
            *p = new_id;
        }
        self.add_tab_to(wi, pane, new, true, window, cx);
        self.close_surface(id, window, cx);
    }

    fn add_link_surface(
        &mut self,
        wi: usize,
        pane: usize,
        surface: Surface,
        plugin_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match cx.global::<settings::Settings>().panes.open_links_in {
            settings::OpenLinksIn::SamePane => {
                self.add_tab_to(wi, pane, surface, true, window, cx);
            }
            settings::OpenLinksIn::RightPane => {
                let to = self.workspaces[wi].root.neighbor(pane, Dir::Right);
                self.add_tab_to(wi, to.unwrap_or(pane), surface, true, window, cx);
            }
            settings::OpenLinksIn::NewPane => {
                let ws = &self.workspaces[wi];
                let right = ws.root.neighbor(pane, Dir::Right).filter(|&r| {
                    ws.panes()
                        .find(|p| p.id == r)
                        .and_then(|p| p.active_surface())
                        .is_some_and(|s| match plugin_id {
                            Some(id) => s.is_plugin(id),
                            None => s.is_browser(cx),
                        })
                });
                match right {
                    Some(r) => self.add_tab_to(wi, r, surface, true, window, cx),
                    None => {
                        self.split_pane(
                            wi,
                            pane,
                            Axis::Horizontal,
                            false,
                            surface,
                            true,
                            window,
                            cx,
                        );
                    }
                }
            }
        }
    }

    /// ⌘-click on a terminal link: web URLs open in a browser tab in the
    /// terminal's pane (with `panes.openLinksIn: "newPane"`, to the right of
    /// it, a new tab there if that pane already shows one; with
    /// `"rightPane"`, a new tab in the pane to the right whatever it shows,
    /// or the terminal's own pane when there's none), and
    /// so do Markdown files, as Markdown tabs; other local files and folders
    /// open with their default app, and anything that could run code only
    /// in Finder (see `link::local`). Other schemes do nothing.
    fn open_link(
        &mut self,
        from: EntityId,
        target: link::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let url = match target {
            link::Target::Url(u) if u.starts_with("http://") || u.starts_with("https://") => u,
            other => {
                let mut open = std::process::Command::new("/usr/bin/open");
                match link::local(&other) {
                    Some(link::Local::Open(p)) if markdown::is_markdown(&p) && p.is_file() => {
                        markdown::url_for(&p)
                    }
                    Some(link::Local::Open(p)) => {
                        let _ = open.arg(p).spawn();
                        return;
                    }
                    Some(link::Local::Reveal(p)) => {
                        let _ = open.arg("-R").arg(p).spawn();
                        return;
                    }
                    None => return,
                }
            }
        };
        let Some(wi) = self.workspaces.iter().position(|w| w.contains(from)) else {
            return;
        };
        let ws = &self.workspaces[wi];
        let Some(pane) = ws
            .panes()
            .find(|p| p.tabs.iter().any(|s| s.entity_id() == from))
            .map(|p| p.id)
        else {
            return;
        };
        // A link a plugin shows itself (a GitLab merge request) opens as its
        // tab, where a browser would: in a pane of those to the right.
        let claimed = plugins::claiming(&url, cx);
        let plugin_id = claimed.map(|p| p.id);
        let surface = match claimed
            .map(|p| self.make_plugin(p.id, &serde_json::json!({ "url": url }), window, cx))
        {
            Some(Ok(s)) => s,
            _ if self.open_in_system_browser(&url, window, cx) => return,
            // It couldn't: the page, as before.
            _ => self.make_browser(&url, window, cx),
        };
        self.add_link_surface(wi, pane, surface, plugin_id, window, cx);
    }

    /// A new browser tab for `url` right after surface `from`, in its pane.
    fn open_tab_beside(
        &mut self,
        from: EntityId,
        url: &str,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((wi, pane)) = self.workspaces.iter().enumerate().find_map(|(wi, ws)| {
            ws.panes()
                .find(|p| p.tabs.iter().any(|s| s.entity_id() == from))
                .map(|p| (wi, p.id))
        }) else {
            return;
        };
        let claimed = plugins::claiming(url, cx)
            .map(|p| self.make_plugin(p.id, &serde_json::json!({ "url": url }), window, cx));
        let surface = match claimed {
            Some(Ok(s)) => s,
            _ if self.open_in_system_browser(url, window, cx) => return,
            _ => self.make_browser(url, window, cx),
        };
        self.add_tab_to(wi, pane, surface, focus, window, cx);
        cx.notify();
    }

    /// Make the pane containing `id` the focused pane (and select its tab).
    fn focus_surface(&mut self, id: EntityId, cx: &mut Context<Self>) {
        for (wi, ws) in self.workspaces.iter_mut().enumerate() {
            let hit = ws.panes().find_map(|p| {
                p.tabs
                    .iter()
                    .position(|s| s.entity_id() == id)
                    .map(|t| (p.id, t))
            });
            if let Some((pane, tab)) = hit {
                ws.focused_pane = pane;
                if let Some(p) = ws.pane_mut(pane) {
                    p.active = tab;
                }
                ws.reveal_focus();
                if wi == self.active {
                    cx.notify();
                }
                return;
            }
        }
    }

    fn close_surface(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        // A hidden pinned tab: out of the list, with nothing on screen to fix.
        if let Some(wi) = self
            .workspaces
            .iter()
            .position(|w| w.hidden_index(id).is_some())
        {
            self.forget_notifications(id);
            self.forget_status(id);
            self.surface_refs.remove(&id);
            let ws = &mut self.workspaces[wi];
            ws.pinned.retain(|p| *p != id);
            let h = ws.hidden.remove(ws.hidden_index(id).unwrap());
            match h.surface {
                Surface::Terminal(t) => t.update(cx, |t, _| t.close()),
                Surface::Browser(b) => b.update(cx, |b, cx| b.set_shown(false, cx)),
                Surface::Plugin(_) => {}
            }
            cx.notify();
            return;
        }
        let Some(wi) = self.workspaces.iter().position(|w| w.contains(id)) else {
            return;
        };
        self.forget_notifications(id);
        self.forget_status(id);
        self.agent_pending.remove(&id);
        let ws = &mut self.workspaces[wi];
        ws.pinned.retain(|p| *p != id);
        self.surface_refs.remove(&id);
        let pane_id = ws
            .panes()
            .find(|p| p.tabs.iter().any(|s| s.entity_id() == id))
            .map(|p| p.id)
            .unwrap();
        let pane = ws.pane_mut(pane_id).unwrap();
        let idx = pane.tabs.iter().position(|s| s.entity_id() == id).unwrap();
        if let Surface::Terminal(t) = pane.tabs.remove(idx) {
            t.update(cx, |t, _| t.close());
        }
        if pane.active >= pane.tabs.len() {
            pane.active = pane.tabs.len().saturating_sub(1);
        } else if idx < pane.active {
            pane.active -= 1;
        }
        // Last pane in the workspace: closing it closes the workspace.
        if pane.tabs.is_empty() && !ws.remove_pane(pane_id) {
            self.close_workspace(wi, window, cx);
            return;
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    /// A close the user asked for: if it would end a Claude Code session,
    /// confirm first, as cmux does.
    fn request_close_surface(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        self.request_close(id, false, window, cx)
    }

    /// ⌘W on a workspace's last tab with
    /// `app.keepWorkspaceOpenWhenClosingLastSurface`: a fresh terminal in
    /// the same directory takes its place, so the workspace stays.
    fn request_replace_last_surface(
        &mut self,
        id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_close(id, true, window, cx)
    }

    /// Close tab `id`, first opening a terminal beside it with `replace`.
    fn close_or_replace(
        &mut self,
        id: EntityId,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if replace && let Some(wi) = self.workspaces.iter().position(|w| w.contains(id)) {
            let ws = &self.workspaces[wi];
            let (pane, _, _) = ws.tab_position(id).unwrap();
            let cwd = ws.cwd(cx);
            let term = self.make_terminal(ws.id, TerminalOpts::cwd(cwd), window, cx);
            self.add_tab_to(wi, pane, term, true, window, cx);
        }
        self.close_surface(id, window, cx)
    }

    fn request_close(
        &mut self,
        id: EntityId,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A pinned tab is kept: it leaves the layout, still running.
        if self
            .workspaces
            .iter()
            .any(|w| w.is_pinned(id) && w.contains(id))
        {
            return self.hide_tab(id, window, cx);
        }
        let claude = self.workspaces.iter().any(|ws| {
            ws.panes().any(|p| {
                p.tabs
                    .iter()
                    .any(|s| s.entity_id() == id && surface_has_claude(s, cx))
            })
        });
        if !claude {
            return self.close_or_replace(id, replace, window, cx);
        }
        let rx = alert::confirm(
            window,
            cx,
            alert::Confirm {
                message: "Close tab?",
                info: "Claude Code is running in this tab. Closing it will end the session.",
                button: "Close",
                suppress: "Don't ask again",
                skip_key: SKIP_CLOSE_CLAUDE_KEY,
            },
        );
        cx.spawn_in(window, async move |this, cx| {
            if rx.await == Ok(true) {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.close_or_replace(id, replace, window, cx)
                });
            }
        })
        .detach();
    }

    /// Like `request_close_surface`, for a whole workspace.
    pub(crate) fn request_close_workspace(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.workspaces.get(index) else {
            return;
        };
        let ws_id = ws.id;
        let claude = ws
            .panes()
            .any(|p| p.tabs.iter().any(|s| surface_has_claude(s, cx)))
            || ws.hidden.iter().any(|h| surface_has_claude(&h.surface, cx));
        if let Some(wt) = ws.worktree.clone() {
            let mr_merged = self
                .effective_mr_key(ws, cx)
                .and_then(|k| {
                    gitlab::store(cx)
                        .read(cx)
                        .mrs
                        .get(&k)
                        .and_then(|m| m.light.as_ref())
                        .map(|l| l.state == "merged")
                })
                .unwrap_or(false);
            let wt_path = std::path::PathBuf::from(&wt.path);
            let base_ref = wt.base_ref.clone();
            let repo_path = std::path::PathBuf::from(&wt.repo_path);
            let inspect = cx
                .background_executor()
                .spawn(async move { abromux_core::worktree::inspect(&wt_path, &base_ref) });
            cx.spawn_in(window, async move |this, cx| {
                let status = inspect.await;
                let _ = this.update_in(cx, |_this, window, cx| {
                    let mut notes = Vec::new();
                    if status.dirty_files > 0 {
                        notes.push(format!("{} uncommitted file(s)", status.dirty_files));
                    }
                    if status.unpushed_commits > 0 {
                        notes.push(format!("{} unpushed commit(s)", status.unpushed_commits));
                    }
                    if status.detached_commits_ahead > 0 {
                        notes.push(format!(
                            "{} detached commit(s) ahead of {}",
                            status.detached_commits_ahead, wt.base_ref
                        ));
                    }
                    if claude {
                        notes.push("Claude Code is running".into());
                    }
                    let has_unsaved = status.has_unsaved_work();
                    let info = if notes.is_empty() {
                        if mr_merged {
                            format!(
                                "No uncommitted changes. Linked MR is merged.\n{}",
                                tilde(&wt.path)
                            )
                        } else {
                            format!("No uncommitted changes.\n{}", tilde(&wt.path))
                        }
                    } else {
                        format!("⚠ {}\n{}", notes.join(" · "), tilde(&wt.path))
                    };
                    let rx = alert::choose(
                        window,
                        cx,
                        alert::Choice {
                            message: "Close worktree workspace?",
                            info: &info,
                            primary: "Close & Delete Worktree",
                            secondary: "Just Close (Keep Worktree)",
                            cancel: "Cancel",
                            destructive_primary: has_unsaved,
                        },
                    );
                    cx.spawn_in(window, async move |this, cx| {
                        let Ok(choice) = rx.await else {
                            return;
                        };
                        match choice {
                            alert::ChoiceAnswer::Cancel => {}
                            alert::ChoiceAnswer::Secondary => {
                                let _ = this.update_in(cx, |this, window, cx| {
                                    if let Some(i) = this.ws_index(ws_id) {
                                        this.close_workspace(i, window, cx);
                                    }
                                });
                            }
                            alert::ChoiceAnswer::Primary => {
                                let wt_del = std::path::PathBuf::from(&wt.path);
                                let _ = this.update_in(cx, |this, window, cx| {
                                    if let Some(i) = this.ws_index(ws_id) {
                                        this.close_workspace(i, window, cx);
                                    }
                                });
                                let del = cx.background_executor().spawn(async move {
                                    abromux_core::worktree::remove(&wt_del, &repo_path, true)
                                });
                                if let Err(err) = del.await {
                                    let _ = this.update_in(cx, |_, window, cx| {
                                        window.push_notification(
                                            Notification::error(err)
                                                .title("Couldn't delete worktree"),
                                            cx,
                                        );
                                    });
                                }
                            }
                        }
                    })
                    .detach();
                });
            })
            .detach();
            return;
        }
        if !claude {
            return self.close_workspace(index, window, cx);
        }
        let rx = alert::confirm(
            window,
            cx,
            alert::Confirm {
                message: "Close workspace?",
                info: "Claude Code is running in this workspace. Closing it will close all of its panels and end the session.",
                button: "Close",
                suppress: "Don't ask again",
                skip_key: SKIP_CLOSE_CLAUDE_KEY,
            },
        );
        cx.spawn_in(window, async move |this, cx| {
            if rx.await == Ok(true) {
                let _ = this.update_in(cx, |this, window, cx| {
                    // Indices may have moved while the sheet was up.
                    if let Some(i) = this.ws_index(ws_id) {
                        this.close_workspace(i, window, cx)
                    }
                });
            }
        })
        .detach();
    }

    /// Open or focus a Jira ticket tab in the active workspace, respecting `panes.openLinksIn`.
    pub(crate) fn open_jira_ticket(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(url) = jira::jira_url_for(key, cx) else {
            window.push_notification(
                Notification::info("Set your Jira host in Settings › Jira to open tickets.")
                    .title(format!("Jira ticket {key}")),
                cx,
            );
            return;
        };
        let needle = format!("/browse/{}", key.to_ascii_lowercase());
        let existing = self.workspaces[self.active]
            .all_surfaces()
            .find_map(|s| match s {
                Surface::Browser(b) if b.read(cx).url.to_ascii_lowercase().contains(&needle) => {
                    Some(b.entity_id())
                }
                _ => None,
            });
        if let Some(id) = existing {
            self.reveal_tab(id, window, cx);
            return;
        }
        if self.open_in_system_browser(&url, window, cx) {
            return;
        }
        let wi = self.active;
        let pane = self.workspaces[wi].focused_pane;
        let surface = self.make_browser(&url, window, cx);
        self.add_link_surface(wi, pane, surface, None, window, cx);
    }

    /// Open or focus a worktree's GitLab merge request, respecting `gitlab.enabled`,
    /// `gitlab.openLinks`, and `panes.openLinksIn`.
    pub(crate) fn open_worktree_mr(
        &mut self,
        key: abromux_core::links::MrKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wi = self.active;
        if plugins::opens_links("gitlab", cx) {
            let st = gitlab::store(cx).read(cx);
            let url = st.web_url(&key);
            let existing = self.workspaces[wi]
                .all_surfaces()
                .find(|s| gitlab::views::tab_mr(s, st, cx).as_ref() == Some(&key))
                .map(|s| s.entity_id());
            if let Some(id) = existing {
                self.reveal_tab(id, window, cx);
                return;
            }
            let pane = self.workspaces[wi].focused_pane;
            match self.make_plugin("gitlab", &serde_json::json!({ "url": url }), window, cx) {
                Ok(surface) => {
                    self.add_link_surface(wi, pane, surface, Some("gitlab"), window, cx);
                }
                Err(e) => {
                    window.push_notification(Notification::error(format!("{e:#}")), cx);
                }
            }
            return;
        }

        let Some(url) = self.mr_web_url(&self.workspaces[wi], &key, cx) else {
            window.push_notification(
                Notification::info(
                    "Set GitLab host or link the full MR URL to open it in a browser.",
                )
                .title(key.reference()),
                cx,
            );
            return;
        };
        let needle = format!("/{}/-/merge_requests/{}", key.project, key.iid).to_ascii_lowercase();
        let existing = self.workspaces[wi].all_surfaces().find_map(|s| match s {
            Surface::Browser(b) if b.read(cx).url.to_ascii_lowercase().contains(&needle) => {
                Some(b.entity_id())
            }
            _ => None,
        });
        if let Some(id) = existing {
            self.reveal_tab(id, window, cx);
            return;
        }
        if self.open_in_system_browser(&url, window, cx) {
            return;
        }
        let pane = self.workspaces[wi].focused_pane;
        let surface = self.make_browser(&url, window, cx);
        self.add_link_surface(wi, pane, surface, None, window, cx);
    }

    pub(crate) fn prompt_link_jira(
        &mut self,
        ws_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.workspaces.get(ws_index) else {
            return;
        };
        let ws_id = ws.id;
        let current = self.effective_jira_key(ws, cx);
        let from_clip = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .and_then(|t| Self::parse_jira_input(&t, cx));
        let prefill = from_clip.or(current);
        let (tx, rx) = futures::channel::oneshot::channel();
        self.open_prompt(
            palette::Prompt {
                id: 0,
                title: "Link Jira Ticket (e.g. PAY-1423 or URL; empty to reset to auto)".into(),
                pick: false,
                allow_other: false,
                confirm: Some("Link Ticket".into()),
                answer: Some(tx),
            },
            vec![],
            Some("PAY-1423 or https://.../browse/PAY-1423".into()),
            prefill,
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(val) = rx.await else { return };
            let raw = val["answer"].as_str().unwrap_or("").trim().to_string();
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(i) = this.ws_index(ws_id) else {
                    return;
                };
                if raw.is_empty() {
                    this.workspaces[i].jira_key = None;
                } else if let Some(key) = Self::parse_jira_input(&raw, cx) {
                    this.workspaces[i].jira_key = Some(key);
                } else {
                    window.push_notification(
                        Notification::warning("Enter a Jira key like PAY-1423 or a ticket URL."),
                        cx,
                    );
                    return;
                }
                this.sync_jira_watched(cx);
                jira::store(cx).update(cx, |s, cx| s.refresh_now(cx));
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn prompt_link_mr(
        &mut self,
        ws_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.workspaces.get(ws_index) else {
            return;
        };
        let ws_id = ws.id;
        let items: Vec<palette::PromptItem> = {
            let st = gitlab::store(cx).read(cx);
            let mut list: Vec<_> = st.mrs.iter().collect();
            list.sort_by(|(ka, a), (kb, b)| {
                b.inspected_at
                    .cmp(&a.inspected_at)
                    .then_with(|| b.roles.any().cmp(&a.roles.any()))
                    .then_with(|| ka.cmp(kb))
            });
            list.into_iter()
                .map(|(k, mr)| {
                    let title = mr
                        .light
                        .as_ref()
                        .map(|l| l.title.clone())
                        .unwrap_or_else(|| k.reference());
                    let sub = mr
                        .light
                        .as_ref()
                        .map(|l| format!("{} · {} · {}", k.reference(), l.source_branch, l.author));
                    (k.reference(), title, sub, None)
                })
                .collect()
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        self.open_prompt(
            palette::Prompt {
                id: 0,
                title: "Link Merge Request (pick or paste URL / group/project!12)".into(),
                pick: true,
                allow_other: true,
                confirm: Some("Link MR".into()),
                answer: Some(tx),
            },
            items,
            Some("Search merge requests or paste URL…".into()),
            None,
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(val) = rx.await else { return };
            let raw = val["answer"]
                .as_str()
                .or_else(|| val["answer"]["text"].as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(i) = this.ws_index(ws_id) else {
                    return;
                };
                if let Some(key) = abromux_core::links::MrKey::parse(&raw) {
                    let stored = if raw.starts_with("http://") || raw.starts_with("https://") {
                        raw
                    } else {
                        key.reference()
                    };
                    this.workspaces[i].mr_key = Some(stored);
                    this.sync_jira_watched(cx);
                    cx.notify();
                } else if !raw.is_empty() {
                    window.push_notification(
                        Notification::warning("Expected a GitLab MR URL or group/project!12"),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    // ---- workspaces -----------------------------------------------------

    fn ws(&self) -> &Workspace {
        &self.workspaces[self.active]
    }

    fn new_workspace(&mut self, cwd: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.create_workspace(cwd, true, window, cx);
    }

    /// A workspace, or a terminal tab beside the focused one, on the
    /// abromux server at `host` (Settings › Servers, the palette).
    /// Open the workspaces the server at `host` keeps for this app (what the
    /// app last told it: crate::control_link) that aren't open here: after
    /// the session here was lost, or on another Mac. Their terminals are
    /// taken back from the server, running as they were.
    fn open_from_server(&mut self, host: String, window: &mut Window, cx: &mut Context<Self>) {
        let open: std::collections::HashSet<String> = self
            .workspaces
            .iter()
            .flat_map(|w| w.panes().flat_map(|p| p.tabs.iter()))
            .filter_map(|s| match s {
                Surface::Terminal(t) => t.read(cx).held_id(),
                _ => None,
            })
            .collect();
        let fetch = cx
            .background_executor()
            .spawn(async move { servers::fetch_workspaces(&host) });
        cx.spawn_in(window, async move |this, cx| {
            let states = fetch.await;
            let _ = this.update_in(cx, |this, window, cx| match states {
                Ok(states) => {
                    let new: Vec<_> = states
                        .into_iter()
                        .filter(|w| w.root.held_ids().iter().all(|id| !open.contains(id)))
                        .collect();
                    if new.is_empty() {
                        window.push_notification(
                            Notification::info("Every workspace it keeps is open here."),
                            cx,
                        );
                    } else {
                        this.add_workspaces(new, &[], window, cx);
                        cx.notify();
                    }
                }
                Err(e) => window.push_notification(
                    Notification::error(e).title("Couldn't open its workspaces"),
                    cx,
                ),
            });
        })
        .detach();
    }

    fn on_server(&mut self, host: String, tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        if tab {
            let ws = self.ws().id;
            let opts = TerminalOpts {
                host: Some(host),
                ..Default::default()
            };
            let s = self.make_terminal(ws, opts, window, cx);
            self.add_tab(s, window, cx);
        } else {
            self.building_host = Some(host.clone());
            let wi = self.create_workspace(None, true, window, cx);
            self.building_host = None;
            self.workspaces[wi].host = Some(host);
            self.join_server_group(wi, cx);
        }
        cx.notify();
    }

    /// ⌘N: a new workspace in the focused terminal's directory, unless
    /// `app.workspaceInheritWorkingDirectory` is off.
    fn new_workspace_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let inherit = cx
            .global::<settings::Settings>()
            .app
            .workspace_inherit_working_directory;
        let cwd = inherit.then(|| self.focused_cwd(cx)).flatten();
        self.new_workspace(cwd, window, cx)
    }

    /// Returns the new workspace's index.
    fn create_workspace(
        &mut self,
        cwd: Option<String>,
        select: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        self.next_ws += 1;
        let id = self.next_ws;
        let surface = self.make_terminal(id, TerminalOpts::cwd(cwd), window, cx);
        let pane = Pane {
            id: self.pane_id(),
            tabs: vec![surface],
            active: 0,
        };
        let focused = pane.id;
        let ws = Workspace::new(id, None, Node::Leaf(pane), focused);
        let to = self.new_workspace_slot(cx);
        let index = self.insert_workspace(to, ws);
        if select {
            self.select_workspace(index, window, cx);
        }
        cx.notify();
        index
    }

    /// Put `ws` at `to`, unfolding the groups it's in and keeping the
    /// selected workspace selected. Returns its index.
    fn insert_workspace(&mut self, to: workspace::Place, ws: Workspace) -> usize {
        let id = ws.id;
        let active = self.workspaces.get(self.active).map(|w| w.id);
        self.workspaces.push(ws);
        let row = workspace::Row::Workspace(id);
        workspace::place(&mut self.workspaces, &mut self.groups, row, to);
        workspace::tidy_groups(&mut self.workspaces, &mut self.groups);
        self.unfold_group(workspace::parent_of(&self.workspaces, &self.groups, row));
        if let Some(i) = active.and_then(|id| self.ws_index(id)) {
            self.active = i;
        }
        self.ws_index(id).unwrap_or(0)
    }

    fn close_workspace(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.workspaces.len() {
            return;
        }
        let ws = self.workspaces.remove(index);
        self.forwards.remove(&ws.id);
        // Hide any webviews before they drop so nothing lingers on screen.
        // Hidden pinned tabs go with it.
        for s in ws.all_surfaces() {
            let id = s.entity_id();
            self.surface_refs.remove(&id);
            self.forget_notifications(id);
            self.forget_status(id);
            self.agent_pending.remove(&id);
            match s {
                Surface::Browser(b) => b.update(cx, |b, cx| b.set_shown(false, cx)),
                Surface::Terminal(t) => t.update(cx, |t, _| t.close()),
                Surface::Plugin(_) => {}
            }
        }
        if self.workspaces.is_empty() {
            self.new_workspace(None, window, cx);
            return;
        }
        if self.active > index || self.active >= self.workspaces.len() {
            self.active = self.active.saturating_sub(1);
        }
        workspace::tidy_groups(&mut self.workspaces, &mut self.groups);
        self.focus_active(window, cx);
        cx.notify();
    }

    fn current_location(&self) -> Option<(usize, EntityId)> {
        let ws = self.workspaces.get(self.active)?;
        let sid = ws.focused_surface()?.entity_id();
        Some((ws.id, sid))
    }

    /// Record the current `(workspace_id, surface_id)` before jumping elsewhere
    /// so `NavigateBack` / `NavigateForward` can return right here.
    pub(crate) fn record_nav(&mut self) {
        if self.navigating {
            return;
        }
        let Some(loc) = self.current_location() else {
            return;
        };
        if self.nav_back.last() != Some(&loc) {
            self.nav_back.push(loc);
            if self.nav_back.len() > 50 {
                self.nav_back.remove(0);
            }
        }
        self.nav_forward.clear();
    }

    fn navigate_history(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.current_location();
        let target = loop {
            let pop = if forward {
                self.nav_forward.pop()
            } else {
                self.nav_back.pop()
            };
            let Some((ws_id, sid)) = pop else {
                return;
            };
            if Some((ws_id, sid)) == cur {
                continue;
            }
            let alive = self.workspaces.iter().any(|w| w.id == ws_id && w.owns(sid));
            if alive {
                break (ws_id, sid);
            }
        };
        if let Some(cur) = cur {
            let dest = if forward {
                &mut self.nav_back
            } else {
                &mut self.nav_forward
            };
            if dest.last() != Some(&cur) {
                dest.push(cur);
                if dest.len() > 50 {
                    dest.remove(0);
                }
            }
        }
        self.navigating = true;
        self.show_hidden(target.1, false, window, cx);
        if let Some(wi) = self.ws_index(target.0) {
            self.focus_surface(target.1, cx);
            self.select_workspace(wi, window, cx);
        }
        self.navigating = false;
    }

    /// ⌘1–⌘8, ⌘9 for the last: the workspace with that digit, or the
    /// Activity view's row while it's open.
    fn select_digit(&mut self, digit: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.activity_shown() {
            self.open_activity_row(digit, window, cx);
        } else if digit == 9 {
            self.select_workspace(self.workspaces.len().saturating_sub(1), window, cx);
        } else {
            self.select_workspace(digit - 1, window, cx);
        }
    }

    fn select_workspace(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.workspaces.len() {
            if index != self.active {
                self.record_nav();
            }
            self.active = index;
            self.reveal_active.set(true);
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    fn start_rename(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws) = self.workspaces.get(index) else {
            return;
        };
        let (id, name) = (ws.id, ws.name(cx));
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        cx.subscribe_in(
            &input,
            window,
            move |this, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => {
                    let name = one_line(&input.read(cx).value());
                    if let Some(ws) = this.workspaces.iter_mut().find(|w| w.id == id) {
                        if name.is_empty() {
                            // Back to following the terminal's title.
                            ws.custom_name = None;
                            ws.auto_title = None;
                            ws.name_surface = None;
                            this.naming.remove(&id);
                        } else if name != ws.name(cx) {
                            ws.custom_name = Some(name);
                        }
                        // Left as shown, it keeps following whatever it followed.
                    }
                    this.renaming = None;
                    this.focus_active(window, cx);
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.renaming = None;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        abromux_platform::window::focus_gpui(window);
        focus_selected(&input, window, cx);
        self.renaming = Some((id, input));
        cx.notify();
    }

    /// Rename tab `id` inline in its tab bar. An empty name goes back to the
    /// program's title.
    fn start_tab_rename(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(surface) = self.find_tab(id) else {
            return;
        };
        let name = surface.title(cx);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        cx.subscribe_in(
            &input,
            window,
            move |this, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => {
                    let name = one_line(&input.read(cx).value());
                    if let Some(s) = this.find_tab(id) {
                        // Leaving the title as it was keeps it following the program.
                        let unchanged = s.custom_title(cx).is_none() && name == s.title(cx);
                        s.set_custom_title((!unchanged).then_some(name), cx);
                    }
                    this.renaming_tab = None;
                    this.focus_active(window, cx);
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.renaming_tab = None;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        abromux_platform::window::focus_gpui(window);
        focus_selected(&input, window, cx);
        self.renaming_tab = Some((id, input));
        cx.notify();
    }

    pub(crate) fn find_tab(&self, id: EntityId) -> Option<Surface> {
        self.workspaces
            .iter()
            .flat_map(|w| w.all_surfaces())
            .find(|s| s.entity_id() == id)
            .cloned()
    }

    fn focus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_webviews(cx);
        if let Some(s) = self
            .workspaces
            .get(self.active)
            .and_then(|w| w.focused_surface())
            .cloned()
        {
            // Defer so newly-created views have been laid out first.
            window.defer(cx, move |window, cx| s.focus(window, cx));
        }
    }

    // ---- panes ----------------------------------------------------------

    fn focused_cwd(&self, cx: &App) -> Option<String> {
        self.ws().cwd(cx)
    }

    /// Whether workspaces use the `panesInTabs` layout (`panes.layout`).
    fn panes_in_tabs(cx: &App) -> bool {
        cx.global::<settings::Settings>().panes.layout == settings::Layout::PanesInTabs
    }

    /// A new tab: a window tab (as Ghostty's ⌘T) holding `surface` alone, or
    /// in the tabs-inside-panes layout one in the focused pane.
    fn add_tab(&mut self, surface: Surface, window: &mut Window, cx: &mut Context<Self>) {
        if !Self::panes_in_tabs(cx) {
            let pane = self.ws().focused_pane;
            self.add_tab_to(self.active, pane, surface, true, window, cx);
            return;
        }
        let pane = Pane {
            id: self.pane_id(),
            tabs: vec![surface],
            active: 0,
        };
        self.workspaces[self.active].new_tab(pane);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Switch `panes.layout` between tabs inside panes and panes inside
    /// tabs, saved to the config file as Settings would.
    fn toggle_pane_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let to = if Self::panes_in_tabs(cx) {
            settings::Layout::TabsInPanes
        } else {
            settings::Layout::PanesInTabs
        };
        let value = (to != settings::Layout::default()).then(|| serde_json::json!(to.key()));
        match settings_window::save_key(&["panes", "layout"], value, cx) {
            Ok(()) => {
                self.migrate_layout(window, cx);
                window.push_notification(
                    Notification::info(match to {
                        settings::Layout::TabsInPanes => "Layout: tabs inside panes",
                        settings::Layout::PanesInTabs => "Layout: panes inside tabs",
                    }),
                    cx,
                );
            }
            Err(e) => {
                window.push_notification(Notification::error(e).title("Layout not changed"), cx)
            }
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Migrate open workspaces when `panes.layout` changes (`tabsInPanes` <->
    /// `panesInTabs`), preserving active screens and pane focus.
    fn migrate_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let layout = cx.global::<settings::Settings>().panes.layout;
        if layout == self.last_layout {
            return;
        }
        self.last_layout = layout;
        match layout {
            settings::Layout::TabsInPanes => {
                for ws in &mut self.workspaces {
                    ws.collapse_win_tabs();
                }
            }
            settings::Layout::PanesInTabs => {
                let next_pane = &mut self.next_pane;
                for ws in &mut self.workspaces {
                    ws.unpack_to_win_tabs(|| {
                        *next_pane += 1;
                        *next_pane
                    });
                }
            }
        }
        self.tab_drop = None;
        self.anim.focus = None;
        self.anim.zoom = None;
        self.anim.opening.clear();
        self.anim.closing.clear();
        self.sync_webviews(cx);
        self.focus_active(window, cx);
        self.persist(window, cx);
        cx.notify();
    }

    /// Show window tab `i` of the selected workspace.
    fn select_win_tab(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspaces[self.active].activate_tab(i) {
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    /// Close window tab `i`: every tab in its panes, confirming as ⌘W does.
    fn close_win_tab(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let ws = &self.workspaces[self.active];
        let Some(root) = ws.tab_root(i) else {
            return;
        };
        let ids: Vec<EntityId> = root
            .panes()
            .flat_map(|p| p.tabs.iter().map(Surface::entity_id))
            .collect();
        for id in ids {
            self.request_close_surface(id, window, cx);
        }
    }

    /// Insert `surface` after the active tab of pane `pane_id` in workspace `wi`.
    fn add_tab_to(
        &mut self,
        wi: usize,
        pane_id: usize,
        surface: Surface,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ws = &mut self.workspaces[wi];
        let Some(pane) = ws.pane_mut(pane_id) else {
            return;
        };
        let at = (pane.active + 1).min(pane.tabs.len());
        pane.tabs.insert(at, surface);
        if focus {
            pane.active = at;
            ws.focused_pane = pane_id;
            if wi == self.active {
                self.focus_active(window, cx);
            }
        }
        cx.notify();
    }

    fn split(&mut self, axis: Axis, browser: bool, window: &mut Window, cx: &mut Context<Self>) {
        let surface = if browser {
            self.make_browser(DEFAULT_URL, window, cx)
        } else {
            let cwd = self.focused_cwd(cx);
            let ws = self.ws().id;
            self.make_terminal(ws, TerminalOpts::cwd(cwd), window, cx)
        };
        let pane = self.ws().focused_pane;
        self.split_pane(self.active, pane, axis, false, surface, true, window, cx);
    }

    /// Split pane `pane_id` of workspace `wi`, putting `surface` in the new
    /// pane (left/up of it with `before`). Returns the new pane's id.
    #[allow(clippy::too_many_arguments)]
    fn split_pane(
        &mut self,
        wi: usize,
        pane_id: usize,
        axis: Axis,
        before: bool,
        surface: Surface,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let pane = Pane {
            id: self.pane_id(),
            tabs: vec![surface],
            active: 0,
        };
        let (new_id, split_id) = (pane.id, self.id());
        let ws = &mut self.workspaces[wi];
        ws.split_pane_node(pane_id, axis, before, pane, split_id)
            .ok()?;
        if focus {
            ws.focused_pane = new_id;
            ws.reveal_focus();
            if wi == self.active {
                self.focus_active(window, cx);
            }
        }
        cx.notify();
        Some(new_id)
    }

    fn move_tab(&mut self, id: EntityId, to: TabDrop, window: &mut Window, cx: &mut Context<Self>) {
        let (pane, split) = (self.pane_id(), self.id());
        if self.workspaces[self.active].move_tab(id, to, pane, split) {
            self.focus_active(window, cx);
        }
        self.tab_drop = None;
        cx.notify();
    }

    /// A tab dragged over pane `pane_id`'s content (`ev.bounds`): near the
    /// pane area's outer edge it splits the whole workspace, near the pane's
    /// own edge it splits the pane, and in the middle it joins its tabs.
    fn drag_over_pane(
        &mut self,
        pane_id: usize,
        ev: &DragMoveEvent<DraggedTab>,
        cx: &mut Context<Self>,
    ) {
        let (b, pos) = (ev.bounds, ev.event.position);
        if !b.contains(&pos) {
            if self.tab_drop.is_some_and(|(over, ..)| over == pane_id) {
                self.tab_drop = None;
                cx.notify();
            }
            return;
        }
        let ws = self.ws();
        let id = ev.drag(cx).sid;
        let half = |r: Bounds<Pixels>, dir: Dir| {
            let (w, h) = (r.size.width / 2., r.size.height / 2.);
            match dir {
                Dir::Left => Bounds::new(r.origin, size(w, r.size.height)),
                Dir::Right => {
                    Bounds::new(point(r.origin.x + w, r.origin.y), size(w, r.size.height))
                }
                Dir::Up => Bounds::new(r.origin, size(r.size.width, h)),
                Dir::Down => Bounds::new(point(r.origin.x, r.origin.y + h), size(r.size.width, h)),
            }
        };
        let m = self.main_bounds.get();
        // The top band starts below the top row's tab bars when the hovered
        // pane shows one.
        let has_bar =
            !Self::panes_in_tabs(cx) || ws.pane(pane_id).is_some_and(|p| p.tabs.len() > 1);
        let edge = [
            (Dir::Left, f32::from(pos.x - m.left())),
            (Dir::Right, f32::from(m.right() - pos.x)),
            (
                Dir::Up,
                f32::from(pos.y - m.top())
                    - if has_bar {
                        TABBAR_H * cx.global::<settings::Settings>().panes.tab_scale()
                    } else {
                        0.
                    },
            ),
            (Dir::Down, f32::from(m.bottom() - pos.y)),
        ]
        .into_iter()
        .filter(|&(_, d)| d < DROP_EDGE)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(dir, _)| dir)
        .filter(|&dir| ws.shown_panes().count() > 1 && ws.accepts(id, TabDrop::Edge(dir)));
        let target = if let Some(dir) = edge {
            Some((TabDrop::Edge(dir), half(m, dir)))
        } else {
            let fx = (pos.x - b.left()) / b.size.width;
            let fy = (pos.y - b.top()) / b.size.height;
            let (dir, d) = [
                (Dir::Left, fx),
                (Dir::Right, 1. - fx),
                (Dir::Up, fy),
                (Dir::Down, 1. - fy),
            ]
            .into_iter()
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
            let to = if d < 0.3 {
                TabDrop::Split { pane: pane_id, dir }
            } else {
                TabDrop::Tabs {
                    pane: pane_id,
                    index: usize::MAX,
                }
            };
            let rect = if d < 0.3 { half(b, dir) } else { b };
            ws.accepts(id, to).then_some((to, rect))
        };
        let next = target.map(|(to, rect)| (pane_id, to, rect));
        if next != self.tab_drop {
            self.tab_drop = next;
            cx.notify();
        }
    }

    fn cycle_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let tabs_mode = Self::panes_in_tabs(cx);
        let ws = &mut self.workspaces[self.active];
        let n = ws.tab_count();
        if n > 1 && tabs_mode {
            let to = (ws.active_tab as isize + delta).rem_euclid(n as isize) as usize;
            self.select_win_tab(to, window, cx);
            return;
        }
        if let Some(p) = ws.pane_mut(ws.focused_pane)
            && !p.tabs.is_empty()
        {
            p.active = (p.active as isize + delta).rem_euclid(p.tabs.len() as isize) as usize;
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    /// ⌃1–8 select that tab of the focused pane, ⌃9 the last one.
    fn select_tab(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let tabs_mode = Self::panes_in_tabs(cx);
        let ws = &mut self.workspaces[self.active];
        let n = ws.tab_count();
        if n > 1 && tabs_mode {
            let i = index.unwrap_or(n - 1);
            if i < n {
                self.select_win_tab(i, window, cx);
            }
            return;
        }
        let Some(p) = ws.pane_mut(ws.focused_pane) else {
            return;
        };
        let i = index.unwrap_or(p.tabs.len().saturating_sub(1));
        if i < p.tabs.len() {
            p.active = i;
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    fn last_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let ws = &mut self.workspaces[self.active];
        let Some(id) = ws.last_pane() else {
            return false;
        };
        ws.focused_pane = id;
        self.focus_active(window, cx);
        cx.notify();
        true
    }

    fn swap_dir(&mut self, dir: Dir, window: &mut Window, cx: &mut Context<Self>) {
        let ws = &mut self.workspaces[self.active];
        if ws.swap_pane(ws.focused_pane, dir) {
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    /// `"commands"[index]` of the config file, or of the project file
    /// `project`, from the palette or its shortcut. A project command asks
    /// first until it's trusted as written; `confirm` asks every time.
    fn run_command(
        &mut self,
        index: usize,
        project: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (c, untrusted, base) = match &project {
            None => match cx.global::<settings::Settings>().commands.get(index) {
                Some(c) => (c.clone(), None, None),
                None => return,
            },
            Some(file) => match settings::read_project(file) {
                Ok(mut cmds) if index < cmds.len() => {
                    let (c, raw) = cmds.swap_remove(index);
                    let untrusted =
                        (!settings::is_trusted(file, &raw)).then(|| (file.clone(), raw));
                    let base = settings::project_root(file).to_path_buf();
                    (c, untrusted, Some(base))
                }
                Ok(_) => return,
                Err(e) => return window.push_notification(settings::error_notification(e), cx),
            },
        };
        if !c.confirm && untrusted.is_none() {
            return self.execute_command(c, base, window, cx);
        }
        let mut detail = c.describe();
        let message = match &untrusted {
            Some((file, _)) => {
                detail = format!(
                    "{detail}\n\nFrom {}. You're asked once for each project command, and again if it changes.",
                    tilde(&file.to_string_lossy())
                );
                format!("Run “{}” from this project?", c.title)
            }
            None => format!("Run “{}”?", c.title),
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some(&detail),
            &["Run", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            if let Some((file, raw)) = &untrusted {
                settings::trust(file, raw);
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.execute_command(c, base, window, cx)
            });
        })
        .detach();
    }

    /// A command's Lua script (`"script"` in a config file, or an init.lua
    /// action): `abromux do` in the background, acting on the focused tab as
    /// a script run in its terminal would. A relative path is the project's
    /// (`base`), else the config folder's. A failure shows its error.
    fn run_script(
        &mut self,
        c: &settings::Command,
        base: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(script) = &c.script else { return };
        let path = match script.strip_prefix("~/") {
            Some(rest) => paths::home().join(rest),
            None => {
                let p = std::path::PathBuf::from(script);
                let dir = base
                    .clone()
                    .or_else(|| settings::path().parent().map(std::path::Path::to_path_buf));
                match dir {
                    Some(d) if p.is_relative() => d.join(p),
                    _ => p,
                }
            }
        };
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("do").arg(&path);
        if let Some(a) = &c.action {
            cmd.args(["--action", a]);
        }
        if let Some(args) = &c.args {
            cmd.arg("--args")
                .arg(serde_json::Value::Object(args.clone()).to_string());
        }
        cmd.env("ABROMUX_ACTION_ORIGIN", "palette")
            .env("ABROMUX_WORKSPACE_ID", self.ws_ref(self.active));
        match self.ws().focused_surface() {
            Some(s) => cmd.env("ABROMUX_SURFACE_ID", self.sref(s)),
            None => cmd.env_remove("ABROMUX_SURFACE_ID"),
        };
        if let Some(sock) = &self.socket {
            cmd.env("ABROMUX_SOCKET_PATH", sock);
        }
        let cwd = self
            .focused_cwd(cx)
            .map(std::path::PathBuf::from)
            .or(base)
            .filter(|d| d.is_dir())
            .unwrap_or_else(paths::home);
        cmd.current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        let title = c.title.clone();
        let child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                let note = Notification::error(format!("{title}: {e}"));
                return window.push_notification(note, cx);
            }
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        // Waited for off the main thread: an action may ask a question in
        // the palette, or keep running with handlers.
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(out)) = rx.await else { return };
            if out.status.success() {
                return;
            }
            let err = String::from_utf8_lossy(&out.stderr);
            let lines: Vec<&str> = err.trim().lines().collect();
            let tail = lines[lines.len().saturating_sub(8)..].join("\n");
            let tail = tail.strip_prefix("abromux: ").unwrap_or(&tail).to_string();
            let _ = cx.update(|window, cx| {
                let note = Notification::error(tail)
                    .title(format!("{title} failed"))
                    .autohide(false);
                window.push_notification(note, cx);
            });
        })
        .detach();
    }

    /// Run `c`; `base` is its project's directory, which a script's path is
    /// relative to.
    fn execute_command(
        &mut self,
        c: settings::Command,
        base: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(url) = &c.url {
            let url = browser::normalize_url(url);
            if self.open_in_system_browser(&url, window, cx) {
                return;
            }
            let s = self.make_browser(&url, window, cx);
            return self.add_tab(s, window, cx);
        }
        if c.script.is_some() {
            return self.run_script(&c, base, window, cx);
        }
        let Some(run) = c.run else { return };
        let term = match self.ws().focused_surface() {
            Some(Surface::Terminal(t)) if !c.new_tab => t.clone(),
            // No terminal to type into: open one, as `newTab` does.
            _ => {
                let cwd = self.focused_cwd(cx);
                let ws = self.ws().id;
                let s = self.make_terminal(ws, TerminalOpts::cwd(cwd), window, cx);
                let Surface::Terminal(t) = &s else { return };
                let t = t.clone();
                self.add_tab(s, window, cx);
                t
            }
        };
        term.update(cx, |t, cx| {
            t.send(format!("{run}\r").as_bytes());
            cx.notify();
        });
    }

    fn focus_dir(&mut self, dir: Dir, window: &mut Window, cx: &mut Context<Self>) {
        let ws = &mut self.workspaces[self.active];
        if let Some(id) = ws.root.neighbor(ws.focused_pane, dir) {
            ws.focused_pane = id;
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    /// Move the divider of pane `pane`'s innermost split along `dir`'s axis
    /// by `px` toward `dir`, as tmux's `resize-pane` does. False if the pane
    /// has no such split.
    fn resize_pane(
        &mut self,
        wi: usize,
        pane: usize,
        dir: Dir,
        px: f32,
        cx: &mut Context<Self>,
    ) -> bool {
        let (axis, sign) = match dir {
            Dir::Left => (Axis::Horizontal, -1.),
            Dir::Right => (Axis::Horizontal, 1.),
            Dir::Up => (Axis::Vertical, -1.),
            Dir::Down => (Axis::Vertical, 1.),
        };
        let root = &mut self.workspaces[wi].root;
        let Some(id) = root.split_along(pane, axis) else {
            return false;
        };
        let Some(b) = self.split_bounds.borrow().get(&id).copied() else {
            return false;
        };
        let size = f32::from(if axis == Axis::Horizontal {
            b.size.width
        } else {
            b.size.height
        });
        let Some(ratio) = root.split_mut(id) else {
            return false;
        };
        *ratio = (*ratio + sign * px / size.max(1.)).clamp(0.1, 0.9);
        cx.notify();
        true
    }

    fn resize_focused(&mut self, dir: Dir, cx: &mut Context<Self>) {
        let (wi, pane) = (self.active, self.ws().focused_pane);
        let step = cx.global::<settings::Settings>().panes.resize_step;
        self.resize_pane(wi, pane, dir, step, cx);
    }

    /// ⌘⇧, and `abromux reload-config`: read the config file again. A file
    /// that doesn't parse keeps the current settings.
    fn reload_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (result, note) = match settings::load_app() {
            Ok(s) => {
                let note = settings::ignored_notification(&s).unwrap_or_else(|| {
                    Notification::success(format!(
                        "Reloaded {}",
                        tilde(&settings::path().to_string_lossy())
                    ))
                    .id::<settings::Settings>()
                });
                settings_window::apply(s, cx);
                (Ok(()), note)
            }
            Err(e) => (Err(e.clone()), settings::error_notification(e)),
        };
        window.push_notification(note, cx);
        cx.notify();
        result
    }

    /// The palette's "Persistence:" commands: write it to the config file
    /// and reload. New terminals use it; running ones keep theirs.
    fn set_persistence(
        &mut self,
        p: settings::Persistence,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(e) = settings::set_persistence(p) {
            window.push_notification(settings::error_notification(e), cx);
            return;
        }
        if self.reload_settings(window, cx).is_err() {
            return;
        }
        let note = format!("New terminals use {}", p.key());
        window.push_notification(
            Notification::success(note)
                .title("Persistence")
                .id::<settings::Persistence>(),
            cx,
        );
    }

    /// Start the animations for what changed since the last render: focus
    /// moving between panes, new panes, notification rings lighting up,
    /// and the sidebar shown or hidden. Each ends on a timer, which redraws
    /// without it.
    fn track_animations(&mut self, cx: &mut Context<Self>) {
        let focus = (self.active, self.ws().focused_pane);
        if let Some(prev) = self.anim.last_focus.replace(focus)
            && prev != focus
        {
            self.anim.focus = None;
            let ws = self.ws();
            let fades = prev.0 == focus.0
                && ws.zoom.is_none()
                && ws.shown_panes().count() > 1
                && ws.shown_panes().any(|p| p.id == prev.1);
            if let Some(m) = motion::current(motion::Kind::Focus, cx).filter(|_| fades) {
                let n = self.anim.next();
                self.anim.focus = Some(FocusFade {
                    from: prev.1,
                    to: focus.1,
                    n,
                    motion: m,
                });
                self.expire(m.duration, cx, move |a| {
                    if a.focus.is_some_and(|f| f.n == n) {
                        a.focus = None;
                    }
                });
            }
        }

        let (mut panes, mut rings) = (HashSet::new(), HashSet::new());
        for p in self.workspaces.iter().flat_map(|w| w.panes()) {
            panes.insert(p.id);
            if p.tabs.iter().any(|s| self.surface_unread(s.entity_id())) {
                rings.insert(p.id);
            }
        }
        // Not on the first render: what's there at launch is just there.
        let new: Vec<usize> = match &self.anim.seen_panes {
            Some(seen) => panes.difference(seen).copied().collect(),
            None => vec![],
        };
        let lit: Vec<usize> = match &self.anim.ringed {
            Some(old) => rings.difference(old).copied().collect(),
            None => vec![],
        };
        self.anim.pulses.retain(|id, _| rings.contains(id));
        self.track_splits(&panes, &new, cx);
        self.anim.seen_panes = Some(panes);
        self.anim.ringed = Some(rings);
        if let Some(m) = motion::current(motion::Kind::PaneIn, cx) {
            for id in new {
                let n = self.anim.next();
                self.anim.fresh.insert(id, (n, m));
                self.expire(m.duration, cx, move |a| {
                    if a.fresh.get(&id).is_some_and(|f| f.0 == n) {
                        a.fresh.remove(&id);
                    }
                });
            }
        }
        if let Some(m) = motion::current(motion::Kind::Pulse, cx) {
            for id in lit {
                let n = self.anim.next();
                self.anim.pulses.insert(id, (n, m));
                self.expire(m.duration, cx, move |a| {
                    if a.pulses.get(&id).is_some_and(|f| f.0 == n) {
                        a.pulses.remove(&id);
                    }
                });
            }
        }

        let folds: HashMap<usize, bool> = self.groups.iter().map(|g| (g.id, g.collapsed)).collect();
        if let Some(old) = self.anim.group_folds.replace(folds.clone())
            && let Some(m) = motion::current(motion::Kind::Group, cx)
        {
            for (&id, &collapsed) in &folds {
                if old.get(&id).is_some_and(|&was| was != collapsed) {
                    let n = self.anim.next();
                    self.anim.folding.insert(id, (collapsed, n, m));
                    self.expire(m.duration, cx, move |a| {
                        if a.folding.get(&id).is_some_and(|f| f.1 == n) {
                            a.folding.remove(&id);
                        }
                    });
                }
            }
        }

        if let Some(was) = self.anim.last_sidebar.replace(self.sidebar)
            && was != self.sidebar
        {
            self.anim.sidebar = None;
            if let Some(m) = motion::current(motion::Kind::Sidebar, cx) {
                let n = self.anim.next();
                self.anim.sidebar = Some((self.sidebar, n, m));
                self.expire(m.duration, cx, move |a| {
                    if a.sidebar.is_some_and(|s| s.1 == n) {
                        a.sidebar = None;
                    }
                });
            }
        }

        let zoom = (self.ws().id, self.ws().zoom);
        if let Some(prev) = self.anim.last_zoom.replace(zoom)
            && prev != zoom
        {
            self.anim.zoom = None;
            let pane = zoom.1.or(prev.1);
            let animates = prev.0 == zoom.0
                && self.ws().shown_panes().count() > 1
                && pane.is_some_and(|id| self.ws().shown_panes().any(|p| p.id == id));
            if let Some((pane, m)) = pane
                .zip(motion::current(motion::Kind::Split, cx))
                .filter(|_| animates)
            {
                let n = self.anim.next();
                self.anim.zoom = Some(ZoomAnim {
                    ws: zoom.0,
                    pane,
                    in_: zoom.1.is_some(),
                    n,
                    started: Instant::now(),
                    motion: m,
                });
                self.expire(m.duration, cx, move |a| {
                    if a.zoom.is_some_and(|z| z.n == n) {
                        a.zoom = None;
                    }
                });
            }
        }
    }

    /// A split that just opened (one side a new pane) has its divider glide
    /// in from the edge; a pane that just closed has its space shrink away
    /// as its sibling grows into it. `panes` are all panes now, `new` the
    /// ones that weren't there at the last render.
    fn track_splits(&mut self, panes: &HashSet<usize>, new: &[usize], cx: &mut Context<Self>) {
        let mut splits = HashMap::new();
        let mut idents = HashSet::new();
        for w in &self.workspaces {
            collect_splits(&w.root, &mut splits, &mut idents);
        }
        let prev = self.anim.splits.replace((splits, idents));
        let (Some((old_splits, old_idents)), Some((splits, idents))) = (prev, &self.anim.splits)
        else {
            return;
        };
        let Some(m) = motion::current(motion::Kind::Split, cx) else {
            return;
        };
        let started = Instant::now();
        let mut opened = vec![];
        for (&id, s) in splits.iter().filter(|(id, _)| !old_splits.contains_key(id)) {
            let is_new = |i: Ident| matches!(i, Ident::Pane(p) if new.contains(&p));
            let (new_a, new_b) = (is_new(s.a), is_new(s.b));
            let other = if new_a { s.b } else { s.a };
            if new_a != new_b && old_idents.contains(&other) {
                opened.push((id, new_a));
            }
        }
        let mut closed = vec![];
        for s in old_splits
            .iter()
            .filter(|(id, _)| !splits.contains_key(id))
            .map(|e| e.1)
        {
            let gone = |i: Ident| matches!(i, Ident::Pane(p) if !panes.contains(&p));
            let (gone_a, gone_b) = (gone(s.a), gone(s.b));
            let survivor = if gone_a { s.b } else { s.a };
            if gone_a != gone_b && idents.contains(&survivor) {
                let frac = if gone_a { s.ratio } else { 1. - s.ratio };
                closed.push((survivor, s.axis, gone_a, frac));
            }
        }
        for (id, new_a) in opened {
            let n = self.anim.next();
            self.anim.opening.insert(id, (new_a, n, started, m));
            self.expire(m.duration, cx, move |a| {
                if a.opening.get(&id).is_some_and(|o| o.1 == n) {
                    a.opening.remove(&id);
                }
            });
        }
        for (survivor, axis, gone_a, frac) in closed {
            let n = self.anim.next();
            self.anim.closing.insert(
                survivor,
                Closing {
                    axis,
                    gone_a,
                    frac,
                    n,
                    started,
                    motion: m,
                },
            );
            self.expire(m.duration, cx, move |a| {
                if a.closing.get(&survivor).is_some_and(|c| c.n == n) {
                    a.closing.remove(&survivor);
                }
            });
        }
    }

    /// After `d`, run `f` on the animations and redraw.
    fn expire(
        &self,
        d: Duration,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Animations) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            Timer::after(d).await;
            this.update(cx, |this, cx| {
                f(&mut this.anim);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Flash pane `pane` (⌘⇧H flashes the focused one, `trigger-flash` any).
    fn flash_pane(&mut self, pane: usize, cx: &mut Context<Self>) {
        let n = self.flash.map_or(0, |(_, n)| n + 1);
        self.flash = Some((pane, n));
        cx.notify();
        cx.spawn(async move |this, cx| {
            Timer::after(Duration::from_millis(700)).await;
            let _ = this.update(cx, |this, cx| {
                if this.flash.is_some_and(|(_, m)| m == n) {
                    this.flash = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// While Claude works in any terminal, redraw once per frame of the star
    /// animation in its tab and sidebar row. A timer rather than `with_animation`, which would
    /// redraw the whole window at the display's rate.
    /// Some Claude spinner is on screen: a workspace's, a tab's, or a
    /// working agent's row in the Activity view.
    fn spinner_shown(&self, cx: &App) -> bool {
        self.workspaces.iter().any(|w| w.claude_running(cx))
            || self.sidebar && self.activity_spinning()
    }

    fn tick_spinner(&mut self, cx: &mut Context<Self>) {
        if self.spinning || !self.spinner_shown(cx) {
            return;
        }
        self.spinning = true;
        cx.spawn(async move |this, cx| {
            loop {
                Timer::after(Duration::from_millis(CLAUDE_FRAME_MS)).await;
                let more = this.update(cx, |this, cx| {
                    cx.notify();
                    this.spinning = this.spinner_shown(cx);
                    this.spinning
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Show hints after the digit shortcuts' modifiers have been held for
    /// `HINT_DELAY` (⌘ for workspaces, ⌃ for tabs, ⌥⌘ for links on macOS);
    /// any other modifier change hides them.
    fn modifiers_changed(&mut self, m: &Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        let held = |name: &str| keymap::default_modifiers(name).is_some_and(|d| d == *m);
        let want = if held("workspace1") {
            Some(Hints::Command)
        } else if held("link1") {
            Some(Hints::Links)
        } else if held("tab1") {
            Some(Hints::Control)
        } else {
            None
        };
        if want.is_some() && want == self.hints {
            return;
        }
        self.set_hints(None, cx);
        let Some(want) = want else { return };
        let generation = self.hint_gen;
        cx.spawn_in(window, async move |this, cx| {
            Timer::after(HINT_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                if this.hint_gen == generation {
                    this.hints = Some(want);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn set_hints(&mut self, hints: Option<Hints>, cx: &mut Context<Self>) {
        self.hint_gen += 1;
        if self.hints != hints {
            self.hints = hints;
            cx.notify();
        }
    }

    /// Native webviews draw above gpui, so only the visible ones may be
    /// shown, and a page under one of the app's popovers shows as a bitmap
    /// of itself that the popover can draw over.
    fn sync_webviews(&self, cx: &mut App) {
        let covered = self.renaming.is_some()
            || self.palette.is_some()
            || update::popover_open(cx)
            || browser::menus_open()
            || alert::is_open(cx)
            || self.float.is_some()
            // Also while dragging a tab, so drop targets show over pages and
            // get the mouse.
            || cx.has_active_drag();
        for (wi, ws) in self.workspaces.iter().enumerate() {
            let zooming = self.anim.zoom.is_some_and(|z| z.ws == ws.id);
            for p in ws.panes() {
                for (ti, s) in p.tabs.iter().enumerate() {
                    if let Surface::Browser(b) = s {
                        let shown = wi == self.active
                            && ti == p.active
                            && (ws.shows(p.id) || (zooming && ws.root.has_pane(p.id)));
                        b.update(cx, |b, cx| b.set_visibility(shown, covered, cx));
                    }
                }
            }
        }
    }

    /// Tell each terminal whether it's on screen. One that isn't (another
    /// workspace, a tab behind another in its pane, a pane hidden by a
    /// zoomed one, or a pinned tab closed with ⌘W) takes output without
    /// redrawing the window (`TerminalView::set_on_screen`), and a
    /// terminal-browser tab leaves out the frames its page sends, which
    /// would only load the main thread; see `crate::frame_skip`.
    fn sync_terminals(&self, cx: &mut App) {
        for (wi, ws) in self.workspaces.iter().enumerate() {
            let zooming = self.anim.zoom.is_some_and(|z| z.ws == ws.id);
            let in_panes = ws.panes().flat_map(|p| {
                let pane_shown =
                    wi == self.active && (ws.shows(p.id) || (zooming && ws.root.has_pane(p.id)));
                p.tabs
                    .iter()
                    .enumerate()
                    .map(move |(ti, s)| (s, pane_shown && ti == p.active))
            });
            let tabs = in_panes.chain(ws.hidden.iter().map(|h| (&h.surface, false)));
            for (s, shown) in tabs {
                let Surface::Terminal(t) = s else { continue };
                let shown = shown || self.float_surface() == Some(t.entity_id());
                let v = t.read(cx);
                let skip = !shown && v.app_ref::<terminal_browser::Tab>().is_some();
                if v.skips_frames() != skip {
                    t.update(cx, |t, cx| t.skip_frames(skip, cx));
                }
                if t.read(cx).on_screen() != shown {
                    t.update(cx, |t, cx| t.set_on_screen(shown, cx));
                }
            }
        }
    }

    fn git_head(&self, cwd: &str) -> Option<Head> {
        let mut cache = self.branches.borrow_mut();
        if let Some((at, b)) = cache.get(cwd)
            && at.elapsed() < Duration::from_secs(3)
        {
            return b.clone();
        }
        let b = workspace::git_head(cwd);
        cache.insert(cwd.to_string(), (Instant::now(), b.clone()));
        b
    }

    fn branch(&self, cwd: &str) -> Option<String> {
        self.git_head(cwd).map(|h| match h {
            Head::Branch(b) | Head::Detached(b) => b,
        })
    }

    // ---- rendering ------------------------------------------------------

    /// Sidebar toggle and new-workspace buttons, shown in the sidebar's
    /// titlebar row or next to the traffic lights when it's hidden. Holding
    /// ⌘ swaps them for their shortcuts: the ones whose key is on the held
    /// modifier, which is all of them on macOS and none on Linux (Alt shows
    /// the workspace digits; these are on ctrl-shift and ctrl-alt).
    fn titlebar_buttons(&self, cx: &mut Context<Self>) -> [AnyElement; 3] {
        let unread = self.notifications.iter().filter(|n| !n.read).count();
        let held = keymap::default_modifiers("workspace1");
        let hinted = |action: &str| {
            self.hints == Some(Hints::Command) && keymap::default_modifiers(action) == held
        };
        let button = |id: &'static str, name: &str, action: &str| {
            if hinted(action) {
                let keys = keymap::default_label(action);
                div()
                    .id(id)
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(22.))
                    .cursor_pointer()
                    .child(hint_pill(keys))
            } else {
                icon_button(id, name)
            }
        };
        [
            button("toggle-sidebar", "panel-left", "toggleSidebar")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar = !this.sidebar;
                    cx.notify();
                }))
                .into_any_element(),
            // Unread notifications count on the eye, as they did on the bell
            // it replaced; with none, a dot while something is blocked.
            button("activity-button", "eye", "showActivity")
                .relative()
                .when(self.activity_open && self.sidebar, |d| {
                    d.bg(tint(0x1a)).text_color(rgb(pal().text))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| this.toggle_activity(cx)))
                .when(!hinted("showActivity"), |d| {
                    if unread > 0 {
                        d.child(
                            div()
                                .absolute()
                                .top(px(-2.))
                                .right(px(-3.))
                                .min_w(px(13.))
                                .h(px(13.))
                                .px(px(3.))
                                .rounded_full()
                                .bg(rgb(pal().accent_bright))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(8.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(0xffffff))
                                .child(if unread > 99 {
                                    "99+".to_string()
                                } else {
                                    unread.to_string()
                                }),
                        )
                    } else if self.activity_blocked() {
                        d.child(
                            div()
                                .absolute()
                                .top(px(1.))
                                .right(px(1.))
                                .size(px(6.))
                                .rounded_full()
                                .bg(rgb(status::WARNING)),
                        )
                    } else {
                        d
                    }
                })
                .into_any_element(),
            button("new-ws", "plus", "newWorkspace")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| this.new_workspace_here(window, cx)))
                .into_any_element(),
        ]
    }

    /// `corners`: which of the node's corners are also the window's rounded
    /// corners, so pane borders can follow them instead of being clipped.
    fn render_node(
        &self,
        node: &Node,
        multi: bool,
        corners: Corners<bool>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(c) = self.anim.closing.get(&Ident::of(node)).copied() else {
            return self.render_tree(node, multi, corners, cx);
        };
        // A sibling just closed: its space (blank) shrinks away while this
        // grows into it, drawn at its full size and clipped meanwhile.
        let t = c.motion.progress(c.started.elapsed());
        let gap = (c.frac * (1. - t)).clamp(0., 0.999);
        let horizontal = c.axis == Axis::Horizontal;
        let along = move |d: Div, f: f32| {
            if horizontal {
                d.w(relative(f)).h_full()
            } else {
                d.h(relative(f)).w_full()
            }
        };
        let divider = cx.global::<settings::Settings>().panes.divider();
        // The blank keeps the divider line on the survivor's side.
        let blank = along(div().flex_none().bg(rgb(pal().pane_bg)), gap)
            .border_color(divider)
            .when(horizontal && c.gone_a, |d| d.border_r_1())
            .when(horizontal && !c.gone_a, |d| d.border_l_1())
            .when(!horizontal && c.gone_a, |d| d.border_b_1())
            .when(!horizontal && !c.gone_a, |d| d.border_t_1());
        let rest = along(
            div()
                .flex()
                .when(!horizontal, |d| d.flex_col())
                .when(c.gone_a, |d| d.justify_end())
                .overflow_hidden(),
            1. - gap,
        )
        .child(
            along(div().flex_none(), 1. / (1. - gap))
                .child(self.render_tree(node, multi, corners, cx)),
        );
        let (first, second) = if c.gone_a {
            (blank.into_any_element(), rest.into_any_element())
        } else {
            (rest.into_any_element(), blank.into_any_element())
        };
        div()
            .size_full()
            .flex()
            .when(!horizontal, |d| d.flex_col())
            .child(first)
            .child(second)
            .into_any_element()
    }

    fn render_tree(
        &self,
        node: &Node,
        multi: bool,
        corners: Corners<bool>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            Node::Leaf(p) => self.render_pane(p, multi, corners, cx),
            Node::Split {
                id,
                axis,
                ratio,
                children,
            } => {
                let (id, axis) = (*id, *axis);
                let horizontal = axis == Axis::Horizontal;
                let bounds = self.split_bounds.clone();
                // The 1px line, and a wider invisible grab area centered on
                // it. That's drawn last (deferred), so the panes on both
                // sides don't cover it, and it takes the clicks and cursor.
                let grab = DIVIDER_GRAB;
                let divider = div()
                    .flex_none()
                    .bg(cx.global::<settings::Settings>().panes.divider())
                    .when(horizontal, |s| s.w(px(1.)).h_full())
                    .when(!horizontal, |s| s.h(px(1.)).w_full())
                    .relative()
                    .child(
                        deferred(
                            div()
                                .id(("divider", id))
                                .absolute()
                                .when(horizontal, |s| {
                                    s.top_0()
                                        .left(px(-(grab - 1.) / 2.))
                                        .w(px(grab))
                                        .h_full()
                                        .cursor_col_resize()
                                })
                                .when(!horizontal, |s| {
                                    s.left_0()
                                        .top(px(-(grab - 1.) / 2.))
                                        .h(px(grab))
                                        .w_full()
                                        .cursor_row_resize()
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.dragging = Some((id, axis));
                                        cx.stop_propagation();
                                    }),
                                ),
                        )
                        .with_priority(1),
                    );
                let (ca, cb) = if horizontal {
                    (
                        Corners {
                            top_right: false,
                            bottom_right: false,
                            ..corners
                        },
                        Corners {
                            top_left: false,
                            bottom_left: false,
                            ..corners
                        },
                    )
                } else {
                    (
                        Corners {
                            bottom_left: false,
                            bottom_right: false,
                            ..corners
                        },
                        Corners {
                            top_left: false,
                            top_right: false,
                            ..corners
                        },
                    )
                };
                // Just opened: the divider glides in from the edge the new
                // pane comes from. Both sides are drawn at their final size
                // (so terminals resize once) and clipped meanwhile, the old
                // pane still and the new one moving with the divider.
                let opening = self.anim.opening.get(&id).map(|&(new_a, _, started, m)| {
                    let from = if new_a { 0. } else { 1. };
                    let t = m.progress(started.elapsed());
                    (new_a, (from + (*ratio - from) * t).clamp(0.001, 0.999))
                });
                // Zooming or unzooming a pane: each split on its path glides
                // between its ratio and the edge, keeping every side drawn at
                // its final (or disappearing) size and clipped meanwhile.
                let zooming = opening
                    .is_none()
                    .then(|| self.anim.zoom.filter(|z| z.ws == self.ws().id))
                    .flatten()
                    .and_then(|z| {
                        let in_a = contains_pane(&children[0], z.pane);
                        let in_b = !in_a && contains_pane(&children[1], z.pane);
                        if !in_a && !in_b {
                            return None;
                        }
                        let edge = if in_a { 1. } else { 0. };
                        let (from, to) = if z.in_ {
                            (*ratio, edge)
                        } else {
                            (edge, *ratio)
                        };
                        let t = z.motion.progress(z.started.elapsed());
                        let shown = (from + (to - from) * t).clamp(0.001, 0.999);
                        let full_a = if in_a { 1. } else { *ratio };
                        let full_b = if in_b { 1. } else { 1. - *ratio };
                        Some((!in_a, shown, full_a, full_b))
                    });
                let shown = opening
                    .map(|o| o.1)
                    .or_else(|| zooming.map(|z| z.1))
                    .unwrap_or(*ratio);
                let along = move |d: Div, f: f32| {
                    if horizontal {
                        d.w(relative(f)).h_full()
                    } else {
                        d.h(relative(f)).w_full()
                    }
                };
                let align_end = opening.map(|o| o.0).or_else(|| zooming.map(|z| z.0));
                let side = |d: Div, i: usize, full: f32, part: f32, cx: &mut Context<Self>| {
                    let corners = if i == 0 { ca } else { cb };
                    let tree = self.render_node(&children[i], multi, corners, cx);
                    match align_end {
                        Some(end) => d
                            .flex()
                            .when(!horizontal, |d| d.flex_col())
                            .when(end, |d| d.justify_end())
                            .child(along(div().flex_none(), full / part).child(tree)),
                        None => d.child(tree),
                    }
                };
                let (full_a, full_b) = zooming.map_or((*ratio, 1. - *ratio), |z| (z.2, z.3));
                let a = side(
                    along(div().flex_none().overflow_hidden(), shown),
                    0,
                    full_a,
                    shown,
                    cx,
                );
                let b = side(
                    div().flex_1().min_w_0().min_h_0().overflow_hidden(),
                    1,
                    full_b,
                    1. - shown,
                    cx,
                );
                div()
                    .size_full()
                    .flex()
                    .when(horizontal, |s| s.flex_row())
                    .when(!horizontal, |s| s.flex_col())
                    .relative()
                    .child(
                        canvas(
                            move |b, _, _| bounds.borrow_mut().insert(id, b),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(a)
                    .child(divider)
                    .child(b)
                    .into_any_element()
            }
        }
    }

    fn render_pane(
        &self,
        pane: &Pane,
        multi: bool,
        corners: Corners<bool>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane_id = pane.id;
        let focused = self.ws().focused_pane == pane_id;
        let tab_hints = focused && self.hints == Some(Hints::Control);
        let tab_count = pane.tabs.len();
        let ts = cx.global::<settings::Settings>().panes.tab_scale();
        let z = move |v: f32| px(v * ts);
        let zoomed = self.ws().zoom == Some(pane_id);
        let tabs = pane.tabs.iter().enumerate().map(|(ti, s)| {
            let active = ti == pane.active;
            let hint = shortcut_digit(ti, tab_count).filter(|_| tab_hints);
            let sid = s.entity_id();
            let unread = self.surface_unread(sid);
            let renaming = self
                .renaming_tab
                .as_ref()
                .filter(|(id, _)| *id == sid)
                .map(|(_, input)| input.clone());
            let group: SharedString = format!("tab-{sid}").into();
            div()
                .id(("tab", sid))
                .group(group.clone())
                .h_full()
                .max_w(z(220.))
                .min_w(z(80.))
                .px(z(10.))
                .flex()
                .items_center()
                .gap(z(6.))
                .border_r_1()
                .border_color(rgb(pal().border))
                .text_size(z(12.))
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(rgb(pal().pane_bg)).text_color(rgb(pal().text))
                })
                .when(!active, |d| {
                    d.text_color(rgb(pal().muted))
                        .hover(|d| d.bg(rgba(pal().hover)))
                })
                // Overlaid, not a border, so the focused tab's content doesn't shift down.
                .when(active && focused && multi, |d| {
                    d.relative().child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .w_full()
                            .h(z(2.))
                            .bg(rgb(pal().accent)),
                    )
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                        let switched = {
                            let ws = &this.workspaces[this.active];
                            ws.focused_pane != pane_id
                                || ws.pane(pane_id).is_some_and(|p| p.active != ti)
                        };
                        if switched {
                            this.record_nav();
                        }
                        let ws = &mut this.workspaces[this.active];
                        ws.focused_pane = pane_id;
                        if let Some(p) = ws.pane_mut(pane_id) {
                            p.active = ti;
                        }
                        if ev.click_count >= 2 {
                            this.start_tab_rename(sid, window, cx);
                        } else {
                            this.focus_active(window, cx);
                        }
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, window, cx| {
                        this.request_close_surface(sid, window, cx)
                    }),
                )
                .on_drag(
                    DraggedTab {
                        sid,
                        icon: s.icon(cx),
                        title: s.title(cx).into(),
                    },
                    |d, _, _, cx| cx.new(|_| d.clone()),
                )
                .drag_over::<DraggedTab>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
                .on_drop(cx.listener(move |this, d: &DraggedTab, window, cx| {
                    this.move_tab(
                        d.sid,
                        TabDrop::Tabs {
                            pane: pane_id,
                            index: ti,
                        },
                        window,
                        cx,
                    )
                }))
                .when(unread, |d| {
                    d.text_color(rgb(pal().text)).child(
                        div()
                            .size(z(6.))
                            .flex_none()
                            .rounded_full()
                            .bg(rgb(pal().accent_bright)),
                    )
                })
                .child(if s.claude_running(cx) {
                    claude_spinner(z(12.)).into_any_element()
                } else {
                    icon(s.icon(cx))
                        .size(z(12.))
                        .text_color(icon_color(s.icon(cx), active || unread))
                        .into_any_element()
                })
                .child(match renaming.clone() {
                    Some(input) => div()
                        .flex_1()
                        .min_w(z(60.))
                        .h(z(20.))
                        .px(z(4.))
                        .flex()
                        .items_center()
                        .rounded(z(4.))
                        .bg(rgba(pal().field_bg))
                        .border_1()
                        .border_color(rgb(pal().accent))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_up(MouseButton::Left, select_all_on_double_click)
                        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                            if ev.keystroke.key == "escape" {
                                this.renaming_tab = None;
                                this.focus_active(window, cx);
                                cx.notify();
                            }
                        }))
                        .child(
                            Input::new(&input)
                                .appearance(false)
                                .text_size(z(12.))
                                .h_full()
                                .px_0()
                                .py_0(),
                        )
                        .into_any_element(),
                    None => div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(s.title(cx))
                        .into_any_element(),
                })
                .when_some(hint, |d, n| {
                    d.child(hint_pill(keymap::default_label(&format!("tab{n}"))))
                })
                // Shown on the active tab, left of its ×, while this pane is
                // zoomed (⌘⇧↩ or a pinch); a click unzooms.
                .when(active && zoomed && renaming.is_none(), |d| {
                    d.child(
                        div()
                            .id(("pane-zoom", pane_id))
                            .flex_none()
                            .rounded(z(3.))
                            .p(z(2.))
                            .hover(|d| d.bg(tint(0x18)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.workspaces[this.active].toggle_zoom();
                                cx.notify();
                            }))
                            .child(
                                icon("maximize-2")
                                    .size(z(11.))
                                    .text_color(rgb(pal().accent)),
                            ),
                    )
                })
                .when(hint.is_none() && renaming.is_none(), |d| {
                    d.child(
                        div()
                            .id(("tab-close", sid))
                            .flex_none()
                            .rounded(z(3.))
                            .p(z(2.))
                            .when(!active, |d| {
                                d.invisible().group_hover(group.clone(), |d| d.visible())
                            })
                            .hover(|d| d.bg(tint(0x18)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.request_close_surface(sid, window, cx)
                            }))
                            .child(icon("x").size(z(10.)).text_color(rgb(pal().muted))),
                    )
                })
        });

        let focus_pane = move |this: &mut Self, cx: &mut Context<Self>| {
            this.workspaces[this.active].focused_pane = pane_id;
            cx.notify();
        };
        let tab_bar = div()
            .id(("tabbar", pane_id))
            .h(z(TABBAR_H))
            .flex_none()
            .flex()
            .items_center()
            .bg(rgb(pal().tabbar_bg))
            .border_b_1()
            .border_color(rgb(pal().border))
            .child(
                div()
                    .id(("tabs", pane_id))
                    .h_full()
                    .flex()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .on_mouse_down(MouseButton::Left, |ev, window, _| {
                        titlebar::drag_or_zoom(ev, window)
                    })
                    .drag_over::<DraggedTab>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
                    .on_drop(cx.listener(move |this, d: &DraggedTab, window, cx| {
                        this.move_tab(
                            d.sid,
                            TabDrop::Tabs {
                                pane: pane_id,
                                index: tab_count,
                            },
                            window,
                            cx,
                        )
                    })),
            );

        let content = match pane.active_surface() {
            Some(Surface::Terminal(t)) => t.clone().into_any_element(),
            Some(Surface::Browser(b)) => b.clone().into_any_element(),
            Some(Surface::Plugin(p)) => p.view().into_any_element(),
            None => div().into_any_element(),
        };
        let browser = matches!(pane.active_surface(), Some(Surface::Browser(_)));

        // A ring around panes with unread notifications, like cmux.
        let ring = pane.tabs.iter().any(|s| self.surface_unread(s.entity_id()));
        // A webview is a native view drawn above everything gpui paints, so
        // it would cover the ring or focus border; keep it inside them. The
        // inset doesn't follow focus, so switching splits doesn't resize
        // (and reflow) the page.
        let border = if multi || ring { px(2.) } else { px(0.) };
        div()
            .id(("pane", pane_id))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(pal().pane_bg))
            .relative()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| focus_pane(this, cx)),
            )
            .when(tab_count > 1 || !Self::panes_in_tabs(cx), |d| {
                d.child(tab_bar)
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .when(browser, |d| d.px(border).pb(border))
                    .child(content)
                    // Unfocused splits are dimmed, like cmux/ghostty; on a
                    // focus change the dimming fades from one to the other.
                    .when(multi, |d| {
                        let scrim = || div().absolute().inset_0().bg(rgba(pal().scrim));
                        match self
                            .anim
                            .focus
                            .filter(|f| f.from == pane_id || f.to == pane_id)
                        {
                            Some(f) => d.child(scrim().with_animation(
                                ("focus-fade", f.n),
                                f.motion.animation(),
                                move |d, t| d.opacity(if focused { 1. - t } else { t }),
                            )),
                            None if !focused => d.child(scrim()),
                            None => d,
                        }
                    })
                    // Catches a dragged tab over the content (terminals and
                    // webviews would otherwise swallow it).
                    .when(cx.has_active_drag(), |d| {
                        d.child(
                            div()
                                .id(("drop", pane_id))
                                .absolute()
                                .inset_0()
                                .on_drag_move(cx.listener(
                                    move |this, ev: &DragMoveEvent<DraggedTab>, _, cx| {
                                        this.drag_over_pane(pane_id, ev, cx)
                                    },
                                ))
                                .on_drop(cx.listener(|this, d: &DraggedTab, window, cx| {
                                    match this.tab_drop {
                                        Some((_, to, _)) => this.move_tab(d.sid, to, window, cx),
                                        None => cx.notify(),
                                    }
                                })),
                        )
                    })
                    .when_some(self.flash.filter(|(p, _)| *p == pane_id), |d, (_, n)| {
                        d.child(
                            window_corners(div().absolute().inset_0(), corners)
                                .border_2()
                                .border_color(rgb(pal().accent))
                                .bg(rgba(0x1f6fe522))
                                .with_animation(
                                    ("flash", n),
                                    Animation::new(Duration::from_millis(600)),
                                    |d, t| d.opacity(1. - t),
                                ),
                        )
                    }),
            )
            .when(ring, |d| {
                d.child(
                    window_corners(div().absolute().inset_0(), corners)
                        .border_2()
                        .border_color(rgb(pal().accent_bright)),
                )
            })
            // The ring just lit up: a glow swells and fades once.
            .when_some(
                self.anim.pulses.get(&pane_id).filter(|_| ring),
                |d, &(n, m)| {
                    d.child(
                        window_corners(div().absolute().inset_0(), corners)
                            .border_4()
                            .border_color(rgb(pal().accent_bright))
                            .bg(rgba(pal().accent_bright << 8 | 0x26))
                            .with_animation(("ring-pulse", n), m.animation(), |d, t| {
                                d.opacity((std::f32::consts::PI * t).sin())
                            }),
                    )
                },
            )
            // A new pane fades in from its background.
            .when_some(self.anim.fresh.get(&pane_id), |d, &(n, m)| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(rgb(pal().pane_bg))
                        .with_animation(("pane-in", n), m.animation(), |d, t| d.opacity(1. - t)),
                )
            })
            // A border around the focused split, only if the config asks for
            // one: the dimmed unfocused splits show which has the keyboard.
            .when_some(
                cx.global::<settings::Settings>()
                    .panes
                    .focus_border_color
                    .filter(|_| multi && focused && !ring),
                |d, color| {
                    d.child(
                        window_corners(div().absolute().inset_0(), corners)
                            .border_1()
                            .border_color(color),
                    )
                },
            )
            .into_any_element()
    }

    /// The selected workspace's window tabs, as Ghostty's tab bar: each
    /// shows its focused pane's tab, with a count when it has splits.
    fn render_win_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let ts = cx.global::<settings::Settings>().panes.tab_scale();
        let z = move |v: f32| px(v * ts);
        let ws = self.ws();
        let n = ws.tab_count();
        let hints = self.hints == Some(Hints::Control);
        let items: Vec<AnyElement> = (0..n)
            .filter_map(|i| {
                let root = ws.tab_root(i)?;
                let fp = ws.tab_focused_pane(i)?;
                let pane = root
                    .panes()
                    .find(|p| p.id == fp)
                    .or_else(|| root.panes().next())?;
                let s = pane.active_surface()?.clone();
                let panes = root.panes().count();
                let active = i == ws.active_tab;
                let unread = root
                    .panes()
                    .any(|p| p.tabs.iter().any(|t| self.surface_unread(t.entity_id())));
                let running = root
                    .panes()
                    .any(|p| p.tabs.iter().any(|t| t.claude_running(cx)));
                let hint = shortcut_digit(i, n).filter(|_| hints);
                let group: SharedString = format!("wintab-{i}").into();
                let sid = s.entity_id();
                let rename_here = pane.tabs.len() <= 1 && Self::panes_in_tabs(cx);
                let renaming = self
                    .renaming_tab
                    .as_ref()
                    .filter(|(id, _)| rename_here && *id == sid);
                Some(
                    div()
                        .id(("wintab", i))
                        .group(group.clone())
                        .h_full()
                        .flex_1()
                        .max_w(z(260.))
                        .min_w(z(90.))
                        .px(z(10.))
                        .flex()
                        .items_center()
                        .gap(z(6.))
                        .border_r_1()
                        .border_color(rgb(pal().border))
                        .text_size(z(12.))
                        .cursor_pointer()
                        .when(active, |d| {
                            d.bg(rgb(pal().pane_bg))
                                .text_color(rgb(pal().text))
                                .relative()
                                .child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .w_full()
                                        .h(z(2.))
                                        .bg(rgb(pal().accent)),
                                )
                        })
                        .when(!active, |d| {
                            d.text_color(rgb(pal().muted))
                                .hover(|d| d.bg(rgba(pal().hover)))
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                this.select_win_tab(i, window, cx);
                                if ev.click_count >= 2 {
                                    this.start_tab_rename(sid, window, cx);
                                }
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Middle,
                            cx.listener(move |this, _, window, cx| {
                                this.close_win_tab(i, window, cx)
                            }),
                        )
                        // Drag a single-pane tab onto another's panes, or
                        // reorder a split window tab in the strip.
                        .when(panes == 1, |d| {
                            d.on_drag(
                                DraggedTab {
                                    sid,
                                    icon: s.icon(cx),
                                    title: s.title(cx).into(),
                                },
                                |d, _, _, cx| cx.new(|_| d.clone()),
                            )
                        })
                        .when(panes > 1, |d| {
                            d.on_drag(
                                DraggedWinTab {
                                    index: i,
                                    icon: s.icon(cx),
                                    title: s.title(cx).into(),
                                },
                                |d, _, _, cx| cx.new(|_| d.clone()),
                            )
                        })
                        // Hovering a dragged tab over a window tab shows it,
                        // so the tab can be dropped into its panes.
                        .drag_over::<DraggedTab>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
                        .on_drag_move(cx.listener(
                            move |this, ev: &DragMoveEvent<DraggedTab>, window, cx| {
                                if ev.bounds.contains(&ev.event.position)
                                    && this.ws().active_tab != i
                                {
                                    this.select_win_tab(i, window, cx);
                                }
                            },
                        ))
                        .drag_over::<DraggedWinTab>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
                        .on_drop(cx.listener(move |this, d: &DraggedWinTab, _, cx| {
                            if this.workspaces[this.active].move_win_tab(d.index, i) {
                                cx.notify();
                            }
                        }))
                        .when(unread, |d| {
                            d.text_color(rgb(pal().text)).child(
                                div()
                                    .size(z(6.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(rgb(pal().accent_bright)),
                            )
                        })
                        .child(if running {
                            claude_spinner(z(12.)).into_any_element()
                        } else {
                            icon(s.icon(cx))
                                .size(z(12.))
                                .text_color(icon_color(s.icon(cx), active || unread))
                                .into_any_element()
                        })
                        .child(match renaming {
                            Some((_, input)) => div()
                                .flex_1()
                                .min_w(z(60.))
                                .h(z(20.))
                                .px(z(4.))
                                .flex()
                                .items_center()
                                .rounded(z(4.))
                                .bg(rgba(pal().field_bg))
                                .border_1()
                                .border_color(rgb(pal().accent))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_mouse_up(MouseButton::Left, select_all_on_double_click)
                                .capture_key_down(cx.listener(
                                    |this, ev: &KeyDownEvent, window, cx| {
                                        if ev.keystroke.key == "escape" {
                                            this.renaming_tab = None;
                                            this.focus_active(window, cx);
                                            cx.notify();
                                        }
                                    },
                                ))
                                .child(
                                    Input::new(input)
                                        .appearance(false)
                                        .text_size(z(12.))
                                        .h_full()
                                        .px_0()
                                        .py_0(),
                                )
                                .into_any_element(),
                            None => div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(s.title(cx))
                                .into_any_element(),
                        })
                        .when(panes > 1, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .px(z(5.))
                                    .rounded(z(3.))
                                    .bg(tint(0x14))
                                    .text_size(z(10.))
                                    .text_color(rgb(pal().muted))
                                    .child(format!("{panes}")),
                            )
                        })
                        .when_some(hint, |d, k| {
                            d.child(hint_pill(keymap::default_label(&format!("tab{k}"))))
                        })
                        .when(hint.is_none() && renaming.is_none(), |d| {
                            d.child(
                                div()
                                    .id(("wintab-close", i))
                                    .flex_none()
                                    .rounded(z(3.))
                                    .p(z(2.))
                                    .when(!active, |d| {
                                        d.invisible().group_hover(group.clone(), |d| d.visible())
                                    })
                                    .hover(|d| d.bg(tint(0x18)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.close_win_tab(i, window, cx)
                                    }))
                                    .child(icon("x").size(z(10.)).text_color(rgb(pal().muted))),
                            )
                        })
                        .into_any_element(),
                )
            })
            .collect();
        div()
            .id("wintabs")
            .h(z(TABBAR_H))
            .flex_none()
            .flex()
            .items_center()
            .bg(rgb(pal().tabbar_bg))
            .border_b_1()
            .border_color(rgb(pal().border))
            .child(
                div()
                    .id("wintabs-list")
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .overflow_x_scroll()
                    .children(items),
            )
            .child(
                div()
                    .id("wintab-new")
                    .flex_none()
                    .h_full()
                    .px(z(10.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgba(pal().hover)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let cwd = this.focused_cwd(cx);
                        let ws = this.ws().id;
                        let s = this.make_terminal(ws, TerminalOpts::cwd(cwd), window, cx);
                        this.add_tab(s, window, cx)
                    }))
                    // Dropping a pane's tab here gives it a window tab of its own.
                    .drag_over::<DraggedTab>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
                    .on_drop(cx.listener(|this, d: &DraggedTab, window, cx| {
                        this.tab_to_win_tab(d.sid, window, cx)
                    }))
                    .child(icon("plus").size(z(12.)).text_color(rgb(pal().muted))),
            )
            .child(
                div()
                    .w(z(40.))
                    .h_full()
                    .flex_none()
                    .on_mouse_down(MouseButton::Left, |ev, window, _| {
                        titlebar::drag_or_zoom(ev, window)
                    }),
            )
            .into_any_element()
    }

    /// Move tab `id` of the selected workspace into a new window tab.
    fn tab_to_win_tab(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let ws = &mut self.workspaces[self.active];
        let Some((_, _, count)) = ws.tab_position(id) else {
            return;
        };
        let alone_in_tab = count == 1
            && ws
                .tab_of_pane(ws.tab_position(id).unwrap().0)
                .and_then(|t| ws.tab_root(t))
                .is_some_and(|r| r.panes().count() == 1);
        if alone_in_tab {
            return;
        }
        let Some((surface, _)) = ws.detach_tab(id) else {
            return;
        };
        self.add_tab(surface, window, cx);
    }
}

/// What `AbroMux::track_animations` watches, and the animations it
/// started. Each carries a number that keys its element, so starting it
/// again restarts it.
#[derive(Default)]
struct Animations {
    n: usize,
    /// Workspace and pane that had focus at the last render.
    last_focus: Option<(usize, usize)>,
    focus: Option<FocusFade>,
    /// Every pane at the last render; None before the first.
    seen_panes: Option<HashSet<usize>>,
    /// Panes fading in.
    fresh: HashMap<usize, (usize, motion::Motion)>,
    /// Panes whose notification ring was lit at the last render.
    ringed: Option<HashSet<usize>>,
    /// Rings pulsing.
    pulses: HashMap<usize, (usize, motion::Motion)>,
    last_sidebar: Option<bool>,
    /// The sidebar sliding: in (true) or out.
    sidebar: Option<(bool, usize, motion::Motion)>,
    /// Every split (by id) and node at the last render; None before the first.
    splits: Option<(HashMap<usize, SplitInfo>, HashSet<Ident>)>,
    /// Splits just opened: whether the new pane is the first child, and
    /// when it started.
    opening: HashMap<usize, (bool, usize, Instant, motion::Motion)>,
    /// Nodes whose sibling pane just closed, growing into its space.
    closing: HashMap<Ident, Closing>,
    /// Active workspace's id and zoomed pane at the last render.
    last_zoom: Option<(usize, Option<usize>)>,
    /// Pane zooming to full workspace or unzooming back to its split.
    zoom: Option<ZoomAnim>,
    /// Each sidebar group's collapsed state at the last render.
    group_folds: Option<HashMap<usize, bool>>,
    /// Groups folding (true) or unfolding, by id.
    folding: HashMap<usize, (bool, usize, motion::Motion)>,
    /// Each sidebar row's height as last drawn: how far a folding group's
    /// rows shrink.
    row_heights: Rc<RefCell<HashMap<workspace::Row, Pixels>>>,
    /// Where those rows were, to glide them when they move.
    row_tops: RefCell<sidebar::RowTops>,
}

/// A node of a split tree, by its pane's or split's id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Ident {
    Pane(usize),
    Split(usize),
}

impl Ident {
    fn of(node: &Node) -> Self {
        match node {
            Node::Leaf(p) => Ident::Pane(p.id),
            Node::Split { id, .. } => Ident::Split(*id),
        }
    }
}

/// A split as `track_splits` remembers it.
struct SplitInfo {
    a: Ident,
    b: Ident,
    axis: Axis,
    ratio: f32,
}

fn collect_splits(
    node: &Node,
    splits: &mut HashMap<usize, SplitInfo>,
    idents: &mut HashSet<Ident>,
) {
    idents.insert(Ident::of(node));
    if let Node::Split {
        id,
        axis,
        ratio,
        children,
    } = node
    {
        splits.insert(
            *id,
            SplitInfo {
                a: Ident::of(&children[0]),
                b: Ident::of(&children[1]),
                axis: *axis,
                ratio: *ratio,
            },
        );
        for c in children.iter() {
            collect_splits(c, splits, idents);
        }
    }
}

/// A node's sibling pane closed: the space it had (`frac` of their split,
/// before the node if `gone_a`) shrinks away.
#[derive(Clone, Copy)]
struct Closing {
    axis: Axis,
    gone_a: bool,
    frac: f32,
    n: usize,
    started: Instant,
    motion: motion::Motion,
}

/// A pane zooming to fill the workspace (`in_`) or unzooming back.
#[derive(Clone, Copy)]
struct ZoomAnim {
    ws: usize,
    pane: usize,
    in_: bool,
    n: usize,
    started: Instant,
    motion: motion::Motion,
}

fn contains_pane(node: &Node, pane: usize) -> bool {
    match node {
        Node::Leaf(p) => p.id == pane,
        Node::Split { children, .. } => {
            contains_pane(&children[0], pane) || contains_pane(&children[1], pane)
        }
    }
}

impl Animations {
    fn next(&mut self) -> usize {
        self.n += 1;
        self.n
    }
}

/// Focus moved from pane `from` to `to`: its dimming fades across.
#[derive(Clone, Copy)]
struct FocusFade {
    from: usize,
    to: usize,
    n: usize,
    motion: motion::Motion,
}

impl Render for AbroMux {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for ws in &mut self.workspaces {
            ws.track_focus();
        }
        self.window_bounds = Some(window.window_bounds().get_bounds());
        self.mark_viewed(window, cx);
        // Both batch a burst of renders; nothing renders while idle.
        self.propose_soon(cx);
        if let Some(tx) = &self.persist_tx {
            let _ = tx.unbounded_send(());
        }
        let fp = self.model_fingerprint(cx);
        if fp != self.last_model_fp {
            self.last_model_fp = fp;
            if let Some(tx) = &self.sync_tx {
                let _ = tx.unbounded_send(());
            }
        }
        for ws in &mut self.workspaces {
            ws.zoomed();
        }
        if !cx.has_active_drag() {
            self.tab_drop = None;
            self.end_row_drag(cx);
        }
        self.track_animations(cx);
        self.check_float(window, cx);
        self.sync_webviews(cx);
        self.sync_terminals(cx);
        self.sync_mr_views(window, cx);
        self.tick_spinner(cx);
        let palette = self.render_palette(cx);
        let float = self.render_float(cx);
        let updates = update_view::popover(
            if self.sidebar {
                update_view::Anchor::SidebarFoot
            } else {
                update_view::Anchor::Titlebar(px(150.))
            },
            px(TITLEBAR_H),
            cx,
        );
        let toasts = Root::render_notification_layer(window, cx);
        if !self.anim.opening.is_empty()
            || !self.anim.closing.is_empty()
            || self.anim.zoom.is_some()
        {
            window.request_animation_frame();
        }
        let ws = self.ws();
        let multi = ws.shown_panes().count() > 1;
        // The pane area's corners that are the window's: the top ones sit
        // under the titlebar row when the sidebar is hidden, the left ones
        // next to the sidebar when it's shown. Full screen has none.
        let rounded = !window.is_fullscreen();
        let corners = Corners {
            top_left: false,
            top_right: rounded && self.sidebar,
            bottom_right: rounded,
            bottom_left: rounded && !self.sidebar,
        };
        // Shown in the panes-inside-tabs layout, or while a workspace still
        // has window tabs from it.
        let win_tabs =
            (Self::panes_in_tabs(cx) || ws.tab_count() > 1).then(|| self.render_win_tabs(cx));
        let ws = self.ws();
        let zooming = self
            .anim
            .zoom
            .filter(|z| z.ws == ws.id && multi && ws.shown_panes().any(|p| p.id == z.pane));
        let main = match (
            zooming,
            ws.zoom.and_then(|z| ws.shown_panes().find(|p| p.id == z)),
        ) {
            (None, Some(p)) => self.render_pane(p, multi, corners, cx),
            _ => self.render_node(&ws.root, multi, corners, cx),
        };
        let sliding = self.anim.sidebar;
        let sidebar = (self.sidebar || sliding.is_some()).then(|| self.render_sidebar(cx));
        // Sliding: its width grows or shrinks, and the pane area beside it
        // moves along at the width it has without the sidebar (clipped at
        // the window's edge), so the terminals resize once, not every frame.
        let sidebar = match (sidebar, sliding) {
            (Some(s), Some((showing, n, m))) => {
                let w = self.sidebar_width;
                let shown = move |t: f32| if showing { t } else { 1. - t };
                Some(
                    div()
                        .flex_none()
                        .h_full()
                        .overflow_hidden()
                        .relative()
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .h_full()
                                .w(px(w))
                                .child(s),
                        )
                        .with_animation(("sidebar-slide", n), m.animation(), move |d, t| {
                            d.w(px(w * shown(t)))
                        })
                        .into_any_element(),
                )
            }
            (s, _) => s,
        };
        let title = self.ws().name(cx);

        div()
            .id("abromux")
            .key_context("AbroMux")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .text_color(rgb(pal().text))
            .font_family(abromux_platform::fonts::ui())
            .on_action(cx.listener(|_, _: &Quit, window, cx| quit::request(window, cx)))
            // Also on the app, but the palette lists only what the focused view handles.
            .on_action(|_: &update::CheckForUpdates, _, cx| update::check(true, cx))
            .on_action(|_: &update::ApplyUpdate, _, cx| update::apply(cx))
            .map(menu::on_help)
            .on_action(
                cx.listener(|this, _: &NewWorkspace, window, cx| {
                    this.new_workspace_here(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &NewWorktreeWorkspace, window, cx| {
                this.toggle_palette(palette::Mode::NewWorktree, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewFolderWorkspace, window, cx| {
                this.prompt_new_folder_workspace(window, cx)
            }))
            .on_action(cx.listener(|this, _: &CleanUpWorkspaceFolder, window, cx| {
                this.clean_up_selected_folder(window, cx)
            }))
            .on_action(cx.listener(|this, _: &StartTask, window, cx| {
                this.toggle_palette(palette::Mode::NewTask, window, cx);
            }))
            .on_action(cx.listener(|this, _: &LinkJiraTicket, window, cx| {
                this.prompt_link_jira(this.active, window, cx);
            }))
            .on_action(cx.listener(|this, _: &LinkMergeRequest, window, cx| {
                this.prompt_link_mr(this.active, window, cx);
            }))
            .on_action(cx.listener(|this, _: &EditDescription, window, cx| {
                this.start_describe(this.active, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveWorkspaceUp, _, cx| {
                this.nudge_workspace(this.active, false, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveWorkspaceDown, _, cx| {
                this.nudge_workspace(this.active, true, cx)
            }))
            .on_action(cx.listener(|this, _: &NewGroup, window, cx| {
                this.new_group_and_rename(this.active, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GroupByServer, _, cx| {
                this.group_by_server(cx);
            }))
            .on_action(cx.listener(|this, _: &GroupByFolder, _, cx| {
                this.group_by_folder(cx);
            }))
            .on_action(cx.listener(|this, _: &Ungroup, _, cx| {
                if let Some(g) = this.ws().group {
                    this.ungroup(g, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &CollapseAllGroups, _, cx| this.fold_all(true, cx)))
            .on_action(cx.listener(|this, _: &ExpandAllGroups, _, cx| this.fold_all(false, cx)))
            .on_action(cx.listener(|this, _: &ToggleGroup, _, cx| {
                if let Some(g) = this.ws().group {
                    this.toggle_group(g, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ReopenSession, window, cx| {
                this.reopen_session(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseWorkspace, window, cx| {
                this.request_close_workspace(this.active, window, cx)
            }))
            .on_action(cx.listener(|this, _: &RenameWorkspace, window, cx| {
                this.sidebar = true;
                this.start_rename(this.active, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NextWorkspace, window, cx| {
                let n = this.workspaces.len();
                this.select_workspace((this.active + 1) % n, window, cx)
            }))
            .on_action(cx.listener(|this, _: &PrevWorkspace, window, cx| {
                let n = this.workspaces.len();
                this.select_workspace((this.active + n - 1) % n, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewTerminal, window, cx| {
                let cwd = this.focused_cwd(cx);
                let ws = this.ws().id;
                let s = this.make_terminal(ws, TerminalOpts::cwd(cwd), window, cx);
                this.add_tab(s, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewBrowser, window, cx| {
                let s = this.make_browser(DEFAULT_URL, window, cx);
                this.add_tab(s, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewClaudeChat, window, cx| {
                let cwd = this
                    .focused_cwd(cx)
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(paths::home);
                let url = claude_chat::url_for(&cwd, &claude_chat::Start::default());
                let s = this.make_browser(&url, window, cx);
                this.add_tab(s, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleClaudeView, window, cx| {
                this.toggle_claude_view(window, cx)
            }))
            .on_action(cx.listener(|this, _: &SplitRight, window, cx| {
                this.split(Axis::Horizontal, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SplitDown, window, cx| {
                this.split(Axis::Vertical, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if this.float.is_some() {
                    return this.close_float(window, cx);
                }
                if let Some(id) = this.ws().focused_surface().map(|s| s.entity_id()) {
                    let keep = cx
                        .global::<settings::Settings>()
                        .app
                        .keep_workspace_open_when_closing_last_surface;
                    let last = this.ws().panes().map(|p| p.tabs.len()).sum::<usize>() == 1;
                    if keep && last {
                        this.request_replace_last_surface(id, window, cx)
                    } else {
                        this.request_close_surface(id, window, cx)
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &CloseAndUnpinTab, window, cx| {
                if let Some(id) = this.ws().focused_surface().map(|s| s.entity_id()) {
                    if this.ws().is_pinned(id) {
                        this.request_close_and_unpin(id, window, cx)
                    } else {
                        this.request_close_surface(id, window, cx)
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.cycle_tab(1, window, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, window, cx| this.cycle_tab(-1, window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar = !this.sidebar;
                cx.notify()
            }))
            .on_action(cx.listener(|this, _: &GoToMergeRequest, window, cx| {
                if this.gitlab_on(window, cx) {
                    this.toggle_palette(palette::Mode::MergeRequests, window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefreshMergeRequests, window, cx| {
                if this.gitlab_on(window, cx) {
                    gitlab::store(cx).update(cx, |s, cx| s.refresh_all(cx))
                }
            }))
            .on_action(
                cx.listener(|this, _: &ReviewChanges, window, cx| this.review_changes(window, cx)),
            )
            .on_action(cx.listener(|this, _: &OpenInEditor, window, cx| {
                this.open_workspace_in_editor(this.active, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ReviewInHunk, window, cx| this.review_in_hunk(window, cx)),
            )
            // Reached when no browser took them: a plugin's tab has the focus.
            .on_action(cx.listener(|this, _: &browser::ZoomIn, window, cx| {
                this.zoom_plugin("in", window, cx)
            }))
            .on_action(cx.listener(|this, _: &browser::ZoomOut, window, cx| {
                this.zoom_plugin("out", window, cx)
            }))
            .on_action(cx.listener(|this, _: &browser::ActualSize, window, cx| {
                this.zoom_plugin("reset", window, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusAddressBar, window, cx| {
                if let Some(Surface::Browser(b)) = this.ws().focused_surface() {
                    BrowserView::focus_address(b, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Ws1, w, cx| this.select_digit(1, w, cx)))
            .on_action(cx.listener(|this, _: &Ws2, w, cx| this.select_digit(2, w, cx)))
            .on_action(cx.listener(|this, _: &Ws3, w, cx| this.select_digit(3, w, cx)))
            .on_action(cx.listener(|this, _: &Ws4, w, cx| this.select_digit(4, w, cx)))
            .on_action(cx.listener(|this, _: &Ws5, w, cx| this.select_digit(5, w, cx)))
            .on_action(cx.listener(|this, _: &Ws6, w, cx| this.select_digit(6, w, cx)))
            .on_action(cx.listener(|this, _: &Ws7, w, cx| this.select_digit(7, w, cx)))
            .on_action(cx.listener(|this, _: &Ws8, w, cx| this.select_digit(8, w, cx)))
            .on_action(cx.listener(|this, _: &Ws9, w, cx| this.select_digit(9, w, cx)))
            .on_action(cx.listener(|this, _: &Tab1, w, cx| this.select_tab(Some(0), w, cx)))
            .on_action(cx.listener(|this, _: &Tab2, w, cx| this.select_tab(Some(1), w, cx)))
            .on_action(cx.listener(|this, _: &Tab3, w, cx| this.select_tab(Some(2), w, cx)))
            .on_action(cx.listener(|this, _: &Tab4, w, cx| this.select_tab(Some(3), w, cx)))
            .on_action(cx.listener(|this, _: &Tab5, w, cx| this.select_tab(Some(4), w, cx)))
            .on_action(cx.listener(|this, _: &Tab6, w, cx| this.select_tab(Some(5), w, cx)))
            .on_action(cx.listener(|this, _: &Tab7, w, cx| this.select_tab(Some(6), w, cx)))
            .on_action(cx.listener(|this, _: &Tab8, w, cx| this.select_tab(Some(7), w, cx)))
            .on_action(cx.listener(|this, _: &Tab9, w, cx| this.select_tab(None, w, cx)))
            .on_action(cx.listener(|this, _: &Link1, w, cx| this.show_pinned_at(0, w, cx)))
            .on_action(cx.listener(|this, _: &Link2, w, cx| this.show_pinned_at(1, w, cx)))
            .on_action(cx.listener(|this, _: &Link3, w, cx| this.show_pinned_at(2, w, cx)))
            .on_action(cx.listener(|this, _: &Link4, w, cx| this.show_pinned_at(3, w, cx)))
            .on_action(cx.listener(|this, _: &Link5, w, cx| this.show_pinned_at(4, w, cx)))
            .on_action(cx.listener(|this, _: &Link6, w, cx| this.show_pinned_at(5, w, cx)))
            .on_action(cx.listener(|this, _: &Link7, w, cx| this.show_pinned_at(6, w, cx)))
            .on_action(cx.listener(|this, _: &Link8, w, cx| this.show_pinned_at(7, w, cx)))
            .on_action(cx.listener(|this, _: &Link9, w, cx| this.show_pinned_at(8, w, cx)))
            .on_action(cx.listener(|this, _: &TrackTab, w, cx| this.toggle_pin_tab(w, cx)))
            .on_action(cx.listener(|this, _: &OpenAllLinks, w, cx| {
                let wi = this.active;
                this.show_all_pinned(wi, w, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusLeft, w, cx| this.focus_dir(Dir::Left, w, cx)))
            .on_action(cx.listener(|this, _: &FocusRight, w, cx| this.focus_dir(Dir::Right, w, cx)))
            .on_action(cx.listener(|this, _: &FocusUp, w, cx| this.focus_dir(Dir::Up, w, cx)))
            .on_action(cx.listener(|this, _: &FocusDown, w, cx| this.focus_dir(Dir::Down, w, cx)))
            .on_action(
                cx.listener(|this, _: &ResizeLeft, _, cx| this.resize_focused(Dir::Left, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ResizeRight, _, cx| this.resize_focused(Dir::Right, cx)),
            )
            .on_action(cx.listener(|this, _: &ResizeUp, _, cx| this.resize_focused(Dir::Up, cx)))
            .on_action(
                cx.listener(|this, _: &ResizeDown, _, cx| this.resize_focused(Dir::Down, cx)),
            )
            .on_action(
                cx.listener(|this, _: &FlashPane, _, cx| {
                    this.flash_pane(this.ws().focused_pane, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &TogglePaneLayout, window, cx| {
                this.toggle_pane_layout(window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveTabToNewWorkspace, window, cx| {
                if let Some(id) = this.ws().focused_surface().map(|s| s.entity_id())
                    && let Err(e) = this.tab_to_new_workspace(id, None, true, window, cx)
                {
                    window.push_notification(Notification::warning(e.to_string()), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleZoom, _, cx| {
                if this.workspaces[this.active].toggle_zoom() {
                    cx.notify()
                }
            }))
            .on_action(cx.listener(|this, _: &RenameTab, window, cx| {
                if let Some(id) = this.ws().focused_surface().map(|s| s.entity_id()) {
                    this.start_tab_rename(id, window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleActivity, _, cx| this.toggle_activity(cx)))
            .on_action(cx.listener(|this, _: &CommandPalette, window, cx| {
                this.toggle_palette(palette::Mode::Commands, window, cx)
            }))
            .on_action(cx.listener(|this, _: &WorkspaceSwitcher, window, cx| {
                this.toggle_palette(palette::Mode::Workspaces, window, cx)
            }))
            .map(|d| self.palette_actions(d, cx))
            .on_action(cx.listener(|this, _: &JumpToUnread, window, cx| {
                this.jump_to_unread(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenAttention, window, cx| {
                this.open_top_attention(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleUnread, _, cx| {
                this.toggle_unread(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleWorkspaceUnread, _, cx| {
                this.toggle_workspace_unread(this.active, cx);
            }))
            .on_action(
                cx.listener(|this, _: &MarkOldestUnreadAndJumpNext, window, cx| {
                    this.mark_oldest_and_jump_next(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &LastPane, window, cx| {
                this.last_pane(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NavigateBack, window, cx| {
                this.navigate_history(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NavigateForward, window, cx| {
                this.navigate_history(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SwapLeft, w, cx| this.swap_dir(Dir::Left, w, cx)))
            .on_action(cx.listener(|this, _: &SwapRight, w, cx| this.swap_dir(Dir::Right, w, cx)))
            .on_action(cx.listener(|this, _: &SwapUp, w, cx| this.swap_dir(Dir::Up, w, cx)))
            .on_action(cx.listener(|this, _: &SwapDown, w, cx| this.swap_dir(Dir::Down, w, cx)))
            .on_action(cx.listener(|this, a: &keymap::OpenPlugin, window, cx| {
                this.open_plugin(&a.id, window, cx)
            }))
            .on_action(cx.listener(|this, a: &keymap::OnServer, window, cx| {
                this.on_server(a.address.clone(), a.tab, window, cx)
            }))
            .on_action(cx.listener(|this, a: &keymap::ForwardOffer, window, cx| {
                let p = serde_json::json!({ "host": a.address, "port": a.port });
                match this.forward_offer(&p, cx) {
                    Ok(v) => window.push_notification(
                        Notification::info(format!(
                            "{} reaches port {} on {}",
                            v["url"].as_str().unwrap_or_default(),
                            a.port,
                            servers::label(&a.address)
                        ))
                        .title("Port forwarded"),
                        cx,
                    ),
                    Err(e) => window.push_notification(Notification::error(format!("{e:#}")), cx),
                }
            }))
            .on_action(cx.listener(|this, a: &keymap::OpenFromServer, window, cx| {
                this.open_from_server(a.address.clone(), window, cx)
            }))
            .on_action(cx.listener(|_, a: &keymap::OpenPluginLink, window, cx| {
                // Chosen from the palette, focus is going back to the pane
                // just now: ask once that's done, or the pane keeps the keys.
                if let Some(p) = plugins::find(&a.id).filter(|p| plugins::enabled(p.id, cx)) {
                    cx.defer_in(window, move |this, window, cx| {
                        this.toggle_palette(palette::Mode::OpenLink(p.id), window, cx)
                    });
                }
            }))
            .on_action(cx.listener(|this, a: &keymap::RunCommand, window, cx| {
                this.run_command(a.index, a.project.clone(), window, cx)
            }))
            // Also on the root (not only app-wide) so the palette lists it.
            .on_action(|_: &OpenConfig, _, cx| settings_window::open_config(cx))
            .on_action(cx.listener(|this, _: &OpenInitLua, window, cx| {
                let file = crate::lua::ensure_init_file();
                let wi = this.active;
                let pane = this.workspaces[wi].focused_pane;
                if let Err(e) = this.edit_file(wi, pane, &file, true, window, cx) {
                    window.push_notification(
                        Notification::warning(e).title("Can't open init.lua"),
                        cx,
                    );
                }
            }))
            .on_action(cx.listener(|this, _: &ReloadConfig, window, cx| {
                // A toast says how it went.
                let _ = this.reload_settings(window, cx);
            }))
            .on_action(cx.listener(|this, _: &PersistenceCmuxLike, window, cx| {
                this.set_persistence(settings::Persistence::CmuxLike, window, cx)
            }))
            .on_action(cx.listener(|this, _: &PersistenceAbromux, window, cx| {
                this.set_persistence(settings::Persistence::Abromux, window, cx)
            }))
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, w, cx| {
                this.modifiers_changed(&ev.modifiers, w, cx)
            }))
            // Pressing a key while holding ⌘/⌃ means a shortcut, not a look at the hints.
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.set_hints(None, cx);
                // Escape lets go of a dragged row where it was.
                if ev.keystroke.key == "escape"
                    && this.drag_row.is_some()
                    && cx.stop_active_drag(window)
                {
                    this.end_row_drag(cx);
                    cx.stop_propagation();
                }
            }))
            .when(self.resizing_sidebar, |d| d.cursor_col_resize())
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.resizing_sidebar {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.resizing_sidebar = false;
                    } else {
                        this.sidebar_width =
                            f32::from(ev.position.x).clamp(SIDEBAR_MIN, SIDEBAR_MAX);
                        cx.notify();
                    }
                    return;
                }
                let Some((id, axis)) = this.dragging else {
                    return;
                };
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.dragging = None;
                    return;
                }
                let Some(b) = this.split_bounds.borrow().get(&id).copied() else {
                    return;
                };
                let r = if axis == Axis::Horizontal {
                    (ev.position.x - b.origin.x) / b.size.width
                } else {
                    (ev.position.y - b.origin.y) / b.size.height
                };
                let ws = &mut this.workspaces[this.active];
                if let Some(ratio) = ws.root.split_mut(id) {
                    *ratio = r.clamp(0.1, 0.9);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.dragging = None;
                    this.resizing_sidebar = false;
                }),
            )
            .when(sliding.is_some(), |d| d.overflow_hidden())
            .children(sidebar)
            .child(
                div()
                    .when(sliding.is_none(), |d| d.flex_1().min_w_0())
                    .when(sliding.is_some(), |d| {
                        d.flex_none().w(window.viewport_size().width)
                    })
                    .h_full()
                    .flex()
                    .flex_col()
                    .bg(rgb(pal().pane_bg))
                    .when(!self.sidebar, |d| {
                        // Same height as the sidebar's titlebar row so the
                        // traffic lights sit centered in it (macOS only).
                        d.child(
                            div()
                                .h(px(TITLEBAR_H))
                                .flex_none()
                                .flex()
                                .items_center()
                                .pl(px(if abromux_platform::MACOS { 80. } else { 10. }))
                                .pr(px(10.))
                                .gap_1()
                                .bg(rgb(pal().tabbar_bg))
                                .border_b_1()
                                .border_color(rgb(pal().border))
                                .on_mouse_down(MouseButton::Left, |ev, window, _| {
                                    titlebar::drag_or_zoom(ev, window)
                                })
                                .children(self.titlebar_buttons(cx))
                                .children(update_view::pill(cx).map(|p| div().ml_1().child(p)))
                                .child(
                                    div()
                                        .ml_2()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(rgb(pal().muted))
                                        .child(title),
                                ),
                        )
                    })
                    .children(win_tabs)
                    .child({
                        let (bounds, origin) =
                            (self.main_bounds.clone(), self.main_bounds.get().origin);
                        div()
                            .flex_1()
                            .min_h_0()
                            .relative()
                            .child(
                                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                                    .absolute()
                                    .size_full(),
                            )
                            .child(main)
                            .when_some(self.tab_drop, |d, (_, _, r)| {
                                d.child(
                                    div()
                                        .absolute()
                                        .left(r.origin.x - origin.x)
                                        .top(r.origin.y - origin.y)
                                        .w(r.size.width)
                                        .h(r.size.height)
                                        .rounded(px(4.))
                                        .border_2()
                                        .border_color(rgb(pal().accent))
                                        .bg(rgba(pal().drop_tint)),
                                )
                            })
                    }),
            )
            .relative()
            .children(float)
            .children(updates)
            .children(palette)
            .children(toasts)
            // Only where the compositor leaves decorations to the app (GNOME).
            .children(csd::controls(window, quit::request))
            .children(csd::edges(window))
    }
}

/// Rounds `d`'s `corners` like the window's, for borders drawn along its edge.
fn window_corners(d: Div, corners: Corners<bool>) -> Div {
    let r = px(WINDOW_RADIUS);
    d.when(corners.top_left, |d| d.rounded_tl(r))
        .when(corners.top_right, |d| d.rounded_tr(r))
        .when(corners.bottom_right, |d| d.rounded_br(r))
        .when(corners.bottom_left, |d| d.rounded_bl(r))
}

/// A tab icon's colour: Claude's logo keeps its orange, others are muted
/// unless the tab is active.
fn icon_color(name: &str, bright: bool) -> Rgba {
    match name {
        "claude" => rgb(pal().accent_bright),
        _ if bright => rgb(pal().text),
        _ => rgb(pal().muted),
    }
}

/// A tab being dragged, drawn as a chip under the cursor.
#[derive(Clone)]
struct DraggedTab {
    sid: EntityId,
    icon: &'static str,
    title: SharedString,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ts = cx.global::<settings::Settings>().panes.tab_scale();
        render_drag_chip(self.icon, self.title.clone(), ts)
    }
}

/// A multi-pane window tab being dragged to reorder it in the strip.
#[derive(Clone)]
struct DraggedWinTab {
    index: usize,
    icon: &'static str,
    title: SharedString,
}

impl Render for DraggedWinTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ts = cx.global::<settings::Settings>().panes.tab_scale();
        render_drag_chip(self.icon, self.title.clone(), ts)
    }
}

fn render_drag_chip(icon_name: &'static str, title: SharedString, ts: f32) -> Div {
    let z = move |v: f32| px(v * ts);
    div()
        .h(z(TABBAR_H))
        .max_w(z(220.))
        .px(z(10.))
        .flex()
        .items_center()
        .gap(z(6.))
        .rounded(z(5.))
        .border_1()
        .border_color(rgb(pal().accent))
        .bg(rgb(pal().pane_bg))
        .opacity(0.9)
        .text_size(z(12.))
        .text_color(rgb(pal().text))
        .font_family(abromux_platform::fonts::ui())
        .child(
            icon(icon_name)
                .size(z(12.))
                .text_color(icon_color(icon_name, true)),
        )
        .child(div().min_w_0().truncate().child(title))
}

/// A name typed into a single-line field: a newline that slipped in would
/// panic gpui's line shaping wherever the name is drawn.
fn surface_has_claude(s: &Surface, cx: &App) -> bool {
    matches!(s, Surface::Terminal(t) if t.read(cx).has_claude())
}

pub(crate) use abromux_core::text::one_line;

/// Focus a new rename field with its text selected, so typing replaces the
/// old name. The selection waits for the field's focus event: that comes
/// once it has been drawn, and before then an action sent to it goes
/// nowhere (an `on_next_frame` runs before that frame is drawn).
pub(crate) fn focus_selected(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    window
        .subscribe(input, cx, move |_, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::Focus) && !done.replace(true) {
                window.dispatch_action(Box::new(SelectAll), cx);
            }
        })
        .detach();
    input.update(cx, |i, cx| i.focus(window, cx));
}

/// For a rename field's `on_mouse_up`: a double-click selects the whole
/// name rather than one word, so typing replaces it.
pub(crate) fn select_all_on_double_click(ev: &MouseUpEvent, window: &mut Window, cx: &mut App) {
    if ev.click_count >= 2 {
        window.dispatch_action(Box::new(SelectAll), cx);
    }
}

/// The ⌘/⌃ digit that selects item `index` of `count`: 1–8 for the first
/// eight, 9 for the last.
fn shortcut_digit(index: usize, count: usize) -> Option<usize> {
    if index < 8 {
        Some(index + 1)
    } else if index + 1 == count {
        Some(9)
    } else {
        None
    }
}

/// A small rounded label like cmux's shortcut hint pill.
fn hint_pill(text: String) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded_full()
        .bg(rgba(pal().pill_bg))
        .border_1()
        .border_color(rgba(pal().pill_border))
        .shadow_sm()
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(pal().text))
        .child(text)
}

fn main() {
    startup_trace::begin();
    // First, so any panic after it says what and where (crash.rs).
    crash::install();
    // Before any pty: a Finder-launched app may only have 256 files open,
    // a few dozen tabs' worth (abromux_platform::files). The server too.
    abromux_platform::files::raise_open_files_limit();
    // Before anything can reach the server or read a terminal. Its socket
    // is in the state folder (the support folder on macOS), which outlives a
    // login session on Linux; the holder before it kept `hold.sock` in the
    // runtime folder.
    hold::set_dir(channel::state_dir(), channel::runtime_dir());
    pty::on_output(abromux_platform::power::output);
    // Before anything reads config.json, whose "shortcuts" name actions.
    settings::set_shortcut_names(|name| keymap::find(name).is_some());
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "bench-vt") {
        std::process::exit(bench::vt(&args[1..]));
    }
    if args.first().is_some_and(|a| a == "bench-kitty") {
        std::process::exit(bench::kitty(&args[1..]));
    }
    // The background process that keeps shells running (`"persistence":
    // "abromux"`, abromux_server; `hold` is its old name).
    if args.first().is_some_and(|a| a == "server" || a == "hold") {
        std::process::exit(server_command(&args[1..]));
    }
    // Started from a shell of another channel's app (the release starting
    // a nightly, or running its CLI): that app's socket and surface aren't this one's.
    ipc::forget_foreign_env();
    if !args.is_empty() {
        std::process::exit(cli_app::run(args));
    }
    if let Some(code) = cli_app::launch() {
        std::process::exit(code);
    }
    startup_trace::mark("main: before run_app");
    run_app(std::env::var("ABROMUX_CWD").ok());
}

/// The remote hosts in `control_state`'s workspaces.
fn control_link_hosts(state: &serde_json::Value) -> Vec<String> {
    let mut hosts: Vec<String> = vec![];
    for w in state.as_array().into_iter().flatten() {
        for h in w["hosts"].as_array().into_iter().flatten() {
            if let Some(h) = h.as_str().filter(|h| !hosts.iter().any(|x| x == h)) {
                hosts.push(h.to_string());
            }
        }
    }
    hosts
}

/// What the server at `host` is told: the workspaces with something on it,
/// and the session's own workspaces there (to open them again from it).
fn for_host(
    state: &serde_json::Value,
    session: &serde_json::Value,
    host: &str,
) -> (serde_json::Value, serde_json::Value) {
    let on = |w: &serde_json::Value| {
        w["hosts"]
            .as_array()
            .is_some_and(|a| a.iter().any(|h| h == host))
    };
    let ws: Vec<_> = state
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| on(w))
        .cloned()
        .collect();
    let mut sess = session.clone();
    let mine: Vec<_> = session["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| w["host"] == host)
        .map(|w| {
            let mut w = w.clone();
            w["group"] = serde_json::Value::Null;
            w
        })
        .collect();
    sess["workspaces"] = serde_json::json!(mine);
    sess["groups"] = serde_json::json!([]);
    (serde_json::json!(ws), sess)
}

/// `abromux server [--socket PATH] [--control PATH] [--stdio]`: serve, or
/// (`--stdio`) bridge stdin and stdout to this app's server, starting it if
/// needed.
fn server_command(args: &[String]) -> i32 {
    let mut socket = None;
    let mut control = None;
    let mut stdio = false;
    let mut tailnet: Option<abromux_server::tailnet::Config> = None;
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = it.next().map(std::path::PathBuf::from),
            "--control" => control = it.next().map(std::path::PathBuf::from),
            "--stdio" => stdio = true,
            "--tailnet" => {
                let port = it
                    .next_if(|p| p.parse::<u16>().is_ok())
                    .and_then(|p| p.parse().ok());
                tailnet.get_or_insert_default().port =
                    port.unwrap_or(abromux_server::tailnet::DEFAULT_PORT);
            }
            "--tailnet-allow" => {
                let t = tailnet.get_or_insert_with(|| abromux_server::tailnet::Config {
                    port: abromux_server::tailnet::DEFAULT_PORT,
                    ..Default::default()
                });
                t.allow.extend(
                    it.next()
                        .into_iter()
                        .flat_map(|l| l.split(','))
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                );
            }
            _ => {
                eprintln!(
                    "usage: abromux server [--socket PATH] [--control PATH] [--stdio] \
                     [--tailnet [PORT]] [--tailnet-allow LOGINS]"
                );
                return 2;
            }
        }
    }
    let socket = socket.unwrap_or_else(hold::socket_path);
    let res = if stdio {
        let exe = std::env::current_exe().unwrap_or_else(|_| "abromux".into());
        hold::set_control(ipc::socket_path());
        abromux_server::connect_or_start(&socket, &exe, &hold::server_args())
            .and_then(abromux_server::stdio)
    } else {
        let opts = abromux_server::Options {
            version: env!("ABROMUX_VERSION").into(),
            control,
            idle_exit: tailnet.is_none(),
            name: channel::app_name().into(),
            nightly: channel::nightly(),
        };
        if let Some(cfg) = &tailnet {
            match abromux_server::tailnet::start(cfg, &socket) {
                Ok(addrs) => {
                    for a in addrs {
                        eprintln!("abromux server: on the tailnet at {a}");
                    }
                }
                Err(e) => {
                    eprintln!("abromux server: --tailnet: {e}");
                    return 1;
                }
            }
        }
        abromux_server::serve(&socket, &opts)
    };
    match res {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("abromux server: {e}");
            1
        }
    }
}

fn run_app(cwd: Option<String>) {
    // The server this app starts serves its control socket too.
    hold::set_control(ipc::socket_path());
    // A server's other addresses, for remote terminals and links.
    abromux_term::remote::set_alternates(servers::alternates);
    // A copy of a home server's list (`abromux servers home`): up to date
    // at launch and every few minutes after, off the main thread.
    std::thread::spawn(|| {
        loop {
            if let Err(e) = servers::sync_home() {
                eprintln!("servers: {e}");
            }
            if servers::home().is_none() {
                // None now: looked at again when one is set (the CLI writes
                // it, and the next launch picks it up), not polled.
                return;
            }
            std::thread::sleep(std::time::Duration::from_secs(600));
        }
    });
    let app = Application::new().with_assets(Assets);
    // Files opened from Finder (editor.rs). They can come before the window
    // is up, at launch, so they wait in the channel until it is.
    let (opened_tx, mut opened) = futures::channel::mpsc::unbounded::<Vec<String>>();
    app.on_open_urls(move |urls| {
        let _ = opened_tx.unbounded_send(urls);
    });
    startup_trace::mark("Application::new");
    app.run(move |cx: &mut App| {
        startup_trace::mark("app.run: first callback");
        // The keys the native sheets kept in NSUserDefaults, copied into the
        // prefs file once.
        abromux_platform::prefs::import_once(&[quit::SKIP_KEY, SKIP_CLOSE_CLAUDE_KEY]);
        startup_trace::mark("prefs import");
        gpui_component::init(cx);
        startup_trace::mark("gpui_component::init");
        // A broken config file starts with the defaults, and says so once the window is up.
        let (settings, settings_note) = match settings::load_app() {
            Ok(s) => {
                let ignored = settings::ignored_notification(&s);
                (s, ignored)
            }
            Err(e) => (
                settings::Settings::default(),
                Some(settings::error_notification(e)),
            ),
        };
        // Light or dark before anything is drawn, and before the Ghostty
        // config picks its theme for it.
        startup_trace::mark("settings load");
        theme::apply_appearance(settings.app.appearance);
        startup_trace::mark("apply_appearance");
        theme::set_dark(theme::resolve(cx.window_appearance()), cx);
        startup_trace::mark("settings + theme");
        cx.set_global(config::Config::load());
        startup_trace::mark("ghostty config");
        // Off by default: only takes out hooks an earlier run put in.
        if let Err(e) = terminal_browser_panes::set(settings.browser.terminal_browser_panes) {
            eprintln!("abromux: {e}");
        }
        plugins::set_sections(&settings, cx);
        cx.set_global(settings);
        cx.set_global(terminal::HoldShells(session::path().is_some()));
        update::init(
            |cx| {
                cx.global::<settings::Settings>()
                    .app
                    .automatically_check_for_updates
            },
            cx,
        );
        gitlab::init(channel::support_dir(), cx);
        startup_trace::mark("update + gitlab init");
        cx.on_action(|_: &Quit, cx| {
            match cx.active_window().or_else(|| cx.windows().first().copied()) {
                Some(w) => w
                    .update(cx, |_, window, cx| quit::request(window, cx))
                    .unwrap_or_else(|_| cx.quit()),
                None => cx.quit(),
            }
        });
        cx.on_action(|_: &About, cx| about::show(cx));
        cx.on_action(|_: &OpenSettings, cx| settings_window::show(cx));
        cx.on_action(|_: &OpenConfig, cx| settings_window::open_config(cx));
        // The fixed bindings; the shortcuts users can change are in keymap.rs.
        cx.bind_keys([
            // ⌘W, Ctrl+W on Linux (these windows have no shell to take it from).
            KeyBinding::new("secondary-w", about::CloseAbout, Some("About")),
            KeyBinding::new("escape", about::CloseAbout, Some("About")),
            KeyBinding::new(
                "secondary-w",
                settings_window::CloseSettings,
                Some("SettingsWindow"),
            ),
            KeyBinding::new("down", palette::SelectNext, Some("CommandPalette > Input")),
            KeyBinding::new(
                "ctrl-n",
                palette::SelectNext,
                Some("CommandPalette > Input"),
            ),
            KeyBinding::new("up", palette::SelectPrev, Some("CommandPalette > Input")),
            KeyBinding::new(
                "ctrl-p",
                palette::SelectPrev,
                Some("CommandPalette > Input"),
            ),
            KeyBinding::new("enter", palette::Confirm, Some("CommandPalette > Input")),
            KeyBinding::new(
                "alt-enter",
                palette::ConfirmAlt,
                Some("CommandPalette > Input"),
            ),
            KeyBinding::new("escape", palette::Dismiss, Some("CommandPalette > Input")),
            KeyBinding::new("tab", palette::ToggleScope, Some("CommandPalette > Input")),
            KeyBinding::new(
                "shift-tab",
                palette::ToggleScope,
                Some("CommandPalette > Input"),
            ),
            KeyBinding::new("down", browser::SuggestNext, Some("Omnibar > Input")),
            KeyBinding::new("ctrl-n", browser::SuggestNext, Some("Omnibar > Input")),
            KeyBinding::new("up", browser::SuggestPrev, Some("Omnibar > Input")),
            KeyBinding::new("ctrl-p", browser::SuggestPrev, Some("Omnibar > Input")),
            KeyBinding::new(
                "escape",
                browser::DismissSuggestions,
                Some("Omnibar > Input"),
            ),
            KeyBinding::new(
                "shift-backspace",
                browser::RemoveSuggestion,
                Some("Omnibar > Input"),
            ),
            KeyBinding::new("shift-enter", actions::FindPrevious, Some("FindBar")),
        ]);
        // Keybindings run before key listeners; let these reach the PTY.
        cx.bind_keys(
            keymap::PTY_KEYS
                .iter()
                .map(|k| KeyBinding::new(k, NoAction, Some("Terminal"))),
        );
        menu::init(cx);
        keymap::apply(&cx.global::<settings::Settings>().clone(), cx);
        menu::set_menus(cx);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        startup_trace::mark("keys + menus");
        let session = session::load();
        startup_trace::mark("session load");
        let bounds = session
            .as_ref()
            .and_then(|s| s.window)
            .map(|w| session::window_bounds(&w))
            .unwrap_or_else(|| Bounds::centered(None, size(px(1280.), px(820.)), cx));
        let host = Rc::new(RefCell::new(None::<WeakEntity<AbroMux>>));
        let set_host = host.clone();
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(640.), px(400.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some(channel::app_name().into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(14.), px(13.))),
                    }),
                    window_background: WindowBackgroundAppearance::Opaque,
                    // Only empty titlebar areas move it (titlebar.rs), not tab drags.
                    is_movable: false,
                    // Wayland: the window rules' id, and no titlebar drawn by
                    // the app (tiling compositors draw none either).
                    app_id: Some(channel::app_id()),
                    // ABROMUX_CLIENT_DECORATIONS=1 asks for the app's own
                    // (csd.rs), which GNOME gives anyway.
                    window_decorations: Some(
                        if std::env::var_os("ABROMUX_CLIENT_DECORATIONS").is_some_and(|v| v == "1")
                        {
                            WindowDecorations::Client
                        } else {
                            WindowDecorations::Server
                        },
                    ),
                    ..Default::default()
                },
                |window, cx| {
                    appearance::follow(window);
                    if let Some(note) = settings_note {
                        window.defer(cx, move |window, cx| window.push_notification(note, cx));
                    }
                    startup_trace::mark("window created");
                    let view = cx.new(|cx| AbroMux::new(cwd, session, window, cx));
                    startup_trace::mark("AbroMux::new");
                    plugins::set_host(view.downgrade(), cx);
                    *set_host.borrow_mut() = Some(view.downgrade());
                    let layer = cx.new(|cx| alert::Layer::new(view, window, cx));
                    cx.new(|cx| Root::new(layer, window, cx))
                },
            )
            .expect("open window");
        startup_trace::mark("open_window returned");
        // The dock icon (bare binary only; a bundle has its own) takes the
        // main thread ~100 ms: later, once the window and socket are up.
        cx.spawn(async |cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            icon::set_dock_icon();
        })
        .detach();
        cx.activate(true);
        let view = host.borrow_mut().take();
        cx.spawn(async move |cx| {
            let Some(view) = view else { return };
            while let Some(urls) = opened.next().await {
                let paths = editor::paths(&urls);
                if paths.is_empty() {
                    continue;
                }
                let open = window.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.open_paths(paths, window, cx))
                });
                if !matches!(open, Ok(Ok(()))) {
                    break;
                }
            }
        })
        .detach();
    });
}

/// The top of the git checkout `dir` is in.
fn git_top(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    abromux_gitlab::local::git(dir, &["rev-parse", "--show-toplevel"])
        .ok()
        .map(|o| std::path::PathBuf::from(String::from_utf8_lossy(&o).trim()))
}

/// What `hunk diff` compares `repo`'s working tree with, as an argument
/// with a leading space: the commit its branch forked from the default
/// branch at, or nothing (the uncommitted changes), as in
/// [`abromux_gitlab::local::work_spec`].
fn hunk_target(repo: &std::path::Path) -> String {
    use abromux_gitlab::local;
    let spec = local::work_spec(repo);
    spec.strip_prefix("--merge-base ")
        .and_then(|base| local::git(repo, &["merge-base", base, "HEAD"]).ok())
        .map(|o| format!(" {}", String::from_utf8_lossy(&o).trim()))
        .unwrap_or_default()
}

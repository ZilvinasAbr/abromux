//! The session file's model: windows, workspaces, the split tree and each
//! tab, as `session.json` keeps them. Reading, writing and rebuilding the
//! app from one are the app's (`src/session.rs`).

use crate::agent::Agent;
use serde::{Deserialize, Serialize};

/// The session file's format version.
pub const VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Session {
    pub version: u32,
    #[serde(default)]
    pub window: Option<WindowState>,
    pub active: usize,
    #[serde(default = "yes")]
    pub sidebar: bool,
    #[serde(default = "sidebar_width")]
    pub sidebar_width: f32,
    pub workspaces: Vec<WorkspaceState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<GroupState>,
    /// Where the window was with each arrangement of screens it has been
    /// on, latest last, so it goes back when a monitor comes back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub placements: Vec<Placement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notifications: Vec<NotificationState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manual_unread: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activity: Vec<ActivityState>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct NotificationState {
    pub surface: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub at_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bell: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Blocked,
    Working,
    Done,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ActivityState {
    pub surface: usize,
    pub who: String,
    pub state: ActivityKind,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub since_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub program: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct StatusState {
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub program: bool,
}

/// The window's frame (global screen points, from the primary screen's top
/// left) while the screens were `screens`, a key for their arrangement.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Placement {
    pub screens: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct GroupState {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cleanup: bool,
    /// Index into the session's `groups` of the one it's in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<usize>,
    /// Its place in the sidebar, as a workspace's `row`. A session from
    /// before groups had one puts each where its first workspace is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<i64>,
}

fn yes() -> bool {
    true
}

/// The sidebar's width until it's dragged.
pub const SIDEBAR_WIDTH: f32 = 232.;

fn sidebar_width() -> f32 {
    SIDEBAR_WIDTH
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct WindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WorkspaceState {
    /// Its `workspace:N`, kept when it's restored so scripts and the
    /// `$ABROMUX_WORKSPACE_ID` of held shells still name it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<usize>,
    #[serde(default)]
    pub name: Option<String>,
    /// Index of the focused pane in tree order.
    #[serde(default)]
    pub focused: usize,
    /// Its first window tab's panes.
    pub root: NodeState,
    /// Its other window tabs, after the first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tabs: Vec<WinTabState>,
    /// The window tab shown.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub active_tab: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_name: Option<String>,
    /// The app's `Workspace::name_surface`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_surface: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    /// Its place in the sidebar among workspaces and groups: lower is
    /// higher up. Without one they're in the order they're listed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<i64>,
    /// Index into the session's `groups`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<usize>,
    /// Its folder (`workspace.create`'s `folder`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// Environment variables its new terminals get (`workspace.create`'s
    /// `env`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// The server on another machine its terminals run on (`ssh://host`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Its forwarded ports (`abromux forward`): a port on its host, and the
    /// port here it was reached at.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwards: Vec<ForwardState>,
    /// Its pinned tabs, in the sidebar's order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned: Vec<PinState>,
    /// Its sidebar status pills (`set-status` and agent/program statuses).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<StatusState>,
    /// Single-repo git worktree metadata (⇧⌘N).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeState>,
    /// Explicit Jira ticket override (`""` = explicitly unlinked, `None` = auto).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jira_key: Option<String>,
    /// Explicit GitLab MR override (`group/project!iid`, `""` = unlinked, `None` = auto).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mr_key: Option<String>,
}

/// Metadata for a single-repo worktree workspace (⇧⌘N).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct WorktreeState {
    pub repo_name: String,
    pub repo_path: String,
    pub path: String,
    pub base_ref: String,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

/// A window tab of a workspace, past its first.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WinTabState {
    /// Index of its focused pane in tree order.
    #[serde(default)]
    pub focused: usize,
    pub root: NodeState,
}

/// A forwarded port of a workspace.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ForwardState {
    pub host: String,
    pub port: u16,
    pub local: u16,
}

/// A pinned tab: one in the layout, or a hidden one, saved whole.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PinState {
    /// In the layout: its pane's index in tree order, and its index there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<(usize, usize)>,
    /// Hidden: the tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<TabState>,
    /// Hidden: the pane it left (index in tree order), if that's still
    /// open, and where in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<usize>,
    #[serde(default)]
    pub index: usize,
}

impl PinState {
    /// The surface number a hidden held terminal keeps.
    pub fn max_surface(&self) -> usize {
        match &self.hidden {
            Some(TabState::Terminal { surface, .. }) => surface.unwrap_or(0),
            _ => 0,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NodeState {
    Pane {
        #[serde(default)]
        active: usize,
        tabs: Vec<TabState>,
    },
    Split {
        vertical: bool,
        ratio: f32,
        children: Box<[NodeState; 2]>,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
// Saved and read a few times a session; boxing would only cost the code.
#[allow(clippy::large_enum_variant)]
pub enum TabState {
    Terminal {
        cwd: String,
        #[serde(default)]
        font_size: Option<f32>,
        /// Screen and scrollback as VT text (styles kept).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scrollback: Option<String>,
        /// A coding agent to resume (see `crate::agent`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<Agent>,
        /// What programs in it said resumes them (OSC 7577), and its shell's
        /// token while that keeps running (`crate::program_resume`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<crate::program_resume::Saved>,
        /// The tab's name from `rename-tab`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Its terminal in abromux's server, still running (`abromux_term::hold`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        held: Option<String>,
        /// The server on another machine that `held` is on
        /// (`abromux_term::remote`); None for this machine's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
        /// Its surface number, which that terminal's shell has in
        /// `ABROMUX_SURFACE_ID`; only kept with `held`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        surface: Option<usize>,
        /// The file its editor had open (the app's `editor`), opened again
        /// in the editor set then.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edit: Option<String>,
        /// The page terminal-browser showed in it: taken back with `held`
        /// as it was, else opened again on this URL.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<String>,
        /// That terminal-browser ran in the tab's shell (`terminal-browser
        /// open`), which a new shell runs again; else the tab was a browser
        /// tab, which comes back as one.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        page_in_shell: bool,
        /// Internal surface id used to link saved notifications, activity, and status pills.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ref_id: Option<usize>,
    },
    Browser {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// The back/forward list (`BrowserView::history_state`), saved on quit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        history: Option<String>,
        /// Page zoom (⌘= / ⌘-), when not actual size.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zoom: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ref_id: Option<usize>,
    },
    /// A plugin's tab (the app's src/plugins.rs), with what it saved.
    Plugin {
        plugin: String,
        #[serde(default)]
        state: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ref_id: Option<usize>,
    },
}

impl NodeState {
    /// The server ids of the terminals in it that are kept running (`held`).
    pub fn held_ids(&self) -> Vec<String> {
        match self {
            NodeState::Pane { tabs, .. } => tabs
                .iter()
                .filter_map(|t| match t {
                    TabState::Terminal { held, .. } => held.clone(),
                    _ => None,
                })
                .collect(),
            NodeState::Split { children, .. } => {
                let mut v = children[0].held_ids();
                v.extend(children[1].held_ids());
                v
            }
        }
    }

    /// The highest surface number a terminal in it keeps.
    pub fn max_surface(&self) -> usize {
        match self {
            NodeState::Pane { tabs, .. } => tabs
                .iter()
                .filter_map(|t| match t {
                    TabState::Terminal { surface, .. } => *surface,
                    TabState::Browser { .. } | TabState::Plugin { .. } => None,
                })
                .max()
                .unwrap_or(0),
            NodeState::Split { children, .. } => {
                children[0].max_surface().max(children[1].max_surface())
            }
        }
    }
}

/// Forget the terminals' scrollback (the layout-only saves).
pub fn drop_scrollback(n: &mut NodeState) {
    match n {
        NodeState::Pane { tabs, .. } => {
            for t in tabs {
                if let TabState::Terminal { scrollback, .. } = t {
                    *scrollback = None;
                }
            }
        }
        NodeState::Split { children, .. } => children.iter_mut().for_each(drop_scrollback),
    }
}

/// A workspace's name and layout, to tell whether a saved one is open
/// already.
pub fn workspace_key(name: Option<&str>, root: &NodeState) -> String {
    format!("{}\n{}", name.unwrap_or_default(), layout_key(root))
}

/// What a workspace's layout is: its splits and each tab's directory or
/// page.
fn layout_key(n: &NodeState) -> String {
    match n {
        NodeState::Pane { tabs, .. } => {
            let tabs: Vec<String> = tabs
                .iter()
                .map(|t| match t {
                    TabState::Terminal { cwd, .. } => format!("t:{cwd}"),
                    TabState::Browser { url, .. } => format!("b:{url}"),
                    TabState::Plugin { plugin, state, .. } => format!("p:{plugin}:{state}"),
                })
                .collect();
            format!("[{}]", tabs.join(","))
        }
        NodeState::Split {
            vertical, children, ..
        } => format!(
            "({}{}|{})",
            if *vertical { "v" } else { "h" },
            layout_key(&children[0]),
            layout_key(&children[1])
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_tabs_round_trip() {
        let t = TabState::Plugin {
            plugin: "gitlab".into(),
            state: serde_json::json!({ "host": "http://gl.test" }),
            name: Some("Reviews".into()),
            ref_id: None,
        };
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(
            json,
            r#"{"kind":"plugin","plugin":"gitlab","state":{"host":"http://gl.test"},"name":"Reviews"}"#
        );
        let back: TabState = serde_json::from_str(&json).unwrap();
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
        // No state saved: the plugin opens on `null`.
        let bare: TabState = serde_json::from_str(r#"{"kind":"plugin","plugin":"x"}"#).unwrap();
        assert!(matches!(bare, TabState::Plugin { state, .. } if state.is_null()));
    }

    #[test]
    fn terminal_browser_pages() {
        // An older session's terminal has no page.
        let old: TabState = serde_json::from_str(r#"{"kind":"terminal","cwd":"/tmp"}"#).unwrap();
        assert!(matches!(
            old,
            TabState::Terminal {
                page: None,
                page_in_shell: false,
                ..
            }
        ));
        // A held browser tab keeps its page; the flag is left out when false.
        let t: TabState = serde_json::from_str(
            r#"{"kind":"terminal","cwd":"/tmp","held":"1-2","surface":3,"page":"https://a.b/"}"#,
        )
        .unwrap();
        let json = serde_json::to_string(&t).unwrap();
        assert!(json.contains(r#""page":"https://a.b/""#), "{json}");
        assert!(!json.contains("page_in_shell"), "{json}");
        let back: TabState = serde_json::from_str(&json).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn round_trips_and_tolerates_missing_fields() {
        let s = Session {
            version: VERSION,
            window: Some(WindowState {
                x: 10.,
                y: 20.,
                width: 800.,
                height: 600.,
            }),
            active: 1,
            sidebar: false,
            sidebar_width: 300.,
            workspaces: vec![WorkspaceState {
                id: Some(4),
                name: Some("api".into()),
                auto_name: None,
                name_surface: None,
                description: Some("Ship it\n- build".into()),
                color: Some(0x1565c0),
                row: Some(2),
                group: Some(0),
                home: Some("/tmp/ws".into()),
                env: Default::default(),
                host: Some("ssh://box".into()),
                forwards: vec![ForwardState {
                    host: "ssh://box".into(),
                    port: 3000,
                    local: 53000,
                }],
                pinned: vec![
                    PinState {
                        at: Some((0, 1)),
                        hidden: None,
                        pane: None,
                        index: 0,
                    },
                    PinState {
                        at: None,
                        hidden: Some(TabState::Browser {
                            url: "https://acme.atlassian.net/browse/PAY-1".into(),
                            name: None,
                            history: None,
                            zoom: None,
                            ref_id: Some(2),
                        }),
                        pane: Some(0),
                        index: 2,
                    },
                ],
                status: vec![
                    StatusState {
                        key: "deploy".into(),
                        value: "ok".into(),
                        icon: Some("terminal".into()),
                        color: Some(0x7fb069),
                        owner: None,
                        program: false,
                    },
                    StatusState {
                        key: "Claude 7".into(),
                        value: "Done".into(),
                        icon: None,
                        color: Some(0x7fb069),
                        owner: Some(1),
                        program: false,
                    },
                ],
                focused: 1,
                tabs: vec![],
                active_tab: 0,
                worktree: Some(WorktreeState {
                    repo_name: "api".into(),
                    repo_path: "/repos/api".into(),
                    path: "/tmp/worktrees/api/amber-fox".into(),
                    base_ref: "origin/main".into(),
                }),
                jira_key: Some("PAY-1".into()),
                mr_key: Some("acme/api!12".into()),
                root: NodeState::Split {
                    vertical: false,
                    ratio: 0.3,
                    children: Box::new([
                        NodeState::Pane {
                            active: 0,
                            tabs: vec![TabState::Terminal {
                                cwd: "/tmp".into(),
                                font_size: Some(14.),
                                scrollback: Some("\x1b[1mhi\x1b[0m".into()),
                                agent: Some(Agent {
                                    kind: "claude".into(),
                                    session_id: "abc".into(),
                                    cwd: "/tmp".into(),
                                    permission_mode: None,
                                    pid: None,
                                }),
                                resume: Some(crate::program_resume::Saved {
                                    token: Some("tok".into()),
                                    records: vec![],
                                }),
                                name: Some("server".into()),
                                held: Some("4242-3".into()),
                                host: Some("ssh://box".into()),
                                surface: Some(7),
                                edit: Some("/tmp/main.rs".into()),
                                page: Some("https://a.b/".into()),
                                page_in_shell: true,
                                ref_id: Some(1),
                            }],
                        },
                        NodeState::Pane {
                            active: 0,
                            tabs: vec![TabState::Browser {
                                url: "https://example.com".into(),
                                name: None,
                                history: Some("YnBsaXN0".into()),
                                zoom: Some(1.25),
                                ref_id: None,
                            }],
                        },
                    ]),
                },
            }],
            groups: vec![GroupState {
                name: "web".into(),
                color: None,
                collapsed: true,
                cleanup: false,
                parent: None,
                row: Some(0),
            }],
            placements: vec![Placement {
                screens: "0,0,1512x982".into(),
                x: 10.,
                y: 40.,
                width: 800.,
                height: 600.,
            }],
            notifications: vec![NotificationState {
                surface: 1,
                title: "Claude Code".into(),
                body: "Done".into(),
                at_ms: 1_700_000_000_000,
                read: false,
                bell: false,
            }],
            manual_unread: vec![2],
            activity: vec![ActivityState {
                surface: 1,
                who: "Claude".into(),
                state: ActivityKind::Done,
                since_ms: 1_700_000_000_123,
                doing: None,
                asked: None,
                program: false,
                failed: false,
            }],
        };
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Session>(&json).unwrap(), s);

        let mut root = s.workspaces[0].root.clone();
        drop_scrollback(&mut root);
        assert!(json.contains("[1mhi") && !serde_json::to_string(&root).unwrap().contains("[1mhi"));

        let minimal = r#"{"version":1,"active":0,"workspaces":[{"root":{"kind":"pane","tabs":[{"kind":"terminal","cwd":"/"}]}}]}"#;
        let m: Session = serde_json::from_str(minimal).unwrap();
        assert!(
            m.sidebar
                && m.sidebar_width == SIDEBAR_WIDTH
                && m.window.is_none()
                && m.workspaces[0].name.is_none()
                && m.notifications.is_empty()
                && m.manual_unread.is_empty()
                && m.activity.is_empty()
                && m.workspaces[0].status.is_empty()
        );
    }
}

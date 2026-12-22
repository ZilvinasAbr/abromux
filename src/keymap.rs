//! The app's keyboard shortcuts, and the ones the config file sets.
//!
//! `ACTIONS` names every action a shortcut can run, with its default keys
//! and the key context each binding lives in. The config file's
//! `"shortcuts"` map replaces an action's keys by name, and its
//! `"commands"` add palette commands, each with an optional shortcut of its
//! own (`settings.rs`). `apply` rebuilds the keymap from the two, on launch
//! and on every config reload.
//!
//! Keys are gpui keystrokes (`cmd-shift-p`), or macOS symbols (`⌘⇧P`).
//! Several keystrokes separated by spaces are a chord (`ctrl-a h`).
//!
//! The defaults are per OS: `ACTIONS` has macOS's, [`LINUX`] Linux's, and
//! [`Act::defaults`] picks. gpui reads `cmd` as Super on Linux, which the
//! compositor owns, so Linux's use ctrl-shift and ctrl-alt instead.

use crate::keys::{SHIFTED, parse_seq};
use crate::settings::Settings;
use gpui::{Action, App, Global, KeyBinding, KeyBindingContextPredicate, Keystroke};
use std::rc::Rc;

/// An action a shortcut can run.
pub struct Act {
    /// Its key in the config file's `"shortcuts"`.
    pub name: &'static str,
    /// Its title in the palette; the ones without one aren't listed there.
    pub title: Option<&'static str>,
    pub action: fn() -> Box<dyn Action>,
    /// Default keys per key context. A shortcut set in the config file
    /// replaces all of them, and is bound in each of these contexts.
    pub bindings: Keys,
}

/// Keys per key context: `(None, ["cmd-n"])` is app-wide.
pub type Keys = &'static [(Option<&'static str>, &'static [&'static str])];

impl Act {
    /// This OS's default keys, per key context. The contexts are the same on
    /// every OS (a shortcut set in the config file is bound in each).
    pub fn defaults(&self) -> Keys {
        if abromux_platform::MACOS {
            return self.bindings;
        }
        linux_keys(self.name).unwrap_or(self.bindings)
    }
}

macro_rules! acts {
    ($( $name:literal, $title:expr, $action:expr, [$( ($ctx:expr, [$($k:literal),*]) ),*] );* $(;)?) => {
        &[$(Act {
            name: $name,
            title: $title,
            action: || Box::new($action),
            bindings: &[$(($ctx, &[$($k),*])),*],
        }),*]
    };
}

const T: Option<&str> = Some("Terminal");
const B: Option<&str> = Some("Browser");
/// The address bar and the browser's find field.
const BI: Option<&str> = Some("Browser > Input");

/// Every rebindable action, in palette order.
#[rustfmt::skip]
pub const ACTIONS: &[Act] = {
    use crate::*;
    acts![
        "newWorkspace", Some("New Workspace"), NewWorkspace, [(None, ["cmd-n"])];
        "newWorktreeWorkspace", Some("New Project Worktree…"), NewWorktreeWorkspace,
            [(None, ["cmd-shift-n"])];
        "newFolderWorkspace", Some("New Workspace Folder…"), NewFolderWorkspace,
            [(None, ["cmd-shift-i"])];
        "cleanUpWorkspaceFolder", Some("Clean Up and Delete Workspace Folder…"), CleanUpWorkspaceFolder,
            [(None, ["cmd-shift-x"])];
        "startTask", Some("Start Task (Repo / Ticket / MR)…"), StartTask, [(None, ["alt-cmd-n"])];
        "linkJiraTicket", Some("Link Jira Ticket…"), LinkJiraTicket, [(None, [])];
        "linkMergeRequest", Some("Link Merge Request…"), LinkMergeRequest, [(None, [])];
        "renameWorkspace", Some("Rename Workspace…"), RenameWorkspace, [(None, ["cmd-shift-r"])];
        "editWorkspaceDescription", Some("Edit Workspace Description…"), EditDescription,
            [(None, ["alt-cmd-e"])];
        "closeWorkspace", Some("Close Workspace"), CloseWorkspace, [(None, [])];
        "moveWorkspaceUp", Some("Move Workspace Up"), MoveWorkspaceUp, [(None, [])];
        "moveWorkspaceDown", Some("Move Workspace Down"), MoveWorkspaceDown, [(None, [])];
        "newWorkspaceGroup", Some("New Group from Workspace"), NewGroup, [(None, [])];
        "groupWorkspacesByFolder", Some("Group Workspaces by Folder"), GroupByFolder, [(None, [])];
        "groupWorkspacesByServer", Some("Group Workspaces by Server"), GroupByServer, [(None, [])];
        "ungroupWorkspaces", Some("Ungroup Workspaces"), Ungroup, [(None, [])];
        "toggleWorkspaceGroup", Some("Collapse or Expand Group"), ToggleGroup, [(None, [])];
        "collapseAllGroups", Some("Collapse All Groups"), CollapseAllGroups,
            [(None, ["ctrl-cmd-up"])];
        "expandAllGroups", Some("Expand All Groups"), ExpandAllGroups,
            [(None, ["ctrl-cmd-down"])];
        "reopenPreviousSession", Some("Reopen Previous Session"), ReopenSession,
            [(None, ["cmd-shift-o"])];
        "checkForUpdates", Some("Check for Updates"), update::CheckForUpdates, [(None, [])];
        "applyUpdateIfAvailable", Some("Apply Update (If Available)"), update::ApplyUpdate,
            [(None, [])];
        "nextWorkspace", Some("Next Workspace"), NextWorkspace, [(None, ["ctrl-cmd-]"])];
        "previousWorkspace", Some("Previous Workspace"), PrevWorkspace, [(None, ["ctrl-cmd-["])];
        "newTerminal", Some("New Terminal Tab"), NewTerminal, [(None, ["cmd-t"])];
        "newBrowser", Some("New Browser Tab"), NewBrowser, [(None, ["cmd-shift-l"])];
        "newClaudeChat", Some("New Claude Tab"), NewClaudeChat, [(None, ["cmd-shift-t"])];
        "toggleClaudeView", Some("Switch Claude Code: Terminal ↔ Claude Tab"), ToggleClaudeView,
            [(None, ["alt-cmd-y"])];
        "togglePaneLayout", Some("Toggle Layout: Tabs in Panes ↔ Panes in Tabs"),
            TogglePaneLayout, [(None, [])];
        "splitRight", Some("Split Right"), SplitRight, [(None, ["cmd-d"])];
        "splitDown", Some("Split Down"), SplitDown, [(None, ["cmd-shift-d"])];
        "renameTab", Some("Rename Tab…"), RenameTab, [(None, ["cmd-r"])];
        "closeTab", Some("Close Tab"), CloseTab, [(None, ["cmd-w"])];
        "closeAndUnpinTab", Some("Close and Unpin Tab"), CloseAndUnpinTab,
            [(None, ["cmd-shift-w"])];
        "moveTabToNewWorkspace", Some("Move Tab to New Workspace"), MoveTabToNewWorkspace,
            [(None, [])];
        // ⌘⇧] arrives from macOS as cmd-} (shift folded into the key), so
        // "cmd-shift-]" would never match. `normalize` folds it the same way.
        "nextTab", Some("Next Tab"), NextTab, [(None, ["cmd-}", "ctrl-tab"])];
        "previousTab", Some("Previous Tab"), PrevTab, [(None, ["cmd-{", "ctrl-shift-tab"])];
        "lastPane", Some("Focus Last Pane"), LastPane, [(None, [])];
        "navigateBack", Some("Navigate Back"), NavigateBack, [(None, ["alt-cmd-["])];
        "navigateForward", Some("Navigate Forward"), NavigateForward, [(None, ["alt-cmd-]"])];
        "focusLeft", Some("Focus Pane Left"), FocusLeft, [(None, ["alt-cmd-left"])];
        "focusRight", Some("Focus Pane Right"), FocusRight, [(None, ["alt-cmd-right"])];
        "focusUp", Some("Focus Pane Up"), FocusUp, [(None, ["alt-cmd-up"])];
        "focusDown", Some("Focus Pane Down"), FocusDown, [(None, ["alt-cmd-down"])];
        "swapLeft", Some("Swap Pane Left"), SwapLeft, [(None, [])];
        "swapRight", Some("Swap Pane Right"), SwapRight, [(None, [])];
        "swapUp", Some("Swap Pane Up"), SwapUp, [(None, [])];
        "swapDown", Some("Swap Pane Down"), SwapDown, [(None, [])];
        "resizeLeft", Some("Resize Pane Left"), ResizeLeft, [(None, ["ctrl-shift-h"])];
        "resizeRight", Some("Resize Pane Right"), ResizeRight, [(None, ["ctrl-shift-l"])];
        "resizeUp", Some("Resize Pane Up"), ResizeUp, [(None, ["ctrl-shift-k"])];
        "resizeDown", Some("Resize Pane Down"), ResizeDown, [(None, ["ctrl-shift-j"])];
        "flashPane", Some("Flash Focused Pane"), FlashPane, [(None, ["cmd-shift-h"])];
        "toggleZoom", Some("Toggle Pane Zoom"), ToggleZoom, [(None, ["cmd-shift-enter"])];
        "toggleSidebar", Some("Toggle Sidebar"), ToggleSidebar, [(None, ["cmd-b"])];
        "trackTab", Some("Pin or Unpin Tab"), TrackTab, [(None, ["alt-cmd-t"])];
        "openAllLinks", Some("Show All of This Workspace's Pinned Tabs"), OpenAllLinks, [(None, [])];
        "goToMergeRequest", Some("Go to Merge Request…"), GoToMergeRequest,
            [(None, ["cmd-shift-m"])];
        "refreshMergeRequests", Some("Refresh Merge Requests"), RefreshMergeRequests,
            [(None, [])];
        "reviewChanges", Some("Review Changes (Diff of This Workspace's Work)"), ReviewChanges,
            [(None, ["alt-cmd-d"])];
        "reviewInHunk", Some("Review Changes in Hunk (Each Repository Beside)"), ReviewInHunk,
            [(None, [])];
        "openInEditor", Some("Open Workspace in Editor"), OpenInEditor, [(None, [])];
        // ⌘I was the notifications list, which this replaced.
        "showActivity", Some("Show Activity"), ToggleActivity, [(None, ["cmd-.", "cmd-i"])];
        "jumpToUnread", Some("Jump to Latest Unread"), JumpToUnread, [(None, ["cmd-shift-u"])];
        "toggleUnread", Some("Toggle Unread"), ToggleUnread, [(None, ["alt-cmd-u"])];
        "toggleWorkspaceUnread", Some("Mark Workspace as Unread, or Read"),
            ToggleWorkspaceUnread, [(None, [])];
        "markOldestUnreadAndJumpNext", Some("Mark as Oldest Unread and Jump to Next"),
            MarkOldestUnreadAndJumpNext, [(None, ["ctrl-cmd-u"])];
        "commandPalette", None, CommandPalette, [(None, ["cmd-shift-p"])];
        "workspaceSwitcher", None, WorkspaceSwitcher, [(None, ["cmd-p"])];
        // ⌘⇧, arrives as cmd-<.
        "reloadConfig", Some("Reload Config"), ReloadConfig, [(None, ["cmd-<"])];
        "persistenceAbromux", Some("Persistence: abromux (shells keep running, default)"),
            PersistenceAbromux, [(None, [])];
        "persistenceCmuxLike", Some("Persistence: cmux-like (shells end on quit)"),
            PersistenceCmuxLike, [(None, [])];
        "openSettings", Some("Settings…"), OpenSettings, [(None, ["cmd-,"])];
        "openConfig", Some("Open Config File"), OpenConfig, [(None, [])];
        "openInitLua", Some("Open init.lua"), OpenInitLua, [(None, [])];
        "copy", Some("Copy"), terminal::Copy, [(T, ["cmd-c"])];
        "paste", Some("Paste"), terminal::Paste, [(T, ["cmd-v"])];
        "find", Some("Find…"), actions::Find, [(T, ["cmd-f"]), (B, ["cmd-f"]), (BI, ["cmd-f"])];
        "findNext", Some("Find Next"), actions::FindNext, [(T, ["cmd-g"]), (B, ["cmd-g"])];
        "findPrevious", Some("Find Previous"), actions::FindPrevious,
            [(T, ["cmd-shift-g", "alt-cmd-g"]), (B, ["cmd-shift-g", "alt-cmd-g"])];
        "useSelectionForFind", Some("Use Selection for Find"), actions::UseSelectionForFind,
            [(T, ["cmd-e"]), (B, ["cmd-e"])];
        "clearScrollback", Some("Clear Scrollback"), terminal::ClearScrollback, [(T, ["cmd-k"])];
        "restartShell", Some("Restart Shell"), terminal::RestartShell, [(T, [])];
        "increaseFontSize", Some("Increase Font Size"), terminal::IncreaseFontSize,
            [(T, ["cmd-=", "cmd-+"])];
        "decreaseFontSize", Some("Decrease Font Size"), terminal::DecreaseFontSize, [(T, ["cmd--"])];
        "resetFontSize", Some("Reset Font Size"), terminal::ResetFontSize, [(T, ["cmd-0"])];
        "focusAddressBar", Some("Focus Address Bar"), FocusAddressBar, [(None, ["cmd-l"])];
        "back", Some("Back"), browser::Back, [(B, ["cmd-["]), (BI, ["cmd-["])];
        "forward", Some("Forward"), browser::Forward, [(B, ["cmd-]"]), (BI, ["cmd-]"])];
        "reloadPage", Some("Reload Page"), actions::Reload, [(B, ["cmd-r"])];
        "toggleDevTools", Some("Toggle Developer Tools"), browser::ToggleDevTools, [(B, ["alt-cmd-i"])];
        "showConsole", Some("Show JavaScript Console"), browser::ShowConsole, [(B, ["alt-cmd-c"])];
        "toggleDownloads", Some("Show Downloads"), browser::ToggleDownloads, [(B, ["alt-cmd-l"])];
        "zoomIn", Some("Zoom In"), browser::ZoomIn, [(B, ["cmd-=", "cmd-+"]), (BI, ["cmd-=", "cmd-+"])];
        "zoomOut", Some("Zoom Out"), browser::ZoomOut, [(B, ["cmd--"]), (BI, ["cmd--"])];
        "actualSize", Some("Actual Size"), browser::ActualSize, [(B, ["cmd-0"]), (BI, ["cmd-0"])];
        // After Reset Font Size and Actual Size, so it wins their ⌘0 in a
        // terminal or browser; with nothing on the tray it passes the key
        // on to them (`open_top_attention`).
        "openAttention", Some("Go to What Needs Attention"), OpenAttention,
            [(None, ["cmd-0"]), (T, ["cmd-0"]), (B, ["cmd-0"]), (BI, ["cmd-0"])];
        // The Help menu and About: on Linux, with no menu bar, only here.
        "about", Some("About"), About, [(None, [])];
        "openGuide", Some("Help: AbroMux Guide"), menu::OpenGuide, [(None, [])];
        "openShortcutsHelp", Some("Help: Keyboard Shortcuts"), menu::OpenShortcuts, [(None, [])];
        "openRepo", Some("Help: GitHub"), menu::OpenRepo, [(None, [])];
        "openReleases", Some("Help: Releases"), menu::OpenReleases, [(None, [])];
        "reportIssue", Some("Help: Report an Issue"), menu::OpenIssues, [(None, [])];
        "quit", Some("Quit"), Quit, [(None, ["cmd-q"])];
        "workspace1", None, Ws1, [(None, ["cmd-1"])];
        "workspace2", None, Ws2, [(None, ["cmd-2"])];
        "workspace3", None, Ws3, [(None, ["cmd-3"])];
        "workspace4", None, Ws4, [(None, ["cmd-4"])];
        "workspace5", None, Ws5, [(None, ["cmd-5"])];
        "workspace6", None, Ws6, [(None, ["cmd-6"])];
        "workspace7", None, Ws7, [(None, ["cmd-7"])];
        "workspace8", None, Ws8, [(None, ["cmd-8"])];
        "workspace9", None, Ws9, [(None, ["cmd-9"])];
        "tab1", None, Tab1, [(None, ["ctrl-1"])];
        "tab2", None, Tab2, [(None, ["ctrl-2"])];
        "tab3", None, Tab3, [(None, ["ctrl-3"])];
        "tab4", None, Tab4, [(None, ["ctrl-4"])];
        "tab5", None, Tab5, [(None, ["ctrl-5"])];
        "tab6", None, Tab6, [(None, ["ctrl-6"])];
        "tab7", None, Tab7, [(None, ["ctrl-7"])];
        "tab8", None, Tab8, [(None, ["ctrl-8"])];
        "tab9", None, Tab9, [(None, ["ctrl-9"])];
        "link1", None, Link1, [(None, ["alt-cmd-1"])];
        "link2", None, Link2, [(None, ["alt-cmd-2"])];
        "link3", None, Link3, [(None, ["alt-cmd-3"])];
        "link4", None, Link4, [(None, ["alt-cmd-4"])];
        "link5", None, Link5, [(None, ["alt-cmd-5"])];
        "link6", None, Link6, [(None, ["alt-cmd-6"])];
        "link7", None, Link7, [(None, ["alt-cmd-7"])];
        "link8", None, Link8, [(None, ["alt-cmd-8"])];
        "link9", None, Link9, [(None, ["alt-cmd-9"])];
    ]
};

/// Linux's default keys, by action, in place of `ACTIONS`' macOS ones
/// (docs/linux-plan.md, Phase 2). Nothing is on Super: Hyprland and other
/// compositors own it. Plain ctrl-letters belong to the shell, so actions
/// that work from a terminal take ctrl-shift (as Linux terminals do: new tab
/// ctrl-shift-t, copy ctrl-shift-c, ...) or ctrl-alt. Browser-only keys are
/// a browser's own (ctrl-f, ctrl-r, F5, alt-left). Actions with no default
/// key anywhere aren't listed. The tests check that this covers every
/// action that has macOS keys, with the same contexts, and that no key is
/// taken twice.
#[rustfmt::skip]
pub const LINUX: &[(&str, Keys)] = &[
    ("newWorkspace", &[(None, &["ctrl-shift-n"])]),
    ("newWorktreeWorkspace", &[(None, &["ctrl-alt-shift-w"])]),
    ("newFolderWorkspace", &[(None, &["ctrl-alt-n"])]),
    ("cleanUpWorkspaceFolder", &[(None, &["ctrl-alt-x"])]),
    ("startTask", &[(None, &["ctrl-alt-shift-n"])]),
    ("renameWorkspace", &[(None, &["ctrl-alt-r"])]),
    ("editWorkspaceDescription", &[(None, &["ctrl-alt-e"])]),
    ("collapseAllGroups", &[(None, &["ctrl-alt-shift-up"])]),
    ("expandAllGroups", &[(None, &["ctrl-alt-shift-down"])]),
    ("reopenPreviousSession", &[(None, &["ctrl-alt-o"])]),
    ("nextWorkspace", &[(None, &["ctrl-alt-pagedown", "ctrl-alt-]"])]),
    ("previousWorkspace", &[(None, &["ctrl-alt-pageup", "ctrl-alt-["])]),
    ("newTerminal", &[(None, &["ctrl-shift-t"])]),
    ("newBrowser", &[(None, &["ctrl-alt-l"])]),
    ("newClaudeChat", &[(None, &["ctrl-alt-y"])]),
    ("toggleClaudeView", &[(None, &["ctrl-alt-shift-y"])]),
    ("splitRight", &[(None, &["ctrl-shift-o"])]),
    ("splitDown", &[(None, &["ctrl-shift-e"])]),
    ("renameTab", &[(None, &["ctrl-shift-r"])]),
    ("closeTab", &[(None, &["ctrl-shift-w"])]),
    ("closeAndUnpinTab", &[(None, &["ctrl-alt-w"])]),
    ("nextTab", &[(None, &["ctrl-pagedown", "ctrl-tab"])]),
    ("previousTab", &[(None, &["ctrl-pageup", "ctrl-shift-tab"])]),
    ("navigateBack", &[(None, &["ctrl-alt--"])]),
    ("navigateForward", &[(None, &["ctrl-alt-="])]),
    ("focusLeft", &[(None, &["ctrl-alt-left"])]),
    ("focusRight", &[(None, &["ctrl-alt-right"])]),
    ("focusUp", &[(None, &["ctrl-alt-up"])]),
    ("focusDown", &[(None, &["ctrl-alt-down"])]),
    ("resizeLeft", &[(None, &["ctrl-shift-h"])]),
    ("resizeRight", &[(None, &["ctrl-shift-l"])]),
    ("resizeUp", &[(None, &["ctrl-shift-k"])]),
    ("resizeDown", &[(None, &["ctrl-shift-j"])]),
    ("flashPane", &[(None, &["ctrl-alt-h"])]),
    ("toggleZoom", &[(None, &["ctrl-shift-enter"])]),
    ("toggleSidebar", &[(None, &["ctrl-shift-b"])]),
    ("trackTab", &[(None, &["ctrl-alt-t"])]),
    ("goToMergeRequest", &[(None, &["ctrl-shift-m"])]),
    ("reviewChanges", &[(None, &["ctrl-alt-d"])]),
    // Not ctrl-shift-i: that's in PTY_KEYS.
    ("showActivity", &[(None, &["ctrl-alt-i"])]),
    // Not ctrl-shift-u: input methods (IBus, fcitx) take it for Unicode entry.
    ("jumpToUnread", &[(None, &["ctrl-alt-j"])]),
    ("toggleUnread", &[(None, &["ctrl-alt-u"])]),
    ("markOldestUnreadAndJumpNext", &[(None, &["ctrl-alt-shift-j"])]),
    ("commandPalette", &[(None, &["ctrl-shift-p"])]),
    ("workspaceSwitcher", &[(None, &["ctrl-shift-s"])]),
    ("reloadConfig", &[(None, &["ctrl-shift-,"])]),
    ("openSettings", &[(None, &["ctrl-,"])]),
    // ctrl-insert and shift-insert too: Omarchy's Super+C/V send those.
    ("copy", &[(T, &["ctrl-shift-c", "ctrl-insert"])]),
    ("paste", &[(T, &["ctrl-shift-v", "shift-insert"])]),
    ("find", &[(T, &["ctrl-shift-f"]), (B, &["ctrl-f"]), (BI, &["ctrl-f"])]),
    ("findNext", &[(T, &["ctrl-shift-g"]), (B, &["ctrl-g", "f3"])]),
    ("findPrevious", &[(T, &["ctrl-alt-g"]), (B, &["ctrl-shift-g", "shift-f3"])]),
    ("useSelectionForFind", &[(T, &["ctrl-alt-f"]), (B, &["ctrl-alt-f"])]),
    ("clearScrollback", &[(T, &["ctrl-alt-k"])]),
    ("increaseFontSize", &[(T, &["ctrl-=", "ctrl-+"])]),
    ("decreaseFontSize", &[(T, &["ctrl--"])]),
    ("resetFontSize", &[(T, &["ctrl-0"])]),
    ("focusAddressBar", &[(None, &["ctrl-alt-a"])]),
    ("back", &[(B, &["alt-left"]), (BI, &["alt-left"])]),
    ("forward", &[(B, &["alt-right"]), (BI, &["alt-right"])]),
    ("reloadPage", &[(B, &["ctrl-r", "f5"])]),
    ("toggleDevTools", &[(B, &["f12"])]),
    ("showConsole", &[(B, &["ctrl-alt-c"])]),
    ("toggleDownloads", &[(B, &["ctrl-j"])]),
    ("zoomIn", &[(B, &["ctrl-=", "ctrl-+"]), (BI, &["ctrl-=", "ctrl-+"])]),
    ("zoomOut", &[(B, &["ctrl--"]), (BI, &["ctrl--"])]),
    ("actualSize", &[(B, &["ctrl-0"]), (BI, &["ctrl-0"])]),
    // Beside the workspaces' alt-digits; ctrl-0 stays Reset Font Size.
    ("openAttention", &[(None, &["alt-0"]), (T, &[]), (B, &[]), (BI, &[])]),
    ("quit", &[(None, &["ctrl-shift-q"])]),
    // Workspaces on alt-digit, tabs on ctrl-digit as on macOS.
    ("workspace1", &[(None, &["alt-1"])]),
    ("workspace2", &[(None, &["alt-2"])]),
    ("workspace3", &[(None, &["alt-3"])]),
    ("workspace4", &[(None, &["alt-4"])]),
    ("workspace5", &[(None, &["alt-5"])]),
    ("workspace6", &[(None, &["alt-6"])]),
    ("workspace7", &[(None, &["alt-7"])]),
    ("workspace8", &[(None, &["alt-8"])]),
    ("workspace9", &[(None, &["alt-9"])]),
    ("tab1", &[(None, &["ctrl-1"])]),
    ("tab2", &[(None, &["ctrl-2"])]),
    ("tab3", &[(None, &["ctrl-3"])]),
    ("tab4", &[(None, &["ctrl-4"])]),
    ("tab5", &[(None, &["ctrl-5"])]),
    ("tab6", &[(None, &["ctrl-6"])]),
    ("tab7", &[(None, &["ctrl-7"])]),
    ("tab8", &[(None, &["ctrl-8"])]),
    ("tab9", &[(None, &["ctrl-9"])]),
    ("link1", &[(None, &["ctrl-alt-1"])]),
    ("link2", &[(None, &["ctrl-alt-2"])]),
    ("link3", &[(None, &["ctrl-alt-3"])]),
    ("link4", &[(None, &["ctrl-alt-4"])]),
    ("link5", &[(None, &["ctrl-alt-5"])]),
    ("link6", &[(None, &["ctrl-alt-6"])]),
    ("link7", &[(None, &["ctrl-alt-7"])]),
    ("link8", &[(None, &["ctrl-alt-8"])]),
    ("link9", &[(None, &["ctrl-alt-9"])]),
];

/// Keys a terminal always sends on to its program, whatever an app-wide
/// shortcut says (gpui-component binds some of them).
pub const PTY_KEYS: &[&str] = &["tab", "shift-tab", "ctrl-shift-i"];

fn linux_keys(name: &str) -> Option<Keys> {
    LINUX.iter().find(|(n, _)| *n == name).map(|(_, k)| *k)
}

/// Old names a config file may still use: (old, new).
const RENAMED: &[(&str, &str)] = &[("showNotifications", "showActivity")];

pub fn find(name: &str) -> Option<&'static Act> {
    let name = RENAMED
        .iter()
        .find(|(old, _)| *old == name)
        .map_or(name, |(_, new)| new);
    ACTIONS.iter().find(|a| a.name == name)
}

/// The config file's shortcut for `act`, under its name or an old one.
fn user_shortcut<'a>(settings: &'a Settings, act: &Act) -> Option<&'a crate::settings::Shortcut> {
    settings.shortcuts.get(act.name).or_else(|| {
        RENAMED
            .iter()
            .filter(|(_, new)| *new == act.name)
            .find_map(|(old, _)| settings.shortcuts.get(*old))
    })
}

/// A new workspace (`tab` false) or a terminal tab in the focused pane
/// (`tab` true) on the abromux server at `address` (src/servers.rs).
#[derive(Clone, PartialEq, serde::Deserialize, gpui::Action)]
#[action(namespace = abromux, no_json)]
pub struct OnServer {
    pub address: String,
    pub tab: bool,
}

/// Forward `port` of the server at `address` (an offer: crate::forward).
#[derive(Clone, PartialEq, serde::Deserialize, gpui::Action)]
#[action(namespace = abromux, no_json)]
pub struct ForwardOffer {
    pub address: String,
    pub port: u16,
}

/// Opens the workspaces the server at `address` keeps for this app that
/// aren't open here (src/servers.rs).
#[derive(Clone, PartialEq, serde::Deserialize, gpui::Action)]
#[action(namespace = abromux, no_json)]
pub struct OpenFromServer {
    pub address: String,
}

/// Opens a new tab of plugin `id` (src/plugins.rs) in the focused pane.
#[derive(Clone, PartialEq, serde::Deserialize, gpui::Action)]
#[action(namespace = abromux, no_json)]
pub struct OpenPlugin {
    pub id: String,
}

/// Asks for a link plugin `id` opens (its `open_link` palette entry) and
/// opens it in a new tab.
#[derive(Clone, PartialEq, serde::Deserialize, gpui::Action)]
#[action(namespace = abromux, no_json)]
pub struct OpenPluginLink {
    pub id: String,
}

/// Runs `"commands"[index]` of the config file, or of the project file
/// `project` (`settings::find_project`).
#[derive(Clone, PartialEq, serde::Deserialize, gpui::Action)]
#[action(namespace = abromux, no_json)]
pub struct RunCommand {
    pub index: usize,
    #[serde(default)]
    pub project: Option<std::path::PathBuf>,
}

/// The keymap before `apply` added the shortcuts: gpui-component's, the
/// menu's and the fixed ones (palette navigation, keys kept for the PTY).
struct Base(Vec<KeyBinding>);

impl Global for Base {}

/// Bind every action's keys, with the config file's shortcuts and commands
/// in place of the defaults. The first call remembers the keymap as it was,
/// so later calls (on reload) start again from it.
pub fn apply(settings: &Settings, cx: &mut App) {
    if !cx.has_global::<Base>() {
        let keymap = cx.key_bindings();
        let base = keymap.borrow().bindings().cloned().collect();
        cx.set_global(Base(base));
    }
    let mut bindings = cx.global::<Base>().0.clone();
    bindings.extend(bindings_for(settings));
    // Keys a terminal-browser tab keeps: last, so they win over the
    // Terminal bindings in the same view, and bound to nothing, so they fall
    // through to the terminal, which sends them on.
    bindings.extend(crate::terminal_browser::KEYS.iter().map(|k| {
        KeyBinding::new(
            k,
            gpui::NoAction,
            Some(crate::terminal_browser::KEY_CONTEXT),
        )
    }));
    // Reload Page's key (⌘R, ctrl-r on Linux) reloads its page, as in a
    // browser tab, never Rename Tab.
    let reload = find("reloadPage").and_then(|a| a.defaults().first());
    for k in reload.map_or(&[][..], |(_, keys)| keys) {
        bindings.push(KeyBinding::new(
            k,
            crate::actions::Reload,
            Some(crate::terminal_browser::KEY_CONTEXT),
        ));
    }
    cx.clear_key_bindings();
    cx.bind_keys(bindings);
}

/// One keystroke sequence bound to an action in a context.
struct Bind {
    keys: Vec<Keystroke>,
    action: Box<dyn Action>,
    context: Option<String>,
}

/// The predicate for an app-wide `bind` whose keys a key context gives
/// another action (⌘R: Rename Tab, but Reload Page in a browser): every
/// context but those. gpui ranks an app-wide binding as deep as the focused
/// element, so it would beat the context's own key wherever focus sits
/// inside it (the address bar is `Browser > Omnibar > Input`). Contexts
/// where the same action is bound too (Go to What Needs Attention's ⌘0)
/// keep it.
fn app_wide_except(bind: &Bind, binds: &[Bind]) -> Option<String> {
    let mut not = vec![];
    for b in binds {
        let Some(ctx) = &b.context else { continue };
        let same_action = |o: &Bind| {
            o.context.as_ref() == Some(ctx)
                && o.keys == bind.keys
                && o.action.partial_eq(bind.action.as_ref())
        };
        if b.keys == bind.keys
            && !b.action.partial_eq(bind.action.as_ref())
            && !binds.iter().any(same_action)
        {
            let n = format!("!({ctx})");
            if !not.contains(&n) {
                not.push(n);
            }
        }
    }
    (!not.is_empty()).then(|| not.join(" && "))
}

/// The shortcuts' bindings, user ones last so they win over any default
/// that's left. A key the config file gives an action is taken away from
/// whichever default had it: in the same context, or in every context when
/// it's set app-wide.
fn bindings_for(settings: &Settings) -> Vec<KeyBinding> {
    let mut defaults = vec![];
    let mut user = vec![];
    for act in ACTIONS {
        match user_shortcut(settings, act) {
            None => {
                for (ctx, keys) in act.defaults() {
                    for k in *keys {
                        defaults.push(Bind {
                            keys: parse_seq(k).expect("default shortcut parses"),
                            action: (act.action)(),
                            context: ctx.map(Into::into),
                        });
                    }
                }
            }
            Some(s) => {
                let contexts: Vec<Option<String>> = match &s.when {
                    Some(w) => vec![Some(w.clone())],
                    None => act
                        .defaults()
                        .iter()
                        .map(|(c, _)| c.map(Into::into))
                        .collect(),
                };
                for keys in &s.keys {
                    for ctx in &contexts {
                        user.push(Bind {
                            keys: keys.clone(),
                            action: (act.action)(),
                            context: ctx.clone(),
                        });
                    }
                }
            }
        }
    }
    for (index, c) in settings.commands.iter().enumerate() {
        if let Some(s) = &c.shortcut {
            for keys in &s.keys {
                user.push(Bind {
                    keys: keys.clone(),
                    action: Box::new(RunCommand {
                        index,
                        project: None,
                    }),
                    context: s.when.clone(),
                });
            }
        }
    }
    defaults.retain(|d| {
        !user
            .iter()
            .any(|u| u.keys == d.keys && (u.context.is_none() || u.context == d.context))
    });
    let binds: Vec<Bind> = defaults.into_iter().chain(user).collect();
    let predicates: Vec<Option<String>> = binds
        .iter()
        .map(|b| b.context.clone().or_else(|| app_wide_except(b, &binds)))
        .collect();
    binds
        .into_iter()
        .zip(predicates)
        .map(|(b, context)| {
            let keys: Vec<String> = b.keys.iter().map(Keystroke::unparse).collect();
            let predicate =
                context.map(|c| Rc::new(KeyBindingContextPredicate::parse(&c).expect("checked")));
            KeyBinding::load(
                &keys.join(" "),
                b.action,
                predicate,
                false,
                None,
                &gpui::DummyKeyboardMapper,
            )
            .expect("checked")
        })
        .collect()
}

/// An action's keys with `settings`: the config file's if it sets them,
/// else the defaults (each once, though bound in several contexts). True
/// when the config file sets them.
pub fn keys_for(settings: &Settings, act: &Act) -> (Vec<Vec<Keystroke>>, bool) {
    match user_shortcut(settings, act) {
        Some(s) => (s.keys.clone(), true),
        None => {
            let mut keys: Vec<Vec<Keystroke>> = vec![];
            for k in act.defaults().iter().flat_map(|(_, ks)| ks.iter()) {
                let k = parse_seq(k).expect("default shortcut parses");
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
            (keys, false)
        }
    }
}

/// The first of action `name`'s default keys on this OS.
fn default_key(name: &str) -> Option<Keystroke> {
    let k = find(name)?
        .defaults()
        .iter()
        .flat_map(|(_, ks)| ks.iter())
        .next()?;
    parse_seq(k).ok()?.into_iter().next()
}

/// Action `name`'s first default key as this OS writes it (`⌘B`,
/// `Ctrl+Shift+B`), for tooltips and hints; "" if it has none.
pub fn default_label(name: &str) -> String {
    default_key(name).map_or(String::new(), |k| label(&[k]))
}

/// The modifiers of action `name`'s first default key: what to hold to see
/// the digit hints (`workspace1`, `tab1`, `link1`).
pub fn default_modifiers(name: &str) -> Option<gpui::Modifiers> {
    default_key(name).map(|k| k.modifiers)
}

/// A keystroke sequence as the palette and menus show it: `⌘⇧P`.
pub fn label(seq: &[Keystroke]) -> String {
    seq.iter()
        .map(|k| crate::palette::key_label(&k.modifiers, &k.key))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A key pressed in the Settings window's shortcut recorder, as the config
/// file writes it (`cmd-shift-k`), or `None` if it can't be a shortcut: it
/// needs ⌘, ⌃ or ⌥, unless it's a function key, so typing isn't taken over.
pub fn record(ks: &Keystroke) -> Option<String> {
    let m = &ks.modifiers;
    let function_key = ks
        .key
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=20).contains(&n));
    if !(m.platform || m.control || m.alt || function_key) {
        return None;
    }
    let mut k = ks.clone();
    k.key_char = None;
    k.modifiers.function = false;
    // ⌘⇧] arrives as cmd-} with shift still set; the config writes cmd-}.
    if SHIFTED.iter().any(|(_, shifted)| *shifted == k.key) {
        k.modifiers.shift = false;
    }
    let text = k.unparse();
    // Only what the config file reads back as this same key.
    (parse_seq(&text).ok()? == [k]).then_some(text)
}

/// `abromux config shortcuts`: each action's name and its keys with
/// `settings`, marking the ones the config file sets.
pub fn describe(settings: &Settings) -> String {
    let mut out = String::new();
    // Wide enough for the longest name and two spaces.
    let w = ACTIONS.iter().map(|a| a.name.len()).max().unwrap_or(0) + 2;
    for act in ACTIONS {
        let (keys, set) = keys_for(settings, act);
        let keys = if keys.is_empty() {
            "-".into()
        } else {
            keys.iter().map(|k| label(k)).collect::<Vec<_>>().join(", ")
        };
        let mark = if set { "  (config)" } else { "" };
        out.push_str(&format!("{:<w$}{keys}{mark}\n", act.name));
    }
    for c in &settings.commands {
        let keys = c.shortcut.as_ref().map_or("-".into(), |s| {
            s.keys
                .iter()
                .map(|k| label(k))
                .collect::<Vec<_>>()
                .join(", ")
        });
        out.push_str(&format!(
            "{:<w$}{keys}  (command)\n",
            format!("{:?}", c.title)
        ));
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `s` as gpui spells keys on this OS: `cmd` is `super` off macOS.
    pub(crate) fn os_keys(s: &str) -> String {
        let cmd = Keystroke::parse("cmd-a").unwrap().unparse();
        let cmd = cmd.strip_suffix("-a").unwrap().to_string();
        s.split(' ')
            .map(|k| {
                k.split('-')
                    .map(|m| if m == "cmd" { cmd.as_str() } else { m })
                    .collect::<Vec<_>>()
                    .join("-")
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn keys(s: &str) -> Vec<String> {
        parse_seq(s)
            .unwrap()
            .iter()
            .map(Keystroke::unparse)
            .collect()
    }

    #[test]
    fn defaults_parse_and_names_are_unique() {
        for (i, a) in ACTIONS.iter().enumerate() {
            assert!(
                ACTIONS[..i].iter().all(|b| b.name != a.name),
                "{} twice",
                a.name
            );
            for (_, ks) in a.bindings {
                for k in *ks {
                    parse_seq(k).unwrap_or_else(|e| panic!("{}: {e}", a.name));
                }
            }
        }
    }

    #[test]
    fn old_names_still_bind() {
        crate::settings::tests::know_shortcuts();
        assert_eq!(find("showNotifications").unwrap().name, "showActivity");
        let s: Settings =
            serde_json::from_str(r#"{ "shortcuts": { "showNotifications": "cmd-j" } }"#).unwrap();
        let (keys, user) = keys_for(&s, find("showActivity").unwrap());
        assert!(user);
        assert_eq!(keys, vec![parse_seq("cmd-j").unwrap()]);
    }

    #[test]
    fn spellings() {
        assert_eq!(keys("cmd-shift-p"), [os_keys("cmd-shift-p")]);
        assert_eq!(keys("⌘⇧P"), [os_keys("cmd-shift-p")]);
        assert_eq!(keys("cmd-P"), [os_keys("cmd-p")]);
        assert_eq!(keys("command-option-left"), [os_keys("alt-cmd-left")]);
        assert_eq!(keys("⌥⌘←"), [os_keys("alt-cmd-left")]);
        assert_eq!(keys("ctrl-a h"), ["ctrl-a", "h"]);
        assert_eq!(keys("cmd--"), [os_keys("cmd--")]);
        assert_eq!(keys("f12"), ["f12"]);
    }

    #[test]
    fn shift_folds_into_punctuation() {
        assert_eq!(keys("cmd-shift-]"), [os_keys("cmd-}")]);
        assert_eq!(keys("⌘⇧,"), [os_keys("cmd-<")]);
        assert_eq!(keys("cmd-shift-="), [os_keys("cmd-+")]);
        assert_eq!(
            parse_seq("cmd-}").unwrap(),
            parse_seq("cmd-shift-]").unwrap()
        );
    }

    #[test]
    fn user_keys_replace_defaults() {
        crate::settings::tests::know_shortcuts();
        // Clear Scrollback's and New Terminal Tab's keys on this OS (⌘K and
        // ⌘T on macOS), taken by other actions.
        let clear = default_key("clearScrollback").unwrap().unparse();
        let new_tab = default_key("newTerminal").unwrap().unparse();
        let settings: Settings = serde_json::from_str(&format!(
            r#"{{
              "shortcuts": {{ "splitRight": "{clear}", "newWorkspace": null }},
              "commands": [{{ "title": "t", "run": "ls", "shortcut": "{new_tab}" }}]
            }}"#,
        ))
        .unwrap();
        let bindings = bindings_for(&settings);
        let named = |name: &str| -> Vec<String> {
            bindings
                .iter()
                .filter(|b| b.action().name() == name)
                .map(|b| b.keystrokes().iter().map(|k| k.inner().unparse()).collect())
                .collect()
        };
        assert_eq!(named("abromux::SplitRight"), [clear]);
        assert!(named("abromux::NewWorkspace").is_empty());
        // An app-wide key takes the default away in every context.
        assert!(named("terminal::ClearScrollback").is_empty());
        assert!(named("abromux::NewTerminal").is_empty());
        assert_eq!(named("abromux::RunCommand"), [new_tab]);
        assert_eq!(named("pane::Find").len(), 3, "one per context");
    }

    /// A context's own key wins over an app-wide one anywhere inside it:
    /// ⌘R reloads a browser page even from its address bar, and renames
    /// the tab elsewhere. ⌘0 still goes to What Needs Attention first.
    #[test]
    fn context_keys_win_inside_their_context() {
        crate::settings::tests::know_shortcuts();
        let keymap = gpui::Keymap::new(bindings_for(&Settings::default()));
        let first = |key: &str, path: &str| -> Vec<&'static str> {
            let stack: Vec<gpui::KeyContext> = path
                .split(' ')
                .map(|c| gpui::KeyContext::parse(c).unwrap())
                .collect();
            let ks = [Keystroke::parse(&os_keys(key)).unwrap()];
            let (found, _) = keymap.bindings_for_input(&ks, &stack);
            found.iter().map(|b| b.action().name()).collect()
        };
        let reload = default_key("reloadPage").unwrap().unparse();
        let reload = reload.as_str();
        assert_eq!(
            first(reload, "AbroMux Browser Omnibar Input")[0],
            "pane::Reload"
        );
        assert_eq!(first(reload, "AbroMux Browser")[0], "pane::Reload");
        assert_eq!(first(reload, "AbroMux Terminal")[0], "abromux::RenameTab");
        if abromux_platform::MACOS {
            assert_eq!(
                first("cmd-0", "AbroMux Browser Omnibar Input")[0],
                "abromux::OpenAttention"
            );
            assert_eq!(
                first("cmd-0", "AbroMux Terminal")[0],
                "abromux::OpenAttention"
            );
        }
    }

    #[test]
    fn recorded_keys() {
        let rec = |s: &str| {
            let mut k = Keystroke::parse(s).unwrap();
            k.key_char = Some("x".into());
            record(&k)
        };
        assert_eq!(
            rec("cmd-shift-k").as_deref(),
            Some(os_keys("cmd-shift-k").as_str())
        );
        assert_eq!(
            rec("alt-cmd-left").as_deref(),
            Some(os_keys("alt-cmd-left").as_str())
        );
        assert_eq!(
            rec("cmd-shift-}").as_deref(),
            Some(os_keys("cmd-}").as_str())
        );
        assert_eq!(
            rec("cmd-shift-<").as_deref(),
            Some(os_keys("cmd-<").as_str())
        );
        assert_eq!(rec("f5").as_deref(), Some("f5"));
        assert_eq!(rec("k"), None, "plain keys are for typing");
        assert_eq!(rec("shift-k"), None);
    }

    #[test]
    fn keys_for_defaults_and_config() {
        crate::settings::tests::know_shortcuts();
        let settings: Settings =
            serde_json::from_str(r#"{ "shortcuts": { "splitRight": "cmd-k" } }"#).unwrap();
        let labels = |name: &str| {
            let (keys, set) = keys_for(&settings, find(name).unwrap());
            (keys.iter().map(|k| label(k)).collect::<Vec<_>>(), set)
        };
        let os = |mac: &str, linux: &str| {
            let k = if abromux_platform::MACOS { mac } else { linux };
            vec![label(&parse_seq(k).unwrap())]
        };
        assert_eq!(labels("splitRight"), (os("cmd-k", "cmd-k"), true));
        // Bound in three contexts, listed once.
        let find_keys = if abromux_platform::MACOS {
            os("cmd-f", "")
        } else {
            // ctrl-f in the browser, which has no shell to take it from.
            [os("", "ctrl-shift-f"), os("", "ctrl-f")].concat()
        };
        assert_eq!(labels("find"), (find_keys, false));
        assert_eq!(labels("openSettings"), (os("cmd-,", "ctrl-,"), false));
    }

    /// Every action with macOS keys has Linux ones, in the same contexts.
    #[test]
    fn linux_covers_every_action() {
        for (name, _) in LINUX {
            assert!(
                find(name).is_some(),
                "LINUX names {name}, which isn't an action"
            );
        }
        for a in ACTIONS {
            let has_keys = a.bindings.iter().any(|(_, ks)| !ks.is_empty());
            let Some(linux) = linux_keys(a.name) else {
                assert!(!has_keys, "{} has macOS keys but none in LINUX", a.name);
                continue;
            };
            let ctx = |k: Keys| k.iter().map(|(c, _)| *c).collect::<Vec<_>>();
            assert_eq!(ctx(linux), ctx(a.bindings), "{}: contexts differ", a.name);
            for (_, ks) in linux {
                for k in *ks {
                    parse_seq(k).unwrap_or_else(|e| panic!("{}: {e}", a.name));
                }
            }
        }
    }

    /// Linux's defaults leave Super to the compositor, plain ctrl-letters to
    /// the shell (except in the browser, which has no shell), and take no
    /// key twice where both bindings would apply.
    #[test]
    fn linux_keys_dont_clash() {
        let mut seen: Vec<(Option<&str>, Keystroke, &str)> = PTY_KEYS
            .iter()
            .map(|k| (T, parse_seq(k).unwrap().remove(0), "PTY_KEYS"))
            .collect();
        for (name, keys) in LINUX {
            for (ctx, ks) in *keys {
                for k in *ks {
                    let k = parse_seq(k).unwrap().remove(0);
                    let m = k.modifiers;
                    assert!(!m.platform, "{name}: {} uses Super", k.unparse());
                    let plain_ctrl_letter = m.control
                        && !m.shift
                        && !m.alt
                        && k.key.len() == 1
                        && k.key.chars().all(|c| c.is_ascii_alphabetic());
                    assert!(
                        !plain_ctrl_letter || *ctx == B || *ctx == BI,
                        "{name}: {} would take the shell's key",
                        k.unparse()
                    );
                    for (c, other, by) in &seen {
                        let overlap = c == ctx || c.is_none() || ctx.is_none();
                        assert!(
                            !(overlap && *other == k),
                            "{} is both {by} and {name}",
                            k.unparse()
                        );
                    }
                    seen.push((*ctx, k, name));
                }
            }
        }
    }
}

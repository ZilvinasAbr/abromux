//! Notifications from terminals (OSC 9/99/777, the bell) and `abromux
//! notify`: the Activity view's unread section (activity.rs), the ring on panes that want attention,
//! the sidebar's latest-notification line, ⌘⇧U, banners and the dock badge.
//!
//! A notification is read once you look at its terminal: the window is
//! active and it's the focused tab of the selected workspace.

use crate::{AbroMux, notify_hook, settings::Alert, workspace::Workspace};
use abromux_platform::{notify, tray};
use gpui::{prelude::*, *};
use std::time::{Duration, SystemTime};

/// Oldest ones are dropped past this.
pub(crate) const KEEP: usize = 200;
/// Unread notifications listed in the menu-bar extra.
const MENU_RECENT: usize = 10;

pub struct Notification {
    pub id: usize,
    pub surface: EntityId,
    pub title: String,
    pub body: String,
    pub at: SystemTime,
    pub read: bool,
    /// A bell (BEL) rather than a message: no banner, and repeats merge.
    pub bell: bool,
}

pub use abromux_core::notify_hook::Kind;

impl Notification {
    /// One line for the sidebar and lists: "title: body".
    pub fn text(&self) -> String {
        match (self.title.is_empty(), self.body.is_empty()) {
            (false, false) => format!("{}: {}", self.title, self.body),
            (true, _) => self.body.clone(),
            (_, true) => self.title.clone(),
        }
    }
}

impl AbroMux {
    /// Record a notification from `surface`. Returns its id, or None for a
    /// bell you were looking at or a kind turned off.
    pub(crate) fn add_notification(
        &mut self,
        surface: EntityId,
        title: String,
        body: String,
        kind: Kind,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bell = kind == Kind::Bell;
        let alert = cx
            .try_global::<crate::settings::Settings>()
            .map_or(Alert::Banner, |s| s.notifications.alert(kind));
        if alert == Alert::Off {
            return None;
        }
        // An unread-only kind starts with no banner; hooks may still ask one.
        let banner = alert == Alert::Banner;
        let viewing = self.viewing(surface, window);
        if bell && viewing {
            return None;
        }
        if bell
            && let Some(last) = self
                .notifications
                .iter_mut()
                .rev()
                .find(|n| n.surface == surface)
            && last.bell
            && !last.read
        {
            last.at = SystemTime::now();
            return Some(last.id);
        }
        // The same message twice in a row (an agent's hook and its own OSC 9
        // both reporting it) is one notification.
        if !bell
            && !body.is_empty()
            && let Some(last) = self
                .notifications
                .iter_mut()
                .rev()
                .find(|n| n.surface == surface)
            && !last.read
            && last.body == body
            && last.at.elapsed().is_ok_and(|d| d < Duration::from_secs(10))
        {
            last.at = SystemTime::now();
            return Some(last.id);
        }
        let title = if title.is_empty() {
            self.surface_title(surface, cx).unwrap_or_default()
        } else {
            title
        };
        let body = if body.is_empty() && bell {
            "Bell".into()
        } else {
            body
        };
        self.next_notification += 1;
        let id = self.next_notification;
        let hooks: Vec<_> = cx
            .try_global::<crate::settings::Settings>()
            .map(|s| s.notifications.hooks.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|h| h.enabled)
            .collect();
        let hooked = !bell && !hooks.is_empty();
        if hooked {
            let effects = notify_hook::Effects {
                desktop: banner,
                sound: banner,
                ..Default::default()
            };
            let note = notify_hook::Input {
                id,
                kind: Some(kind.as_str().into()),
                title: title.clone(),
                body: body.clone(),
                focused_panel: viewing,
                effects,
                ..Default::default()
            };
            self.run_hooks(surface, note, hooks, window, cx);
        } else if !bell && banner && !window.is_window_active() {
            notify::post(id, banner_title(&title), &body, true);
        }
        if !bell {
            self.emit_for(
                "notification",
                surface,
                serde_json::json!({ "id": id, "title": title, "body": body, "kind": kind.as_str() }),
            );
        }
        self.notifications.push(Notification {
            id,
            surface,
            title,
            body,
            at: SystemTime::now(),
            read: viewing,
            bell,
        });
        let excess = self.notifications.len().saturating_sub(KEEP);
        self.notifications.drain(..excess);
        // With hooks, they decide first whether it stays unread.
        if !viewing && !hooked {
            self.lift_notified(surface, cx);
        }
        self.refresh_unread(cx);
        cx.notify();
        Some(id)
    }

    /// `app.reorderOnNotification`: the workspace of `surface`, which just
    /// got an unread notification, to the top of the sidebar (of its group,
    /// for one in a group), as cmux does.
    fn lift_notified(&mut self, surface: EntityId, cx: &mut Context<Self>) {
        let on = cx
            .try_global::<crate::settings::Settings>()
            .is_none_or(|s| s.app.reorder_on_notification);
        if let Some(i) = on
            .then(|| self.workspaces.iter().position(|w| w.owns(surface)))
            .flatten()
        {
            self.workspace_to_top(i, cx);
        }
    }

    /// Pass notification `note` (its id, kind, text and starting effects)
    /// through `notifications.hooks` off the main thread, then apply what
    /// they decided (`notify_hook`). It's recorded meanwhile; its banner
    /// waits for them.
    fn run_hooks(
        &self,
        surface: EntityId,
        note: notify_hook::Input,
        hooks: Vec<crate::settings::NotificationHook>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let id = note.id;
        let ws = self.workspaces.iter().find(|w| w.owns(surface));
        let input = notify_hook::Input {
            workspace: ws.map(|w| format!("workspace:{}", w.id)),
            surface: self
                .surface_refs
                .get(&surface)
                .map(|r| format!("surface:{r}")),
            cwd: ws.and_then(|w| w.cwd(cx)),
            app_focused: window.is_window_active(),
            socket: self
                .socket
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            ..note
        };
        let task = cx.background_spawn(async move { notify_hook::run(&hooks, &input) });
        cx.spawn_in(window, async move |this, cx| {
            let out = task.await;
            let _ = this.update_in(cx, |this, window, cx| this.apply_hooks(id, out, window, cx));
        })
        .detach();
    }

    fn apply_hooks(
        &mut self,
        id: usize,
        out: notify_hook::Outcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(e) = out.error {
            let note = gpui_component::notification::Notification::warning(e)
                .title("Notification hook failed");
            gpui_component::WindowExt::push_notification(window, note, cx);
        }
        let Some(i) = self.notifications.iter().position(|n| n.id == id) else {
            return;
        };
        cx.notify();
        if !out.effects.record {
            self.notifications.remove(i);
            self.refresh_unread(cx);
            return;
        }
        let n = &mut self.notifications[i];
        n.title = out.title;
        n.body = out.body;
        if !out.effects.mark_unread {
            n.read = true;
        }
        if !n.read {
            let surface = n.surface;
            self.lift_notified(surface, cx);
        }
        let n = &self.notifications[i];
        if out.effects.desktop && !window.is_window_active() {
            notify::post(id, banner_title(&n.title), &n.body, out.effects.sound);
        }
        self.refresh_unread(cx);
    }

    fn surface_title(&self, surface: EntityId, cx: &App) -> Option<String> {
        self.workspaces
            .iter()
            .flat_map(|w| w.all_surfaces())
            .find(|s| s.entity_id() == surface)
            .map(|s| s.title(cx))
    }

    /// Whether you're looking at `surface` right now.
    fn viewing(&self, surface: EntityId, window: &Window) -> bool {
        window.is_window_active()
            && self
                .ws()
                .focused_surface()
                .is_some_and(|s| s.entity_id() == surface)
    }

    /// Mark what you're looking at as read and keep the dock badge current.
    /// Runs on every render, which follows focus and window changes.
    ///
    /// Only a change of what you look at counts, so ⌥⌘U can mark the
    /// terminal in front of you unread and it stays so until you look away
    /// and back.
    pub(crate) fn mark_viewed(&mut self, window: &Window, cx: &App) {
        let viewing = self
            .ws()
            .focused_surface()
            .map(|s| s.entity_id())
            .filter(|_| window.is_window_active());
        if viewing != self.last_viewed {
            self.last_viewed = viewing;
            if let Some(id) = viewing {
                self.mark_surface_read(id);
            }
        }
        self.refresh_unread(cx);
    }

    /// Bring the dock badge and the menu-bar extra up to date. Runs on
    /// render and after every socket request and hook, so they follow
    /// along while the window isn't drawing (hidden, screen locked).
    pub(crate) fn refresh_unread(&mut self, cx: &App) {
        let unread = self.notifications.iter().filter(|n| !n.read).count();
        if unread != self.badge {
            self.badge = unread;
            notify::set_badge(unread);
        }
        self.update_menubar(unread, cx);
    }

    /// Rebuild the menu-bar extra if what it shows changed.
    fn update_menubar(&mut self, unread: usize, cx: &App) {
        use std::hash::{Hash as _, Hasher as _};
        let show = cx
            .try_global::<crate::settings::Settings>()
            .is_none_or(|s| s.notifications.show_in_menu_bar);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        show.hash(&mut h);
        unread.hash(&mut h);
        for n in self
            .notifications
            .iter()
            .rev()
            .filter(|n| !n.read)
            .take(MENU_RECENT)
        {
            n.id.hash(&mut h);
            n.title.hash(&mut h);
            n.body.hash(&mut h);
        }
        let key = h.finish();
        if self.menubar == Some(key) {
            return;
        }
        let recent: Vec<tray::Entry> = self
            .notifications
            .iter()
            .rev()
            .filter(|n| !n.read)
            .take(MENU_RECENT)
            .map(|n| tray::Entry {
                id: n.id,
                text: menu_line(&n.text()),
            })
            .collect();
        self.menubar = Some(key);
        tray::update(show, unread, &recent);
    }

    /// Something chosen in the menu-bar extra.
    pub(crate) fn menubar_pick(
        &mut self,
        pick: tray::Pick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use tray::Pick;
        if !matches!(pick, Pick::MarkAllRead | Pick::ClearAll | Pick::Quit) {
            cx.activate(true);
            window.activate_window();
        }
        match pick {
            Pick::ShowApp => {}
            Pick::ShowActivity => {
                self.activity_open = true;
                self.sidebar = true;
                cx.notify();
            }
            Pick::JumpToUnread => {
                self.jump_to_unread(window, cx);
            }
            Pick::MarkAllRead => {
                for n in self.notifications.iter_mut() {
                    n.read = true;
                }
                self.manual_unread.clear();
                cx.notify();
            }
            Pick::ClearAll => self.clear_notifications(cx),
            Pick::Settings => window.dispatch_action(Box::new(crate::OpenSettings), cx),
            Pick::Quit => window.dispatch_action(Box::new(crate::Quit), cx),
            Pick::Open(id) => {
                self.open_notification(id, window, cx);
            }
        }
        self.refresh_unread(cx);
    }

    pub(crate) fn surface_unread(&self, surface: EntityId) -> bool {
        self.manual_unread.contains(&surface)
            || self
                .notifications
                .iter()
                .any(|n| n.surface == surface && !n.read)
    }

    pub(crate) fn ws_unread(&self, ws: &Workspace) -> bool {
        self.latest_unread(ws).is_some() || self.manual_unread.iter().any(|&s| ws.owns(s))
    }

    /// Mark everything from `surface` read, a manual mark included.
    pub(crate) fn mark_surface_read(&mut self, surface: EntityId) {
        self.manual_unread.remove(&surface);
        for n in self
            .notifications
            .iter_mut()
            .filter(|n| n.surface == surface)
        {
            n.read = true;
        }
    }

    /// Mark `surface` unread: its newest notification, or the surface itself
    /// if it has none.
    pub(crate) fn mark_surface_unread(&mut self, surface: EntityId) {
        match self
            .notifications
            .iter_mut()
            .rev()
            .find(|n| n.surface == surface)
        {
            Some(n) => n.read = false,
            None => {
                self.manual_unread.insert(surface);
            }
        }
    }

    /// ⌥⌘U: the focused terminal unread if it's read, read if it's unread.
    pub(crate) fn toggle_unread(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.ws().focused_surface().map(|s| s.entity_id()) else {
            return false;
        };
        if self.surface_unread(id) {
            self.mark_surface_read(id);
        } else {
            self.mark_surface_unread(id);
        }
        cx.notify();
        true
    }

    /// Workspace `wi` unread if it's read (its focused tab, which switching
    /// to it lands on, so switching to it reads it again), or every tab in
    /// it read if anything in it is unread.
    pub(crate) fn toggle_workspace_unread(&mut self, wi: usize, cx: &mut Context<Self>) {
        let Some(ws) = self.workspaces.get(wi) else {
            return;
        };
        if self.ws_unread(ws) {
            let ids: Vec<EntityId> = ws.surfaces().map(|s| s.entity_id()).collect();
            for id in ids {
                self.mark_surface_read(id);
            }
        } else if let Some(id) = ws.focused_surface().map(|s| s.entity_id()) {
            self.mark_surface_unread(id);
        }
        self.refresh_unread(cx);
        cx.notify();
    }

    /// ⌃⌘U: put the focused terminal's newest notification at the back of
    /// the unread queue (unread, but oldest), then jump to the newest unread
    /// elsewhere. Works through a pile of them one at a time, coming back to
    /// this one last. False if there was nowhere else to go.
    pub(crate) fn mark_oldest_and_jump_next(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(id) = self.ws().focused_surface().map(|s| s.entity_id()) else {
            return false;
        };
        match self.notifications.iter().rposition(|n| n.surface == id) {
            Some(i) => {
                let mut n = self.notifications.remove(i);
                n.read = false;
                self.notifications.insert(0, n);
            }
            None => {
                self.manual_unread.insert(id);
            }
        }
        cx.notify();
        match self.next_unread(Some(id)) {
            Some(Unread::Notification(n)) => self.open_notification(n, window, cx),
            Some(Unread::Surface(s)) => self.open_surface(s, window, cx),
            None => false,
        }
    }

    /// The newest unread notification not from `skip`, else a surface
    /// marked unread by hand.
    fn next_unread(&self, skip: Option<EntityId>) -> Option<Unread> {
        self.notifications
            .iter()
            .rev()
            .find(|n| !n.read && Some(n.surface) != skip)
            .map(|n| Unread::Notification(n.id))
            .or_else(|| {
                self.manual_unread
                    .iter()
                    .find(|&&s| Some(s) != skip && self.workspaces.iter().any(|w| w.owns(s)))
                    .map(|&s| Unread::Surface(s))
            })
    }

    /// Select `surface`'s workspace and tab, and mark it read.
    pub(crate) fn open_surface(
        &mut self,
        surface: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.record_nav();
        // A hidden pinned tab comes back into the layout first.
        self.show_hidden(surface, false, window, cx);
        let Some(wi) = self.workspaces.iter().position(|w| w.owns(surface)) else {
            return false;
        };
        self.mark_surface_read(surface);
        self.focus_surface(surface, cx);
        self.select_workspace(wi, window, cx);
        true
    }

    /// Remove notification `id`. False if there's none.
    pub(crate) fn dismiss_notification(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let before = self.notifications.len();
        self.notifications.retain(|n| n.id != id);
        cx.notify();
        self.notifications.len() < before
    }

    /// Remove every read notification; how many went.
    pub(crate) fn dismiss_read(&mut self, cx: &mut Context<Self>) -> usize {
        let before = self.notifications.len();
        self.notifications.retain(|n| !n.read);
        cx.notify();
        before - self.notifications.len()
    }

    pub(crate) fn latest_unread(&self, ws: &Workspace) -> Option<&Notification> {
        self.notifications
            .iter()
            .rev()
            .find(|n| !n.read && ws.owns(n.surface))
    }

    /// A closed surface takes its notifications with it.
    pub(crate) fn forget_notifications(&mut self, surface: EntityId) {
        self.notifications.retain(|n| n.surface != surface);
        self.manual_unread.remove(&surface);
    }

    /// Select the notification's terminal and mark it read.
    pub(crate) fn open_notification(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.record_nav();
        let Some(n) = self.notifications.iter_mut().find(|n| n.id == id) else {
            return false;
        };
        n.read = true;
        let surface = n.surface;
        self.manual_unread.remove(&surface);
        self.show_hidden(surface, false, window, cx);
        let Some(wi) = self.workspaces.iter().position(|w| w.owns(surface)) else {
            return false;
        };
        self.focus_surface(surface, cx);
        self.select_workspace(wi, window, cx);
        true
    }

    /// ⌘⇧U: the newest unread notification. False if there's none.
    /// A terminal marked unread by hand counts when no notification is.
    pub(crate) fn jump_to_unread(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.next_unread(None) {
            Some(Unread::Notification(id)) => self.open_notification(id, window, cx),
            Some(Unread::Surface(s)) => self.open_surface(s, window, cx),
            None => false,
        }
    }

    pub(crate) fn clear_notifications(&mut self, cx: &mut Context<Self>) {
        self.notifications.clear();
        self.manual_unread.clear();
        cx.notify();
    }
}

enum Unread {
    Notification(usize),
    Surface(EntityId),
}

/// A menu-bar item's title: one line of at most 60 characters.
fn menu_line(text: &str) -> String {
    let line = crate::one_line(text);
    match line.char_indices().nth(59) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line,
    }
}

fn banner_title(title: &str) -> &str {
    if title.is_empty() {
        crate::channel::app_name()
    } else {
        title
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_menu_lines_are_cut() {
        use super::menu_line;
        assert_eq!(menu_line("a\nb"), "a b");
        let long = "x".repeat(80);
        assert_eq!(menu_line(&long).chars().count(), 60);
        assert!(menu_line(&long).ends_with('…'));
    }
}

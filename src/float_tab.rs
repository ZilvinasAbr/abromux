//! A blocked agent's terminal floated over the workspace on screen, to
//! answer it without leaving: clicking a Blocked row in the "Needs
//! attention" tray or the Activity view opens it. It closes when the agent
//! stops waiting, on ⌘W, a click outside it, or its ×; "Go to tab" goes
//! to the tab itself instead.
//!
//! Only terminals float. A Claude tab is a page in a native web view, which
//! can't be drawn inside this overlay, so its row goes to the tab as before.
//! A terminal that's already on screen in this workspace just gets focus.

use crate::{AbroMux, activity::State, theme::*, workspace::Surface};
use gpui::{prelude::*, *};

pub(crate) struct FloatTab {
    pub surface: EntityId,
    /// It was blocked when it opened, so it closes once it isn't.
    was_blocked: bool,
}

impl AbroMux {
    /// Float terminal `surface` over the workspace on screen, or go to it
    /// when it can't or needn't float.
    pub(crate) fn open_float(
        &mut self,
        surface: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let floats = matches!(self.find_tab(surface), Some(Surface::Terminal(_)))
            && !self.shown_here(surface);
        if !floats {
            self.float = None;
            self.open_surface(surface, window, cx);
            return;
        }
        self.float = Some(FloatTab {
            surface,
            was_blocked: self.is_blocked(surface),
        });
        self.mark_surface_read(surface);
        self.sync_webviews(cx);
        if let Some(s) = self.find_tab(surface) {
            window.defer(cx, move |window, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn close_float(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.float.take().is_some() {
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    /// The floated terminal, if any; drops it when it's gone, now on screen
    /// in its own pane (you went to its workspace), or no longer waiting.
    /// Runs at the start of each render, before the panes are drawn, so a
    /// terminal is never drawn in two places.
    pub(crate) fn check_float(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = &self.float else { return };
        let s = f.surface;
        let done = self.find_tab(s).is_none()
            || self.shown_here(s)
            || (f.was_blocked && !self.is_blocked(s));
        if done {
            self.close_float(window, cx);
        }
    }

    pub(crate) fn float_surface(&self) -> Option<EntityId> {
        self.float.as_ref().map(|f| f.surface)
    }

    fn is_blocked(&self, s: EntityId) -> bool {
        self.activity
            .get(&s)
            .is_some_and(|e| e.state == State::Blocked)
    }

    /// Whether `s` is drawn in a pane of the workspace on screen.
    fn shown_here(&self, s: EntityId) -> bool {
        let ws = self.ws();
        ws.panes()
            .any(|p| ws.shows(p.id) && p.active_surface().is_some_and(|t| t.entity_id() == s))
    }

    pub(crate) fn render_float(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let surface = self.float.as_ref()?.surface;
        let Some(Surface::Terminal(t)) = self.find_tab(surface) else {
            return None;
        };
        let ws = self.workspaces.iter().find(|w| w.owns(surface))?;
        let title = Surface::Terminal(t.clone()).title(cx);
        let entry = self.activity.get(&surface);
        let asked = entry.and_then(|e| e.asked.clone());
        let who = entry.map(|e| e.who.clone());
        let blocked = entry.is_some_and(|e| e.state == State::Blocked);
        let header_button = |id: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(rgb(pal().muted))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(pal().hover)).text_color(rgb(pal().text)))
        };
        let header = div()
            .flex_none()
            .h(px(38.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(rgb(pal().tabbar_bg))
            .border_b_1()
            .border_color(rgb(pal().border))
            .children(
                ws.color
                    .map(|c| div().size(px(8.)).rounded_full().bg(rgb(c))),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(pal().text))
                    .child(ws.name(cx)),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(rgb(pal().muted))
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(if blocked {
                        rgb(crate::status::WARNING)
                    } else {
                        rgb(pal().muted)
                    })
                    .child(match (blocked, who, asked) {
                        (true, Some(w), Some(a)) => format!("{w} asks: {a}"),
                        (true, Some(w), None) => format!("{w} is waiting for you"),
                        (true, None, _) => "Waiting for you".into(),
                        _ => String::new(),
                    }),
            )
            .child(
                header_button("float-go")
                    .child("Go to tab")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.float = None;
                        this.open_surface(surface, window, cx);
                    })),
            )
            .child(
                header_button("float-close")
                    .child(icon("x").size(px(12.)).text_color(rgb(pal().muted)))
                    .on_click(cx.listener(|this, _, window, cx| this.close_float(window, cx))),
            );
        let footer = div()
            .flex_none()
            .px(px(12.))
            .py(px(5.))
            .text_size(px(11.))
            .text_color(rgb(pal().muted))
            .border_t_1()
            .border_color(rgb(pal().border))
            .child("Closes when it stops waiting  ·  ⌘W or click outside to close");
        let panel = div()
            .id("float-tab")
            .w(relative(0.84))
            .h(relative(0.84))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .overflow_hidden()
            .bg(rgb(pal().pane_bg))
            .border_1()
            .border_color(rgb(pal().border))
            .shadow_2xl()
            // Clicks inside don't reach the backdrop, which closes it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(div().flex_1().min_h_0().child(t))
            .child(footer);
        Some(
            div()
                .id("float-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(0x0000_0088))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_float(window, cx)),
                )
                .child(panel)
                .into_any_element(),
        )
    }
}

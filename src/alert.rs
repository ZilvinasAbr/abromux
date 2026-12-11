//! Confirmation sheets, as cmux shows them: a message, a "Don't ask again"
//! checkbox, and Cancel next to the action. A ticked box is kept in
//! `abromux_platform::prefs` under the sheet's key, and only when the user
//! confirms.
//!
//! The sheet is drawn by gpui, under the window's titlebar, by the
//! [`Layer`] each window's view sits in. Like a native sheet it's modal:
//! it takes the keyboard (↩ confirms, ⎋ cancels) and the mouse, and the
//! window's shortcuts wait until it's gone.

use crate::theme::*;
use futures::channel::oneshot;
use gpui::{prelude::*, *};

/// Where a sheet hangs from: just under the titlebar.
const TOP: f32 = crate::TITLEBAR_H;
const WIDTH: f32 = 280.;

pub struct Confirm<'a> {
    pub message: &'a str,
    pub info: &'a str,
    /// The action's button, e.g. "Close".
    pub button: &'a str,
    /// The "Don't ask again" checkbox's label; "" for no checkbox.
    pub suppress: &'a str,
    /// Prefs key that turns the sheet off; "" for a sheet that always asks.
    pub skip_key: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChoiceAnswer {
    Primary,
    Secondary,
    Cancel,
}

pub struct Choice<'a> {
    pub message: &'a str,
    pub info: &'a str,
    pub primary: &'a str,
    pub secondary: &'a str,
    pub cancel: &'a str,
    pub destructive_primary: bool,
}

enum Kind {
    Confirm {
        button: SharedString,
        suppress: SharedString,
        skip_key: String,
        ticked: bool,
        tx: Option<oneshot::Sender<bool>>,
    },
    Choose {
        primary: SharedString,
        secondary: SharedString,
        cancel: SharedString,
        destructive_primary: bool,
        tx: Option<oneshot::Sender<ChoiceAnswer>>,
    },
}

/// The sheet on screen, at most one in the app.
struct Open {
    window: AnyWindowHandle,
    message: SharedString,
    info: SharedString,
    kind: Kind,
    focus: FocusHandle,
    /// What had focus before, to give it back.
    restore: Option<FocusHandle>,
}

#[derive(Default)]
struct Sheets {
    open: Option<Open>,
    /// Windows with a [`Layer`], which can show a sheet.
    layered: Vec<AnyWindowHandle>,
}

impl Global for Sheets {}

/// Is a sheet up (in any window)? Pages show as bitmaps meanwhile, so the
/// sheet isn't hidden behind them.
pub fn is_open(cx: &App) -> bool {
    cx.try_global::<Sheets>().is_some_and(|s| s.open.is_some())
}

/// Ask on a sheet over `window` (or, if that window can't show one, over a
/// window that can). Resolves to true to go ahead, at once if the user
/// turned this sheet off. While another sheet is up the request is dropped
/// (the receiver errors).
pub fn confirm(window: &mut Window, cx: &mut App, c: Confirm) -> oneshot::Receiver<bool> {
    let (tx, rx) = oneshot::channel();
    if !c.skip_key.is_empty() && abromux_platform::prefs::bool(c.skip_key) {
        let _ = tx.send(true);
        return rx;
    }
    let msg = c.message.to_string();
    let info = c.info.to_string();
    let button = c.button.to_string();
    let suppress = c.suppress.to_string();
    let skip_key = c.skip_key.to_string();
    open_sheet(window, cx, move |target, restore, focus| Open {
        window: target,
        message: msg.into(),
        info: info.into(),
        kind: Kind::Confirm {
            button: button.into(),
            suppress: suppress.into(),
            skip_key,
            ticked: false,
            tx: Some(tx),
        },
        focus,
        restore,
    });
    rx
}

/// Present a 3-button modal choice sheet (`Primary`, `Secondary`, `Cancel`).
pub fn choose(window: &mut Window, cx: &mut App, c: Choice) -> oneshot::Receiver<ChoiceAnswer> {
    let (tx, rx) = oneshot::channel();
    let msg = c.message.to_string();
    let info = c.info.to_string();
    let primary = c.primary.to_string();
    let secondary = c.secondary.to_string();
    let cancel = c.cancel.to_string();
    let destructive_primary = c.destructive_primary;
    let opened = open_sheet(window, cx, move |target, restore, focus| Open {
        window: target,
        message: msg.into(),
        info: info.into(),
        kind: Kind::Choose {
            primary: primary.into(),
            secondary: secondary.into(),
            cancel: cancel.into(),
            destructive_primary,
            tx: Some(tx),
        },
        focus,
        restore,
    });
    let _ = opened;
    rx
}

fn open_sheet(
    window: &mut Window,
    cx: &mut App,
    build: impl FnOnce(AnyWindowHandle, Option<FocusHandle>, FocusHandle) -> Open + 'static,
) -> bool {
    let sheets = cx.default_global::<Sheets>();
    if sheets.open.is_some() {
        return false;
    }
    let here = window.window_handle();
    let target = if sheets.layered.contains(&here) {
        here
    } else if let Some(&w) = sheets.layered.first() {
        w
    } else {
        return false;
    };
    if target == here {
        let focus = cx.focus_handle();
        let restore = window.focused(cx);
        abromux_platform::window::focus_gpui(window);
        window.focus(&focus);
        cx.global_mut::<Sheets>().open = Some(build(target, restore, focus));
        window.refresh();
    } else {
        let _ = target.update(cx, |_, window, cx| {
            window.activate_window();
            let focus = cx.focus_handle();
            let restore = window.focused(cx);
            abromux_platform::window::focus_gpui(window);
            window.focus(&focus);
            cx.global_mut::<Sheets>().open = Some(build(target, restore, focus));
            window.refresh();
        });
    }
    true
}

/// Close the sheet with the user's answer.
fn answer_confirm(ok: bool, window: &mut Window, cx: &mut App) {
    let Some(mut open) = cx.global_mut::<Sheets>().open.take() else {
        return;
    };
    if let Kind::Confirm {
        ticked,
        skip_key,
        mut tx,
        ..
    } = open.kind
    {
        if ok && ticked && !skip_key.is_empty() {
            abromux_platform::prefs::set_bool(&skip_key, true);
        }
        if let Some(tx) = tx.take() {
            let _ = tx.send(ok);
        }
    }
    if let Some(restore) = open.restore.take() {
        window.focus(&restore);
    }
    window.refresh();
}

fn answer_choice(choice: ChoiceAnswer, window: &mut Window, cx: &mut App) {
    let Some(mut open) = cx.global_mut::<Sheets>().open.take() else {
        return;
    };
    if let Kind::Choose { mut tx, .. } = open.kind
        && let Some(tx) = tx.take()
    {
        let _ = tx.send(choice);
    }
    if let Some(restore) = open.restore.take() {
        window.focus(&restore);
    }
    window.refresh();
}

/// A window's content with room for a sheet over it: wrap each window's
/// view in one (inside gpui-component's `Root`). The sheet sits beside the
/// view rather than in it, so while it has the keyboard none of the view's
/// shortcuts can act.
pub struct Layer {
    view: AnyView,
}

impl Layer {
    pub fn new(view: impl Into<AnyView>, window: &mut Window, cx: &mut App) -> Self {
        cx.default_global::<Sheets>()
            .layered
            .push(window.window_handle());
        Self { view: view.into() }
    }
}

impl Render for Layer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let here = window.window_handle();
        let sheet = cx
            .try_global::<Sheets>()
            .and_then(|s| s.open.as_ref())
            .filter(|o| o.window == here)
            .map(render_sheet);
        div()
            .size_full()
            .relative()
            .child(self.view.clone())
            .children(sheet)
    }
}

fn render_sheet(open: &Open) -> AnyElement {
    let is_choose = matches!(open.kind, Kind::Choose { .. });
    let sheet_btn = |id: &'static str, label: SharedString, bg: Option<u32>, fg: Option<u32>| {
        div()
            .id(id)
            .flex_1()
            .flex()
            .justify_center()
            .py(px(6.))
            .px(px(10.))
            .rounded(px(6.))
            .text_size(px(12.5))
            .when_some(bg, |d, c| d.bg(rgb(c)))
            .when(bg.is_none(), |d| d.bg(rgba(pal().hover)))
            .when_some(fg, |d, c| d.text_color(rgb(c)))
            .cursor_pointer()
            .hover(|s| s.opacity(0.85))
            .active(|s| s.opacity(0.7))
            .child(label)
    };
    let footer = match &open.kind {
        Kind::Confirm {
            button,
            suppress,
            ticked,
            ..
        } => {
            let ticked = *ticked;
            let checkbox = (!suppress.is_empty()).then(|| {
                div()
                    .id("alert-suppress")
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .on_click(|_, window, cx| {
                        if let Some(Open {
                            kind: Kind::Confirm { ticked, .. },
                            ..
                        }) = cx.global_mut::<Sheets>().open.as_mut()
                        {
                            *ticked = !*ticked;
                        }
                        window.refresh();
                    })
                    .child(
                        div()
                            .size(px(14.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(3.))
                            .border_1()
                            .when(ticked, |d| {
                                d.bg(rgb(pal().accent))
                                    .border_color(rgb(pal().accent))
                                    .child(icon("check").size(px(10.)).text_color(rgb(0xffffff)))
                            })
                            .when(!ticked, |d| {
                                d.bg(rgb(pal().input_bg)).border_color(rgb(pal().border))
                            }),
                    )
                    .child(suppress.clone())
            });
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.))
                .children(checkbox)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .gap(px(8.))
                        .child(
                            sheet_btn("alert-cancel", "Cancel".into(), None, None)
                                .on_click(|_, window, cx| answer_confirm(false, window, cx)),
                        )
                        .child(
                            sheet_btn(
                                "alert-ok",
                                button.clone(),
                                Some(pal().accent),
                                Some(0xffffff),
                            )
                            .on_click(|_, window, cx| answer_confirm(true, window, cx)),
                        ),
                )
                .into_any_element()
        }
        Kind::Choose {
            primary,
            secondary,
            cancel,
            destructive_primary,
            ..
        } => {
            let primary_bg = if *destructive_primary {
                0xd94848
            } else {
                pal().accent
            };
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    sheet_btn("alert-primary", primary.clone(), Some(primary_bg), Some(0xffffff))
                        .on_click(|_, window, cx| {
                            answer_choice(ChoiceAnswer::Primary, window, cx)
                        }),
                )
                .child(
                    sheet_btn("alert-secondary", secondary.clone(), None, None).on_click(
                        |_, window, cx| answer_choice(ChoiceAnswer::Secondary, window, cx),
                    ),
                )
                .child(
                    sheet_btn("alert-cancel", cancel.clone(), None, None)
                        .on_click(|_, window, cx| answer_choice(ChoiceAnswer::Cancel, window, cx)),
                )
                .into_any_element()
        }
    };
    let card = div()
        .id("alert-sheet")
        .key_context("AlertSheet")
        .track_focus(&open.focus)
        .on_key_down(move |ev, window, cx| {
            let k = &ev.keystroke;
            let plain = !k.modifiers.modified();
            match k.key.as_str() {
                "enter" if plain => {
                    if is_choose {
                        answer_choice(ChoiceAnswer::Primary, window, cx);
                    } else {
                        answer_confirm(true, window, cx);
                    }
                }
                "escape" if plain => {
                    if is_choose {
                        answer_choice(ChoiceAnswer::Cancel, window, cx);
                    } else {
                        answer_confirm(false, window, cx);
                    }
                }
                "." if k.modifiers.platform && !k.modifiers.shift => {
                    if is_choose {
                        answer_choice(ChoiceAnswer::Cancel, window, cx);
                    } else {
                        answer_confirm(false, window, cx);
                    }
                }
                _ => return,
            }
            cx.stop_propagation();
        })
        .w(px(WIDTH))
        .p(px(16.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.))
        .rounded(px(10.))
        .bg(rgb(pal().tabbar_bg))
        .border_1()
        .border_color(rgb(pal().border))
        .shadow_lg()
        .text_size(px(12.))
        .text_color(rgb(pal().text))
        .child(
            img(std::sync::Arc::new(Image::from_bytes(
                ImageFormat::Png,
                crate::icon::png().to_vec(),
            )))
            .size(px(56.)),
        )
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::BOLD)
                .text_center()
                .child(open.message.clone()),
        )
        .when(!open.info.is_empty(), |d| {
            d.child(
                div()
                    .text_size(px(11.5))
                    .text_center()
                    .child(open.info.clone()),
            )
        })
        .child(footer);
    // The whole window takes the mouse, so nothing under the sheet can be
    // clicked while it's up.
    div()
        .id("alert-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .justify_center()
        .child(div().mt(px(TOP)).child(card))
        .into_any_element()
}

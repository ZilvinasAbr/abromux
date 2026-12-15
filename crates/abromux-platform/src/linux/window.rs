//! Window calls. Dragging needs gpui's own `start_window_move` on Wayland
//! (Phase 2); the debug snapshots' synthetic input is macOS-only.

use raw_window_handle::HasWindowHandle;
use std::process::Command;

pub type Error = &'static str;

const UNSUPPORTED: Error = "not supported on Linux";

pub fn begin_drag(_window: &impl HasWindowHandle) {}

pub fn focus_gpui(_window: &impl HasWindowHandle) {}

pub fn number(_window: &impl HasWindowHandle) -> Result<isize, Error> {
    Err(UNSUPPORTED)
}

/// A rectangle in global screen points, from the top left, y going down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A connected screen: all of it, and the part windows go in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub frame: Frame,
    pub visible: Frame,
}

/// Wayland doesn't let a window know or pick where it is (the compositor
/// places it), so there are none to place it by.
pub fn screens() -> Vec<Screen> {
    Vec::new()
}

pub fn frame(_window: &impl HasWindowHandle) -> Result<Option<Frame>, Error> {
    Err(UNSUPPORTED)
}

pub fn set_frame(_window: &impl HasWindowHandle, _to: Frame) -> Result<(), Error> {
    Err(UNSUPPORTED)
}

/// A synthetic mouse event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mouse {
    Down,
    Up,
    Move,
    Drag,
}

pub fn post_mouse(
    _window: &impl HasWindowHandle,
    _mouse: Mouse,
    _x: f64,
    _y: f64,
    _right: bool,
    _clicks: isize,
) -> Result<(), Error> {
    Err(UNSUPPORTED)
}

pub fn post_scroll(
    _window: &impl HasWindowHandle,
    _x: f64,
    _y: f64,
    _dy: f64,
) -> Result<(), Error> {
    Err(UNSUPPORTED)
}

/// Bring the app's window forward, as macOS does on a banner or menu-bar
/// click. Wayland
/// lets an app do that itself only with an activation token, which the
/// notification server has but notify-rust doesn't pass on (and gpui can't
/// take), so ask the compositor: Hyprland's and sway's IPC, by `app_id`.
/// Elsewhere the click still shows the terminal, behind other windows.
pub fn raise() {
    let pattern = format!("^{}$", crate::channel::app_id().replace('.', "\\."));
    let run = |cmd: &mut Command| {
        if let Err(e) = cmd.output() {
            eprintln!("abromux: raising the window: {e}");
        }
    };
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        // Hyprland 0.56 takes Lua for `hyprctl dispatch`; older ones take the
        // dispatcher and its argument. Both answer "ok" when they did it.
        let ok = |cmd: &mut Command| match cmd.output() {
            Ok(out) => out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "ok",
            Err(e) => {
                eprintln!("abromux: raising the window: {e}");
                false
            }
        };
        let window = format!("class:{pattern}");
        if !ok(Command::new("hyprctl").args(["dispatch", &hyprland_lua_focus(&window)])) {
            run(Command::new("hyprctl").args(["dispatch", "focuswindow", &window]));
        }
    } else if std::env::var_os("SWAYSOCK").is_some() {
        run(Command::new("swaymsg").arg(format!("[app_id=\"{pattern}\"] focus")));
    }
}

/// Fires when the display arrangement changes (Wayland doesn't expose screen
/// coordinates, so this stays pending).
pub fn watch_screens() -> futures::channel::mpsc::UnboundedReceiver<()> {
    let (tx, rx) = futures::channel::mpsc::unbounded();
    std::mem::forget(tx);
    rx
}

/// A trackpad pinch: fingers apart (`Out`) or together (`In`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pinch {
    Out,
    In,
}

/// Trackpad pinches; none on Linux yet, so this stays pending.
pub fn watch_pinches(
    _window: &impl HasWindowHandle,
) -> futures::channel::mpsc::UnboundedReceiver<Pinch> {
    let (tx, rx) = futures::channel::mpsc::unbounded();
    std::mem::forget(tx);
    rx
}

/// No haptic trackpads on Linux.
pub fn haptic_tick() {}

/// Hyprland's Lua dispatch that focuses the window `selector` matches. The
/// selector goes in a long string so its regex needs no escaping; a `]]` in
/// it, which no app id has, would end the string early.
fn hyprland_lua_focus(selector: &str) -> String {
    format!("hl.dsp.focus({{ window = [[{selector}]] }})")
}

#[cfg(test)]
mod tests {
    #[test]
    fn hyprland_lua_focus() {
        assert_eq!(
            super::hyprland_lua_focus(r"class:^dev\.abromux\.app$"),
            r"hl.dsp.focus({ window = [[class:^dev\.abromux\.app$]] })"
        );
    }
}

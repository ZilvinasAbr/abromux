//! The plugins built in (crates/, each behind a Cargo feature). Each adds a
//! kind of tab, `Surface::Plugin`; see crates/abromux-plugin.

pub use abromux_plugin::Plugin;
use gpui::{App, Global, WeakEntity, Window};

/// The app window's view, for what plugins ask of it.
struct Shell(WeakEntity<crate::AbroMux>);

impl Global for Shell {}

/// Answer plugins' requests (`abromux_plugin::Host`) with `view`.
pub fn set_host(view: WeakEntity<crate::AbroMux>, cx: &mut App) {
    cx.set_global(Shell(view));
    cx.set_global(abromux_plugin::Host {
        open_url,
        run_terminal,
        jira,
    });
    // Links gpui-component's markdown opens go to a tab, see catch_opened_urls.
    abromux_platform::browser_native::open_url_hook_install(abromux_plugin::caught_url);
}

/// A plugin's command in a terminal (a local diff's agents): deferred, as
/// `open_url` is, so the app's view is free to add the tab.
fn run_terminal(run: abromux_plugin::Run, window: &mut Window, cx: &mut App) {
    let Some(view) = cx.try_global::<Shell>().and_then(|s| s.0.upgrade()) else {
        return;
    };
    window.defer(cx, move |window, cx| {
        view.update(cx, |this, cx| {
            if let Err(e) = this.run_beside(run, window, cx) {
                eprintln!("abromux: a plugin's terminal: {e:#}");
            }
        });
    });
}

/// The Jira a plugin's ticket keys link to: the config's `jira.host`.
fn jira(cx: &App) -> Option<String> {
    cx.global::<crate::settings::Settings>()
        .jira
        .host
        .as_deref()
        .and_then(abromux_core::links::origin)
}

/// Plugin `id` is in use: one that declares an `enabled` setting (GitLab's
/// `gitlab.enabled`) can be turned off.
pub fn enabled(id: &str, cx: &App) -> bool {
    abromux_plugin::setting::bool_setting(id, "enabled", true, cx)
}

/// Plugin `id` claims links it recognizes (`gitlab.openLinks`): off leaves
/// them to the browser while the plugin's own tabs and commands stay on.
pub fn opens_links(id: &str, cx: &App) -> bool {
    enabled(id, cx) && abromux_plugin::setting::bool_setting(id, "openLinks", true, cx)
}

/// What's wrong with a plugin's section of `s`'s file, if anything.
pub fn check_sections(s: &crate::settings::Settings) -> Result<(), String> {
    for p in all() {
        if let (Some(page), Some(section)) = (p.settings, s.plugin_section(p.id)) {
            page().check(p.id, section)?;
        }
    }
    Ok(())
}

/// Hand each plugin its section of `s`'s file, with its defaults filled
/// in (`abromux_plugin::setting::section`).
pub fn set_sections(s: &crate::settings::Settings, cx: &mut App) {
    let sections = all()
        .iter()
        .filter_map(|p| {
            let section = s.plugin_section(p.id)?;
            Some((p.id.to_string(), (p.settings?)().filled(section)))
        })
        .collect();
    cx.set_global(abromux_plugin::setting::Sections(sections));
}

/// The plugin that shows `url` itself, if one that's in use and configured
/// to open links does.
pub fn claiming(url: &str, cx: &App) -> Option<&'static Plugin> {
    all().iter().find(|p| opens_links(p.id, cx) && (p.claims)(url))
}

/// A plugin's link: in a new tab next to the plugin's, in its pane, as a
/// browser page's new-tab link does (a tab this workspace has for it
/// already, if there is one).
fn open_url(url: &str, window: &mut Window, cx: &mut App) {
    let view = cx.try_global::<Shell>().and_then(|s| s.0.upgrade());
    let Some(view) = view else {
        cx.open_url(url);
        return;
    };
    let url = url.to_string();
    // Deferred: the plugin's tab is being updated now, and the app's view
    // must be free to add a tab.
    window.defer(cx, move |window, cx| {
        view.update(cx, |this, cx| {
            match this.ws().focused_surface().map(|s| s.entity_id()) {
                Some(id) if url.starts_with("http://") || url.starts_with("https://") => {
                    this.open_tab_beside(id, &url, true, window, cx)
                }
                // A file or other scheme: as a terminal's ⌘-click opens it.
                Some(id) => this.open_link(id, crate::link::Target::Url(url), window, cx),
                None => cx.open_url(&url),
            }
        });
    });
}

pub fn all() -> &'static [Plugin] {
    &[
        #[cfg(feature = "gitlab")]
        abromux_gitlab::PLUGIN,
    ]
}

pub fn find(id: &str) -> Option<&'static Plugin> {
    all().iter().find(|p| p.id == id)
}

/// A plugin's asset (`Plugin::assets`), by path.
pub fn asset(path: &str) -> Option<&'static [u8]> {
    all()
        .iter()
        .flat_map(|p| p.assets)
        .find_map(|(p, bytes)| (*p == path).then_some(*bytes))
}

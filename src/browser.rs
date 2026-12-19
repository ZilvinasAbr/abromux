//! A browser pane: address bar, toolbar and find bar over a page
//! (`abromux_browser::backend`: WKWebView on macOS).

use crate::{
    actions::{Find, FindNext, FindPrevious, Reload, UseSelectionForFind},
    browser_find,
    browser_history::{self, Entry},
    claude_chat::{self, Chat},
    downloads::{self, Downloads},
    find_bar::{FindBar, Step},
    markdown,
    settings::Settings,
    theme::*,
    vscode,
};
pub use abromux_browser::backend::watch_clicks;
use abromux_browser::backend::{self, Answer, PageBackend, PageEvent, PageOptions, Pixels};
use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
};
use gpui::{prelude::*, *};
use gpui_component::input::{self, Input, InputEvent, InputState};
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    f32::consts::PI,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, SystemTime},
};

actions!(
    browser,
    [
        Back,
        Forward,
        ToggleDevTools,
        ShowConsole,
        SuggestNext,
        SuggestPrev,
        DismissSuggestions,
        RemoveSuggestion,
        ZoomIn,
        ZoomOut,
        ActualSize,
        ToggleDownloads
    ]
);

/// Key context of the address bar, for its bindings in main.rs.
pub const OMNIBAR: &str = "Omnibar";
const MAX_SUGGESTIONS: usize = 8;
/// Console messages, errors and requests kept per pane, each.
const LOG_CAP: usize = 1000;
/// How long a popover waits for the page's bitmap before it hides the page
/// anyway.
const COVER_WAIT: Duration = Duration::from_millis(150);

/// Page zoom steps for ⌘= / ⌘-, Safari's.
const ZOOM_LEVELS: [f64; 11] = [0.5, 0.75, 0.85, 1.0, 1.15, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

/// The zoom step after `zoom` going in or out, or `zoom` at either end.
pub(crate) fn zoom_step(zoom: f64, zoom_in: bool) -> f64 {
    const EPS: f64 = 0.001;
    if zoom_in {
        ZOOM_LEVELS.iter().copied().find(|&z| z > zoom + EPS)
    } else {
        ZOOM_LEVELS.iter().rev().copied().find(|&z| z < zoom - EPS)
    }
    .unwrap_or(zoom)
}

/// A toolbar button, indexing `BrowserView::nav_presses`.
#[derive(Clone, Copy, PartialEq)]
enum Nav {
    Back,
    Forward,
    Reload,
}

pub enum BrowserEvent {
    TitleChanged,
    Focused,
    /// ⌘- or middle-click on a link (`focus`: ⇧ held), or a page asking for a
    /// new window (`focus` always); `focus` switches to the new tab.
    OpenTab {
        url: String,
        focus: bool,
    },
    /// A Claude tab's state or something to notify about.
    Chat(claude_chat::Notice),
    /// Open a new browser tab beside this one, optionally focusing its address bar.
    NewTab {
        focus_address: bool,
    },
    /// Close this browser tab.
    CloseTab,
    /// Cycle to the next (`1`) or previous (`-1`) tab in the pane.
    CycleTab(isize),
}

enum WebMsg {
    Title(String),
    /// A Claude tab's page asking something (`window.ipc.postMessage`).
    ChatIpc(String),
    /// Files dropped on a Claude tab.
    ChatDrop(Vec<PathBuf>),
    /// A page load started, or `finished`.
    Url {
        url: String,
        finished: bool,
    },
    /// A find script's result, or the page selection for ⌘E.
    Find(String),
    Selection(String),
    OpenTab {
        url: String,
        focus: bool,
    },
    DownloadStarted {
        url: String,
        path: PathBuf,
    },
    DownloadDone {
        url: String,
        ok: bool,
    },
    /// The page's bitmap for cover `generation`.
    Cover {
        generation: u64,
        pixels: Option<Pixels>,
    },
    /// A Markdown tab's `mailto:` link: the system's.
    External(String),
    /// A Vimium command from the page script (`browser_vimium.js`).
    Vimium(VimiumAction),
}

#[derive(Debug, serde::Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
enum VimiumAction {
    Back,
    Forward,
    Reload,
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    DuplicateTab,
    FocusAddress,
    NewTabFocusAddress,
    Find,
    FindNext,
    FindPrev,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Copy {
        text: String,
    },
    OpenClipboard {
        #[serde(default, rename = "newTab")]
        new_tab: bool,
    },
}

/// A `{openTab, focus}` or `{vimium: ...}` message from the page scripts.
fn ipc_request(body: &str) -> Option<WebMsg> {
    if let Ok(v) = serde_json::from_str::<Value>(body)
        && let Some(vim) = v.get("vimium")
        && let Ok(action) = serde_json::from_value::<VimiumAction>(vim.clone())
    {
        return Some(WebMsg::Vimium(action));
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Msg {
        open_tab: String,
        #[serde(default)]
        focus: bool,
    }
    let Msg {
        open_tab: url,
        focus,
    } = serde_json::from_str(body).ok()?;
    (url.starts_with("http://") || url.starts_with("https://"))
        .then_some(WebMsg::OpenTab { url, focus })
}

/// What the page has logged, for `browser console`, `errors` and `network`.
/// Each entry is the page script's JSON plus the frame it came from.
#[derive(Default)]
pub struct PageLog {
    pub console: VecDeque<Value>,
    pub errors: VecDeque<Value>,
    pub network: VecDeque<Value>,
}

impl PageLog {
    fn push(&mut self, mut item: Value, frame: Option<&str>) {
        let list = match item["type"].as_str() {
            Some("console") => &mut self.console,
            Some("error") => &mut self.errors,
            Some("network") => &mut self.network,
            _ => return,
        };
        if let Some(f) = frame {
            item["frame"] = Value::String(f.to_string());
        }
        if list.len() >= LOG_CAP {
            list.pop_front();
        }
        list.push_back(item);
    }
}

/// The page under a popover: native views draw above gpui, so the page
/// hides and a bitmap of it stands in while something overlaps it.
enum Cover {
    None,
    /// Waiting for the bitmap; the page still shows (`hidden`: no longer).
    Pending {
        generation: u64,
        hidden: bool,
    },
    /// The bitmap, or None if WebKit had none to give.
    Shown(Option<Arc<RenderImage>>),
}

/// Page script for ⌘-click / middle-click on links.
const LINKS_SCRIPT: &str = include_str!("browser_links.js");
/// Vimium keyboard navigation & link hints script.
const VIMIUM_SCRIPT: &str = include_str!("browser_vimium.js");
/// The page script in every frame (`PageOptions::frame_script`).
const PAGE_SCRIPT: &str = include_str!("browser_page.js");
/// The page side of the passkey bridge (`PageOptions::webauthn_script`).
const WEBAUTHN_SCRIPT: &str = include_str!("webauthn.js");

pub struct BrowserView {
    page: Rc<dyn PageBackend>,
    address: Entity<InputState>,
    pub title: String,
    pub url: String,
    /// Set by `rename-tab`; shown instead of the page title.
    pub custom_title: Option<String>,
    focus: FocusHandle,
    shown: bool,
    tx: mpsc::UnboundedSender<WebMsg>,
    /// The ⌘F bar.
    find: FindBar,
    /// Presses per toolbar button; each new one replays its animation.
    /// Reload's counts swaps between its reload and stop icons instead.
    nav_presses: [usize; 3],
    /// WKWebView's `isLoading`, while `watch_loading` polls it.
    loading: bool,
    polling: bool,
    /// History matching the address bar's text, best first, while it's
    /// being edited. The page hides while there are any, since it draws
    /// above gpui.
    suggestions: Vec<Entry>,
    /// The highlighted suggestion; None leaves Return to the typed text.
    selected: Option<usize>,
    /// Whether the native webview is on screen: `shown` and no suggestions.
    native_shown: bool,
    /// The title the loading page set, for its history entry.
    load_title: Option<String>,
    /// WKWebView's `pageZoom`, 1.0 at actual size.
    zoom: f64,
    /// Something overlaps the page (a popover, the palette, a menu).
    covered: bool,
    cover: Cover,
    cover_generation: u64,
    /// Bitmaps to free from the GPU at the next render.
    stale_covers: Vec<Arc<RenderImage>>,
    pub log: PageLog,
    /// The frame `browser frame` picked (its page script's token) and its
    /// URL; None for the page itself.
    pub frame: Option<(String, String)>,
    /// `browser frame`'s questions to iframes, by nonce, waiting for their token.
    frame_asks: HashMap<String, oneshot::Sender<String>>,
    downloads: Entity<Downloads>,
    downloads_open: bool,
    /// When a click outside closed the list, so the same click on the
    /// button doesn't open it again.
    downloads_closed_at: Option<std::time::Instant>,
    /// A Markdown tab (src/markdown.rs): it shows local files only, and
    /// follows the shown one as it changes.
    pub markdown: bool,
    /// The file it last looked at and when that changed.
    md_seen: Option<(PathBuf, Option<SystemTime>)>,
    /// A Claude tab (src/claude_chat.rs): the page is its chat, and this
    /// runs `claude` for it.
    pub chat: Option<Chat>,
    chat_lines: Option<mpsc::UnboundedSender<(u64, claude_chat::Line)>>,
    /// Its entity id, which a phone's copy of a Claude tab is tapped by.
    stream_id: u64,
    /// A VS Code tab (src/vscode.rs): what it opens. It saves as its
    /// `abromux-vscode://` address, not the server's page.
    pub vscode: Option<vscode::Target>,
}

impl EventEmitter<BrowserEvent> for BrowserView {}

impl Focusable for BrowserView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BrowserView {
    pub fn new(url: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, mut rx) = mpsc::unbounded::<WebMsg>();
        let is_markdown = markdown::is_markdown_url(url);
        let chat_at = claude_chat::parse(url);
        let tx_nav = tx.clone();
        // Only Markdown tabs can load the scheme, and they load nothing else:
        // web links open as browser tabs beside them.
        let (protocol, navigation) = if is_markdown {
            let serve: backend::Protocol = Box::new(markdown::respond);
            let decide: backend::Navigation = Box::new(move |url: String| {
                if markdown::is_markdown_url(&url) || url.starts_with("about:") {
                    return true;
                }
                let msg = if url.starts_with("http://") || url.starts_with("https://") {
                    WebMsg::OpenTab { url, focus: true }
                } else if url.starts_with("mailto:") {
                    WebMsg::External(url)
                } else {
                    return false;
                };
                let _ = tx_nav.unbounded_send(msg);
                false
            });
            (Some((markdown::SCHEME, serve)), Some(decide))
        } else if chat_at.is_some() {
            // A Claude tab stays on its page; links in it open as tabs.
            let serve: backend::Protocol = Box::new(claude_chat::respond);
            let decide: backend::Navigation = Box::new(move |url: String| {
                if claude_chat::is_chat_url(&url) || url.starts_with("about:") {
                    return true;
                }
                if url.starts_with("http://") || url.starts_with("https://") {
                    let _ = tx_nav.unbounded_send(WebMsg::OpenTab { url, focus: true });
                }
                false
            });
            (Some((claude_chat::SCHEME, serve)), Some(decide))
        } else {
            (None, None)
        };
        let is_chat = chat_at.is_some();
        let vscode_at = vscode::parse(url);
        let vimium = !is_chat
            && vscode_at.is_none()
            && cx
                .try_global::<Settings>()
                .is_some_and(|s| s.browser.vimium);
        let init_scripts = if vscode_at.is_some() {
            // VS Code handles its own links and keys.
            vec![vscode::PAGE_SCRIPT]
        } else if vimium {
            vec![LINKS_SCRIPT, VIMIUM_SCRIPT]
        } else {
            vec![LINKS_SCRIPT]
        };
        // A VS Code tab shows how its server is getting on until it's up.
        let first_url = if vscode_at.is_some() {
            let title = if vscode::installed() {
                "Starting VS Code…"
            } else {
                "Downloading VS Code…"
            };
            vscode::status_page(title, "", crate::theme::is_dark())
        } else {
            url.to_string()
        };
        let (page_tx, mut page_rx) = mpsc::unbounded::<PageEvent>();
        let page: Rc<dyn PageBackend> = backend::new_page(
            PageOptions {
                url: first_url,
                blank_bg: pal().pane_bg,
                init_scripts,
                frame_script: PAGE_SCRIPT,
                webauthn_script: WEBAUTHN_SCRIPT,
                protocol,
                navigation,
                // A Claude tab takes dropped files itself (WebKit won't tell
                // a page where a dropped file is).
                file_drops: is_chat,
                page_keys_first: vscode_at.as_ref().map(|_| vscode::APP_KEYS),
            },
            page_tx,
            window,
            cx,
        )
        .into();
        let tx_page = tx.clone();
        cx.spawn(async move |this, cx| {
            while let Some(ev) = page_rx.next().await {
                let msg = match ev {
                    PageEvent::Title(t) => WebMsg::Title(t),
                    PageEvent::Url { url, finished } => WebMsg::Url { url, finished },
                    PageEvent::DownloadStarted { url, path } => {
                        WebMsg::DownloadStarted { url, path }
                    }
                    PageEvent::DownloadDone { url, ok } => WebMsg::DownloadDone { url, ok },
                    PageEvent::Ipc(body) if is_chat => WebMsg::ChatIpc(body),
                    PageEvent::FilesDropped(paths) => WebMsg::ChatDrop(paths),
                    // A window VS Code opens on its server (Open Folder…)
                    // is another VS Code tab.
                    PageEvent::NewTab(url) => WebMsg::OpenTab {
                        url: vscode::tab_url_for_server_page(&url).unwrap_or(url),
                        focus: true,
                    },
                    PageEvent::Ipc(body) => match ipc_request(&body) {
                        Some(msg) => msg,
                        None => continue,
                    },
                    // The page script's messages, from any frame.
                    PageEvent::FrameMessage(json) => {
                        let Ok(msg) = serde_json::from_str::<Value>(&json) else {
                            continue;
                        };
                        if this
                            .update(cx, |this, cx| this.page_message(msg, cx))
                            .is_err()
                        {
                            break;
                        }
                        continue;
                    }
                };
                if tx_page.unbounded_send(msg).is_err() {
                    break;
                }
            }
        })
        .detach();

        let address = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search or enter URL")
                .default_value(url.to_string())
        });
        cx.subscribe_in(
            &address,
            window,
            |this, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => {
                    let text = input.read(cx).value().trim().to_string();
                    let picked = this.selected.and_then(|i| this.suggestions.get(i));
                    let url = match picked {
                        Some(e) => e.url.clone(),
                        None if text.is_empty() => return,
                        None => normalize_url(&text),
                    };
                    let picked = picked.is_some();
                    // A search isn't a URL the user would type again.
                    if picked || !is_search(&url) {
                        browser_history::typed(&url);
                    }
                    if picked {
                        this.address
                            .update(cx, |a, cx| a.set_value(url.clone(), window, cx));
                    }
                    this.set_suggestions(vec![], cx);
                    this.navigate(&url, cx);
                    this.focus_page(window, cx);
                }
                InputEvent::Change => {
                    if input.read(cx).focus_handle(cx).is_focused(window) {
                        this.update_suggestions(cx);
                    }
                }
                InputEvent::Focus => cx.emit(BrowserEvent::Focused),
                InputEvent::Blur => this.set_suggestions(vec![], cx),
            },
        )
        .detach();

        cx.spawn_in(window, async move |this, cx| {
            while let Some(msg) = rx.next().await {
                let ok = this.update_in(cx, |this, window, cx| {
                    match msg {
                        WebMsg::ChatIpc(body) => {
                            this.chat_ipc(&body, cx);
                            return;
                        }
                        WebMsg::ChatDrop(paths) => {
                            if let Some(chat) = &mut this.chat {
                                chat.dropped(&paths);
                                this.flush_chat(cx);
                            }
                            return;
                        }
                        WebMsg::Title(t) => {
                            if !this.markdown && this.chat.is_none() && this.vscode.is_none() {
                                browser_history::retitle(&this.url, &t);
                            }
                            this.load_title = Some(t.clone());
                            this.title = t;
                        }
                        // A Claude tab's URL is its folder and session, kept here.
                        WebMsg::Url { .. } if this.chat.is_some() => {
                            this.watch_loading(cx);
                            return;
                        }
                        WebMsg::Url { url: u, finished } => {
                            let u = if u.starts_with("about:blank") {
                                String::new()
                            } else {
                                u
                            };
                            // A VS Code tab follows the folder it moved to;
                            // its pages (on a port of this run) aren't history.
                            if let Some(t) = &mut this.vscode {
                                if let Some(moved) = vscode::tab_url_for_server_page(&u)
                                    .and_then(|t| vscode::parse(&t))
                                {
                                    *t = moved;
                                }
                            } else if finished && !this.markdown {
                                browser_history::visit(&u, this.load_title.as_deref());
                            } else {
                                this.load_title = None;
                            }
                            this.url = u.clone();
                            this.watch_loading(cx);
                            this.address.update(cx, |a, cx| a.set_value(u, window, cx));
                            // A new document has no highlights; search it afresh.
                            this.run_find(cx);
                        }
                        WebMsg::Find(json) => {
                            this.find.count = browser_find::parse_count(&json).unwrap_or_default();
                        }
                        WebMsg::Selection(json) => {
                            let text: String = serde_json::from_str(&json).unwrap_or_default();
                            let text = text
                                .lines()
                                .map(str::trim)
                                .find(|l| !l.is_empty())
                                .unwrap_or_default()
                                .to_string();
                            if !text.is_empty() {
                                this.open_find(window, cx);
                                if let Some(input) = &this.find.input {
                                    input.update(cx, |i, cx| i.set_value(text, window, cx));
                                }
                                this.run_find(cx);
                            }
                        }
                        WebMsg::OpenTab { url, focus } => {
                            cx.emit(BrowserEvent::OpenTab { url, focus });
                            return;
                        }
                        WebMsg::DownloadStarted { url, path } => {
                            this.downloads.update(cx, |d, cx| d.started(url, path, cx));
                            return;
                        }
                        WebMsg::DownloadDone { url, ok } => {
                            this.downloads.update(cx, |d, cx| d.finished(&url, ok, cx));
                            return;
                        }
                        WebMsg::Cover { generation, pixels } => {
                            this.cover_arrived(generation, pixels, cx);
                            return;
                        }
                        WebMsg::External(url) => {
                            cx.open_url(&url);
                            return;
                        }
                        WebMsg::Vimium(action) => {
                            this.handle_vimium(action, window, cx);
                            return;
                        }
                    }
                    cx.emit(BrowserEvent::TitleChanged);
                    cx.notify();
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();

        let downloads = downloads::entity(cx);
        cx.observe(&downloads, |_, _, cx| cx.notify()).detach();
        if is_markdown {
            Self::follow_markdown(cx);
        }
        let stream_id = cx.entity_id().as_u64();
        cx.on_release(move |_, _| crate::stream::closed(stream_id))
            .detach();
        let (chat, chat_lines) = match chat_at {
            Some((cwd, mut start)) => {
                if start.mode.is_none() {
                    start.mode = Some(crate::settings::claude_default_mode(cx).into());
                }
                let lines = Self::follow_chat(&cwd, start.session.as_deref(), cx);
                let chat =
                    Chat::new(cwd, start).with_config_dir(crate::settings::claude_config_dir(cx));
                (Some(chat), Some(lines))
            }
            None => (None, None),
        };

        Self {
            page,
            address,
            title: String::new(),
            url: url.into(),
            custom_title: None,
            focus: cx.focus_handle(),
            shown: true,
            tx,
            find: FindBar::default(),
            nav_presses: [0; 3],
            loading: false,
            polling: false,
            suggestions: vec![],
            selected: None,
            native_shown: true,
            load_title: None,
            zoom: 1.0,
            covered: false,
            cover: Cover::None,
            cover_generation: 0,
            stale_covers: vec![],
            log: PageLog::default(),
            frame: None,
            frame_asks: HashMap::new(),
            downloads,
            downloads_open: false,
            downloads_closed_at: None,
            markdown: is_markdown,
            md_seen: None,
            chat,
            chat_lines,
            stream_id,
            vscode: vscode_at,
        }
        .start_vscode(cx)
    }

    /// A VS Code tab's server: installed and started off the main thread
    /// (the status page says how far), then the tab logs in with the run's
    /// cookie and loads VS Code on its folder.
    fn start_vscode(self, cx: &mut Context<Self>) -> Self {
        let Some(target) = self.vscode.clone() else {
            return self;
        };
        enum Launch {
            Progress(u64),
            Ready(u16, String),
            Failed(String),
        }
        let (tx, mut rx) = mpsc::unbounded::<Launch>();
        std::thread::spawn(move || {
            let p = tx.clone();
            let r = vscode::ensure_running(move |n| {
                let _ = p.unbounded_send(Launch::Progress(n));
            });
            let _ = tx.unbounded_send(match r {
                Ok((port, token)) => Launch::Ready(port, token),
                Err(e) => Launch::Failed(e),
            });
        });
        cx.spawn(async move |this, cx| {
            while let Some(msg) = rx.next().await {
                match msg {
                    Launch::Progress(n) => {
                        let js = vscode::status_update_js(
                            "Downloading VS Code…",
                            &format!("code-server {} · {} MB", vscode::VERSION, n / 1_000_000),
                        );
                        let _ = this.update(cx, |this, cx| this.page.run(&js, cx));
                    }
                    Launch::Ready(port, token) => {
                        let Ok(set) = this.update(cx, |this, _| {
                            this.page.set_cookies(&vscode::cookie_json(&token))
                        }) else {
                            break;
                        };
                        let _ = set.await;
                        let url = vscode::server_url(port, &target);
                        let _ = this.update(cx, |this, cx| this.navigate(&url, cx));
                        break;
                    }
                    Launch::Failed(e) => {
                        let js = vscode::status_update_js("Couldn't start VS Code", &e);
                        let _ = this.update(cx, |this, cx| this.page.run(&js, cx));
                        break;
                    }
                }
            }
        })
        .detach();
        self
    }

    /// A Claude tab's plumbing: the transcript of a resumed session, read
    /// off the main thread, and the lines its `claude` prints.
    fn follow_chat(
        cwd: &std::path::Path,
        session: Option<&str>,
        cx: &mut Context<Self>,
    ) -> mpsc::UnboundedSender<(u64, claude_chat::Line)> {
        if let Some(session) = session {
            Self::load_chat_history(cwd, session, cx);
        }
        let (tx, mut rx) = mpsc::unbounded::<(u64, claude_chat::Line)>();
        cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                // Everything already waiting goes to the page in one batch.
                let mut batch = vec![first];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                    if batch.len() >= 256 {
                        break;
                    }
                }
                let alive = this.update(cx, |this, cx| {
                    let Some(chat) = &mut this.chat else { return };
                    let mut notices = vec![];
                    let mut moved = false;
                    for (generation, line) in batch {
                        moved |= chat.line(generation, line, &mut notices);
                    }
                    if moved {
                        this.url = chat.url();
                    }
                    this.flush_chat(cx);
                    for n in notices {
                        cx.emit(BrowserEvent::Chat(n));
                    }
                    cx.emit(BrowserEvent::TitleChanged);
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
        tx
    }

    /// Show conversation `session`'s transcript, read off the main thread.
    fn load_chat_history(cwd: &std::path::Path, session: &str, cx: &mut Context<Self>) {
        let (cwd, session) = (cwd.to_path_buf(), session.to_string());
        let config = crate::settings::claude_config_dir(cx);
        cx.spawn(async move |this, cx| {
            let want = session.clone();
            let events = cx
                .background_executor()
                .spawn(async move { Chat::load_history(&cwd, config.as_deref(), &session) })
                .await;
            let _ = this.update(cx, |this, cx| {
                // Unless the tab moved on to another conversation meanwhile.
                if let Some(chat) = &mut this.chat
                    && chat.session.as_deref() == Some(want.as_str())
                {
                    chat.set_history(events);
                    this.flush_chat(cx);
                    cx.emit(BrowserEvent::TitleChanged);
                }
            });
        })
        .detach();
    }

    /// Send `text` in this Claude tab, as if typed (`abromux claude --prompt`).
    pub fn chat_send(&mut self, text: &str, cx: &mut Context<Self>) {
        let body = serde_json::json!({"chat": "send", "text": text, "images": []}).to_string();
        self.chat_ipc(&body, cx);
    }

    /// A message from a Claude tab's page.
    fn chat_ipc(&mut self, body: &str, cx: &mut Context<Self>) {
        let Ok(msg) = serde_json::from_str::<Value>(body) else {
            return;
        };
        let (Some(chat), Some(lines)) = (&mut self.chat, &self.chat_lines) else {
            return;
        };
        let mut notices = vec![];
        let action = chat.page_message(&msg, lines, &mut notices);
        match action {
            Some(claude_chat::PageAction::UrlChanged) => self.url = chat.url(),
            Some(claude_chat::PageAction::Resume) => {
                self.url = chat.url();
                if let Some(session) = chat.session.clone() {
                    let cwd = chat.cwd.clone();
                    Self::load_chat_history(&cwd, &session, cx);
                }
            }
            Some(claude_chat::PageAction::OpenUrl(url)) => {
                cx.emit(BrowserEvent::OpenTab { url, focus: true })
            }
            None => {}
        }
        self.flush_chat(cx);
        for n in notices {
            cx.emit(BrowserEvent::Chat(n));
        }
        cx.emit(BrowserEvent::TitleChanged);
    }

    fn flush_chat(&mut self, cx: &App) {
        if let Some(batch) = self.chat.as_mut().and_then(Chat::take_batch) {
            crate::stream::events(self.stream_id, &batch);
            self.page.run(&Chat::script(&batch), cx);
        }
    }

    /// For a phone's copy of this Claude tab's page (`surface.stream`): the
    /// conversation so far. `None` if this isn't a Claude tab.
    pub fn chat_mirror(&mut self) -> Option<Vec<Value>> {
        self.chat.as_mut().map(Chat::mirror_start)
    }

    /// A message from a phone's copy of the page, as this page would post
    /// it (`surface.chat`). False if this isn't a Claude tab.
    pub fn chat_message(&mut self, body: &str, cx: &mut Context<Self>) -> bool {
        if self.chat.is_none() {
            return false;
        }
        self.chat_ipc(body, cx);
        true
    }

    /// The key its `surface.stream` taps go by (stream.rs).
    pub fn stream_id(&self) -> u64 {
        self.stream_id
    }

    /// A Markdown tab's live reload: while it's on screen, check the shown
    /// file twice a second and put its new content in place when it changes
    /// (without a reload, so the scroll position stays).
    fn follow_markdown(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let alive = this.update(cx, |this, cx| {
                    if !this.shown {
                        return;
                    }
                    let Some(path) = markdown::path_of(&this.url) else {
                        return;
                    };
                    let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                    match &this.md_seen {
                        // A page just navigated to is already current.
                        Some((seen, _)) if *seen != path => {}
                        Some((_, seen)) if *seen != mtime => {
                            if markdown::is_markdown(&path) {
                                this.script(&markdown::reload_script(&path), cx);
                            } else {
                                this.reload(cx);
                            }
                        }
                        Some(_) => return,
                        None => {}
                    }
                    this.md_seen = Some((path, mtime));
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// A message from the page script (browser_page.js) in any frame.
    fn page_message(&mut self, msg: Value, _cx: &mut Context<Self>) {
        let main = msg["main"].as_bool().unwrap_or(true);
        let frame = if main { None } else { msg["frameUrl"].as_str() };
        match msg["kind"].as_str() {
            Some("hello") => {
                // A new document in the page drops its frames, the picked one too.
                if main {
                    self.frame = None;
                    self.frame_asks.clear();
                    self.page.hover("");
                }
            }
            Some("answer") => {
                if let (Some(nonce), Some(token)) = (msg["nonce"].as_str(), msg["token"].as_str())
                    && let Some(tx) = self.frame_asks.remove(nonce)
                {
                    let _ = tx.send(token.to_string());
                }
            }
            Some("events") => {
                if let Some(items) = msg["items"].as_array() {
                    for item in items {
                        self.log.push(item.clone(), frame);
                    }
                }
            }
            Some("hover") => {
                let url = msg["url"].as_str().unwrap_or("");
                self.page.hover(url);
            }
            _ => {}
        }
    }

    fn handle_vimium(
        &mut self,
        action: VimiumAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            VimiumAction::Back => self.nav(Nav::Back, cx),
            VimiumAction::Forward => self.nav(Nav::Forward, cx),
            VimiumAction::Reload => self.nav(Nav::Reload, cx),
            VimiumAction::NewTab => cx.emit(BrowserEvent::NewTab {
                focus_address: false,
            }),
            VimiumAction::NewTabFocusAddress => cx.emit(BrowserEvent::NewTab {
                focus_address: true,
            }),
            VimiumAction::CloseTab => cx.emit(BrowserEvent::CloseTab),
            VimiumAction::NextTab => cx.emit(BrowserEvent::CycleTab(1)),
            VimiumAction::PrevTab => cx.emit(BrowserEvent::CycleTab(-1)),
            VimiumAction::DuplicateTab => {
                if !self.url.is_empty() && !self.markdown && self.chat.is_none() {
                    cx.emit(BrowserEvent::OpenTab {
                        url: self.url.clone(),
                        focus: true,
                    });
                }
            }
            VimiumAction::FocusAddress => {
                if !self.markdown && self.chat.is_none() {
                    self.page.unfocus(cx);
                    let address = self.address.clone();
                    address.update(cx, |a, cx| a.focus(window, cx));
                }
            }
            VimiumAction::Find => self.open_find(window, cx),
            VimiumAction::FindNext => self.find_step(Step::Down, cx),
            VimiumAction::FindPrev => self.find_step(Step::Up, cx),
            VimiumAction::ZoomIn => self.set_zoom(zoom_step(self.zoom, true), cx),
            VimiumAction::ZoomOut => self.set_zoom(zoom_step(self.zoom, false), cx),
            VimiumAction::ZoomReset => self.set_zoom(1.0, cx),
            VimiumAction::Copy { text } => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            VimiumAction::OpenClipboard { new_tab } => {
                let Some(text) = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                else {
                    return;
                };
                let url = normalize_url(&text);
                if new_tab {
                    cx.emit(BrowserEvent::OpenTab { url, focus: true });
                } else {
                    self.navigate(&url, cx);
                }
            }
        }
    }

    pub fn navigate(&mut self, url: &str, cx: &mut Context<Self>) {
        self.url = url.into();
        self.page.load_url(url, cx);
        self.watch_loading(cx);
    }

    pub fn focus_address(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        // Markdown, Claude and VS Code tabs have no address bar.
        if this.read(cx).markdown || this.read(cx).chat.is_some() || this.read(cx).vscode.is_some()
        {
            this.read(cx).page.focus(cx);
            this.update(cx, |this, cx| this.page_focused(window, cx));
            return;
        }
        let this = this.read(cx);
        // Take native focus back from the page so typing reaches the address bar.
        this.page.unfocus(cx);
        let address = this.address.clone();
        address.update(cx, |a, cx| a.focus(window, cx));
    }

    /// Give the page keyboard focus, natively and in gpui.
    fn focus_page(&self, window: &mut Window, cx: &mut App) {
        self.page.focus(cx);
        self.page_focused(window, cx);
    }

    /// Follow the page taking native focus: move gpui focus off the address
    /// bar (or it keeps taking ⌘A/⌘C/⌘V) and drop its selection, which the
    /// input otherwise keeps showing.
    pub fn page_focused(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus);
        self.address.update(cx, |a, cx| a.unselect(window, cx));
    }

    /// Whether the page holds native keyboard focus (the window's first
    /// responder is the WKWebView or a view inside it).
    pub fn page_has_focus(&self, _cx: &App) -> bool {
        self.page.has_focus()
    }

    /// Native views float above gpui content, so hidden panes must be hidden
    /// explicitly.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.set_visibility(shown, false, cx);
    }

    /// Whether the pane is on screen, and whether something of the app's
    /// (a popover, the palette, a menu) overlaps it. A covered page shows
    /// as a bitmap of itself, which gpui can draw things over.
    pub fn set_visibility(&mut self, shown: bool, covered: bool, cx: &mut Context<Self>) {
        if (self.shown, self.covered) != (shown, covered) {
            self.shown = shown;
            self.covered = covered;
            self.sync_native(cx);
        }
    }

    fn sync_native(&mut self, cx: &mut Context<Self>) {
        let covered =
            self.shown && (self.covered || !self.suggestions.is_empty() || self.downloads_open);
        let native = if !covered {
            if let Cover::Shown(Some(img)) = std::mem::replace(&mut self.cover, Cover::None) {
                self.stale_covers.push(img);
            }
            self.cover = Cover::None;
            self.shown
        } else {
            match self.cover {
                Cover::Shown(_) => false,
                Cover::Pending { hidden, .. } => !hidden,
                Cover::None => {
                    self.take_cover(cx);
                    true
                }
            }
        };
        if self.native_shown != native {
            self.native_shown = native;
            if !native {
                self.page.hover("");
            }
            self.page.set_shown(native, cx);
        }
        cx.notify();
    }

    /// Snapshot the page to stand in for it. The page stays until the bitmap
    /// comes (or `COVER_WAIT` passes), so there's no blank frame.
    fn take_cover(&mut self, cx: &mut Context<Self>) {
        self.cover_generation += 1;
        let generation = self.cover_generation;
        self.cover = Cover::Pending {
            generation,
            hidden: false,
        };
        let rx = self.page.bitmap();
        let tx = self.tx.clone();
        cx.foreground_executor()
            .spawn(async move {
                let pixels = rx.await.ok().flatten();
                let _ = tx.unbounded_send(WebMsg::Cover { generation, pixels });
            })
            .detach();
        cx.spawn(async move |this, cx| {
            Timer::after(COVER_WAIT).await;
            let _ = this.update(cx, |this, cx| {
                if let Cover::Pending {
                    generation: g,
                    hidden,
                } = &mut this.cover
                    && *g == generation
                {
                    *hidden = true;
                    this.sync_native_shown(false, cx);
                }
            });
        })
        .detach();
    }

    fn sync_native_shown(&mut self, native: bool, cx: &mut Context<Self>) {
        if self.native_shown != native {
            self.native_shown = native;
            self.page.set_shown(native, cx);
            cx.notify();
        }
    }

    fn cover_arrived(&mut self, generation: u64, pixels: Option<Pixels>, cx: &mut Context<Self>) {
        let Cover::Pending { generation: g, .. } = self.cover else {
            return;
        };
        if g != generation {
            return;
        }
        let img = pixels.and_then(|(bgra, w, h)| {
            let buf = image::RgbaImage::from_raw(w, h, bgra)?;
            Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
        });
        self.cover = Cover::Shown(img);
        self.sync_native_shown(false, cx);
    }

    fn set_suggestions(&mut self, suggestions: Vec<Entry>, cx: &mut Context<Self>) {
        if suggestions.is_empty() && self.suggestions.is_empty() {
            return;
        }
        self.suggestions = suggestions;
        self.selected = None;
        self.sync_native(cx);
        cx.notify();
    }

    /// Suggest history for the address bar's text, unless it's the page's
    /// own URL (as when a load sets it).
    fn update_suggestions(&mut self, cx: &mut Context<Self>) {
        let text = self.address.read(cx).value().trim().to_string();
        let list = if text.is_empty() || text == self.url {
            vec![]
        } else {
            browser_history::suggest(&text, MAX_SUGGESTIONS)
        };
        self.set_suggestions(list, cx);
    }

    /// Down/Up in the address bar. Down opens the list if it's closed (the
    /// most typed and recent URLs, for the page's own URL or no text); Up
    /// past the first goes back to the typed text.
    fn move_suggestion(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.suggestions.is_empty() {
            if down {
                let text = self.address.read(cx).value().trim().to_string();
                let query = if text == self.url { "" } else { text.as_str() };
                self.set_suggestions(browser_history::suggest(query, MAX_SUGGESTIONS), cx);
            }
            return;
        }
        let last = self.suggestions.len() - 1;
        self.selected = match (self.selected, down) {
            (None, true) => Some(0),
            (Some(i), true) => Some((i + 1).min(last)),
            (Some(0) | None, false) => None,
            (Some(i), false) => Some(i - 1),
        };
        cx.notify();
    }

    /// Esc in the address bar closes the suggestions, or else puts back
    /// the page's URL and returns focus to the page.
    fn dismiss_suggestions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.suggestions.is_empty() {
            self.set_suggestions(vec![], cx);
        } else {
            let url = self.url.clone();
            self.address
                .update(cx, |a, cx| a.set_value(url, window, cx));
            self.focus_page(window, cx);
        }
    }

    /// Shift-Backspace on a highlighted suggestion deletes it from history.
    fn remove_suggestion(&mut self, cx: &mut Context<Self>) {
        let Some(i) = self.selected else {
            cx.propagate();
            return;
        };
        let e = self.suggestions.remove(i);
        browser_history::remove(&e.url);
        self.selected = if self.suggestions.is_empty() {
            None
        } else {
            Some(i.min(self.suggestions.len() - 1))
        };
        self.sync_native(cx);
        cx.notify();
    }

    /// Go to suggestion `i` (clicked).
    fn open_suggestion(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.suggestions.get(i) else {
            return;
        };
        let url = e.url.clone();
        browser_history::typed(&url);
        self.address
            .update(cx, |a, cx| a.set_value(url.clone(), window, cx));
        self.set_suggestions(vec![], cx);
        self.navigate(&url, cx);
        self.focus_page(window, cx);
    }

    fn render_suggestions(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.suggestions.is_empty() {
            return None;
        }
        let rows: Vec<_> = self
            .suggestions
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let selected = self.selected == Some(i);
                let shown_url = e
                    .url
                    .strip_prefix("https://")
                    .unwrap_or(&e.url)
                    .trim_end_matches('/')
                    .to_string();
                let title = e.title.clone().filter(|t| !t.is_empty());
                div()
                    .id(("suggestion", i))
                    .mx(px(6.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(tint(0x1a)))
                    .when(!selected, |d| d.hover(|s| s.bg(rgba(pal().hover))))
                    // On mouse down, before the address bar loses focus and
                    // closes the list.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_suggestion(i, window, cx);
                        }),
                    )
                    .child(icon("globe").flex_none().text_color(rgb(pal().muted)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_baseline()
                            .gap(px(8.))
                            .children(title.map(|t| {
                                div()
                                    .flex_shrink()
                                    .min_w(px(80.))
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(rgb(pal().text))
                                    .child(t)
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(rgb(pal().muted))
                                    .child(shown_url),
                            ),
                    )
            })
            .collect();
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .py(px(6.))
                .flex()
                .flex_col()
                .gap(px(1.))
                .bg(rgb(pal().tabbar_bg))
                .border_b_1()
                .border_color(rgb(pal().border))
                .children(rows),
        )
    }

    pub fn script(&self, js: &str, cx: &App) {
        self.page.run(js, cx);
    }

    pub fn reload(&self, cx: &App) {
        self.page.reload(cx);
    }

    /// The page's back/forward list, as text for the session file.
    pub fn history_state(&self, _cx: &App) -> Option<String> {
        if self.chat.is_some() {
            return None;
        }
        self.page.history_state()
    }

    /// Bring back a back/forward list from [`history_state`](Self::history_state),
    /// which also loads its current page. False if `state` isn't one, or
    /// the page didn't take it.
    pub fn restore_history(&mut self, state: &str, cx: &mut Context<Self>) -> bool {
        let ok = self.page.restore_history(state);
        if ok {
            self.watch_loading(cx);
        }
        ok
    }

    pub fn zoom(&self) -> f64 {
        self.zoom
    }

    /// Set the page zoom (⌘= / ⌘- / ⌘0), kept between the first and last step.
    pub fn set_zoom(&mut self, zoom: f64, cx: &mut Context<Self>) {
        let zoom = zoom.clamp(ZOOM_LEVELS[0], ZOOM_LEVELS[ZOOM_LEVELS.len() - 1]);
        self.zoom = zoom;
        self.page.set_zoom(zoom);
        cx.notify();
    }

    fn stop(&self, _cx: &App) {
        self.page.stop();
    }

    /// The page, for what the pane doesn't wrap (cookies over the socket).
    pub(crate) fn page(&self) -> Rc<dyn PageBackend> {
        self.page.clone()
    }

    /// Follow WKWebView's `isLoading` for the reload button's stop icon.
    /// wry's load events miss failed loads and fire only once the server
    /// answers, so this polls from anything that may start a load until a
    /// second passes with none.
    pub fn watch_loading(&mut self, cx: &mut Context<Self>) {
        if self.polling {
            return;
        }
        self.polling = true;
        cx.spawn(async move |this, cx| {
            let mut idle = 0;
            loop {
                let polling = this.update(cx, |this, cx| {
                    let loading = this.page.is_loading();
                    if loading != this.loading {
                        this.loading = loading;
                        this.nav_presses[Nav::Reload as usize] += 1;
                        cx.notify();
                    }
                    idle = if loading { 0 } else { idle + 1 };
                    this.polling = idle < 20;
                    this.polling
                });
                if !polling.unwrap_or(false) {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
        })
        .detach();
    }

    /// Run a toolbar button's command (or its shortcut's) and animate the button.
    fn nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        match nav {
            Nav::Back => self.script("history.back()", cx),
            Nav::Forward => self.script("history.forward()", cx),
            Nav::Reload => self.reload(cx),
        }
        if nav != Nav::Reload {
            self.nav_presses[nav as usize] += 1;
        }
        self.watch_loading(cx);
        cx.notify();
    }

    /// ⌥⌘I opens WebKit's inspector, ⌥⌘C its console.
    fn show_inspector(&self, console: bool, _cx: &App) {
        self.page.show_inspector(console);
    }

    /// Run a find script and send its count back to the main thread.
    fn find_script(&self, js: &str, cx: &App) {
        let tx = self.tx.clone();
        let rx = self.page.eval(js, cx);
        cx.foreground_executor()
            .spawn(async move {
                if let Ok(Ok(json)) = rx.await {
                    let _ = tx.unbounded_send(WebMsg::Find(json));
                }
            })
            .detach();
    }

    /// ⌘F: show the find bar (or focus it) with its last search.
    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = match &self.find.input {
            Some(input) => input.clone(),
            None => {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in page"));
                cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| match ev {
                    InputEvent::Change => this.run_find(cx),
                    // Return steps down, to the next match, like ⌘G.
                    InputEvent::PressEnter { .. } => this.find_step(Step::Down, cx),
                    InputEvent::Focus => cx.emit(BrowserEvent::Focused),
                    _ => {}
                })
                .detach();
                self.find.input = Some(input.clone());
                input
            }
        };
        if !self.find.open {
            self.find.open = true;
            self.run_find(cx);
        }
        // Take native focus back from the page so typing reaches the field.
        self.page.unfocus(cx);
        input.update(cx, |i, cx| i.focus(window, cx));
        // Runs once the input has focus, so retyping replaces the old search.
        window.dispatch_action(Box::new(input::SelectAll), cx);
        cx.notify();
    }

    /// Search the page for the find bar's text, if the bar is open.
    fn run_find(&mut self, cx: &mut Context<Self>) {
        if !self.find.open {
            return;
        }
        let needle = self
            .find
            .input
            .as_ref()
            .map(|i| i.read(cx).value().to_string())
            .unwrap_or_default();
        if needle.is_empty() {
            self.find.count = (0, None);
            self.find_script(&browser_find::clear(), cx);
        } else {
            self.find_script(&browser_find::search(&needle), cx);
        }
        cx.notify();
    }

    /// ⌘G / ⇧⌘G (Return / ⇧Return in the bar): the next or previous match.
    fn find_step(&mut self, step: Step, cx: &mut Context<Self>) {
        if self.find.open {
            self.find_script(&browser_find::step(step == Step::Down), cx);
        }
    }

    /// ⌘E: search for the page's selected text.
    fn find_selection(&mut self, cx: &mut Context<Self>) {
        let tx = self.tx.clone();
        let rx = self.page.eval(browser_find::SELECTION, cx);
        cx.foreground_executor()
            .spawn(async move {
                if let Ok(Ok(json)) = rx.await {
                    let _ = tx.unbounded_send(WebMsg::Selection(json));
                }
            })
            .detach();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.close();
        self.find_script(&browser_find::clear(), cx);
        self.focus_page(window, cx);
        cx.notify();
    }

    /// The find bar, as a strip above the page.
    fn render_find_bar(&self, input: Entity<InputState>, cx: &mut Context<Self>) -> Stateful<Div> {
        self.find
            .render(
                &input,
                Self::find_step,
                |this, window, cx| this.close_find(window, cx),
                cx,
            )
            .flex_none()
            .border_b_1()
            .border_color(rgb(pal().border))
    }

    /// Run `js` in the page; answers with its JSON-encoded result.
    pub fn eval(&self, js: &str, cx: &App) -> oneshot::Receiver<Answer> {
        self.page.eval(js, cx)
    }

    /// Run `js` where automation commands act: in the frame `browser frame`
    /// picked, else in the page. Err if that frame is gone; canceled if the
    /// page dropped the script.
    pub fn eval_target(&self, js: &str, cx: &App) -> oneshot::Receiver<Answer> {
        match &self.frame {
            Some((token, _)) => self.page.eval_in_frame(token, js),
            None => self.page.eval(js, cx),
        }
    }

    /// Wait for the iframe asked with `nonce` to answer with its token.
    pub fn ask_frame(&mut self, nonce: String) -> oneshot::Receiver<String> {
        let (tx, rx) = oneshot::channel();
        self.frame_asks.insert(nonce, tx);
        rx
    }

    /// Point automation commands at a frame (its token and URL), or back at
    /// the page.
    pub fn set_frame(&mut self, frame: Option<(String, String)>, _cx: &App) -> bool {
        if let Some((token, _)) = &frame
            && !self.page.frame_known(token)
        {
            return false;
        }
        self.frame = frame;
        true
    }

    /// Save a PNG of the page as shown to `path`.
    pub fn screenshot(
        &self,
        path: std::path::PathBuf,
        cx: &App,
    ) -> oneshot::Receiver<anyhow::Result<serde_json::Value>> {
        let (tx, rx) = oneshot::channel();
        let png = self.page.png();
        cx.foreground_executor()
            .spawn(async move {
                let Ok(png) = png.await else { return };
                let out = png
                    .ok_or_else(|| {
                        anyhow::anyhow!("WebKit couldn't snapshot the page (is it on screen?)")
                    })
                    .and_then(|png| {
                        std::fs::write(&path, &png)
                            .map_err(|e| anyhow::anyhow!("can't write {}: {e}", path.display()))?;
                        Ok(serde_json::json!({ "path": path, "bytes": png.len() }))
                    });
                let _ = tx.send(out);
            })
            .detach();
        rx
    }

    /// A toolbar button. Back and forward nudge their chevron that way and
    /// back; reload turns into stop while the page loads, as in cmux, and
    /// the new icon grows in.
    fn render_nav(&self, nav: Nav, cx: &mut Context<Self>) -> Stateful<Div> {
        let (id, name) = match nav {
            Nav::Back => ("back", "chevron-left"),
            Nav::Forward => ("fwd", "chevron-right"),
            Nav::Reload if self.loading => ("reload", "x"),
            Nav::Reload => ("reload", "rotate-cw"),
        };
        let icon = icon(name).text_color(rgb(pal().muted));
        let presses = self.nav_presses[nav as usize];
        // Nothing plays before the first press.
        let icon = if presses == 0 {
            icon.into_any_element()
        } else {
            let animation = match nav {
                Nav::Reload => {
                    Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint())
                }
                _ => Animation::new(Duration::from_millis(250)),
            };
            icon.with_animation((id, presses), animation, move |icon, t| {
                let nudge = 3. * (PI * t).sin();
                match nav {
                    Nav::Back => icon
                        .with_transformation(Transformation::translate(point(px(-nudge), px(0.)))),
                    Nav::Forward => icon
                        .with_transformation(Transformation::translate(point(px(nudge), px(0.)))),
                    Nav::Reload => {
                        let scale = 0.5 + 0.5 * t;
                        icon.opacity(t)
                            .with_transformation(Transformation::scale(size(scale, scale)))
                    }
                }
            })
            .into_any_element()
        };
        button_frame(id)
            .size(px(24.))
            .child(icon)
            .on_click(cx.listener(move |this, _, _, cx| {
                if nav == Nav::Reload && this.loading {
                    this.stop(cx);
                } else {
                    this.nav(nav, cx);
                }
            }))
    }
}

impl BrowserView {
    /// Open the downloads list (⌥⌘L, the toolbar button), taking keyboard
    /// focus from the page so Esc closes it.
    fn open_downloads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.downloads.read(cx).list.is_empty() {
            return;
        }
        self.page.unfocus(cx);
        window.focus(&self.focus);
        self.set_downloads_open(true, cx);
    }

    pub fn set_downloads_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.downloads_open != open {
            self.downloads_open = open;
            if !open {
                self.downloads_closed_at = Some(std::time::Instant::now());
            }
            self.sync_native(cx);
        }
    }

    /// The toolbar's downloads button, once there are any: a bar under the
    /// arrow shows running ones' progress, and it bounces when one starts.
    fn render_downloads_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.downloads.read(cx);
        if d.list.is_empty() {
            return None;
        }
        let running: Vec<_> = d
            .list
            .iter()
            .filter(|d| d.state == downloads::State::Running)
            .collect();
        let fraction = (!running.is_empty()).then(|| {
            let (written, total) = running.iter().fold((0u64, 0u64), |(w, t), d| {
                (w + d.written, t + d.total.unwrap_or(0))
            });
            if total > 0 {
                (written as f32 / total as f32).clamp(0.05, 1.)
            } else {
                0.3
            }
        });
        let starts = d.starts;
        let tint = if fraction.is_some() || self.downloads_open {
            pal().accent_bright
        } else {
            pal().muted
        };
        let arrow = icon("download").text_color(rgb(tint)).with_animation(
            ("download-bounce", starts),
            Animation::new(Duration::from_millis(450)),
            |icon, t| {
                let lift = 4. * (PI * t).sin();
                icon.with_transformation(Transformation::translate(point(px(0.), px(-lift))))
            },
        );
        Some(
            button_frame("downloads")
                .size(px(24.))
                .relative()
                .when(self.downloads_open, |b| b.bg(rgba(pal().hover)))
                .child(arrow)
                .children(fraction.map(|f| {
                    div()
                        .absolute()
                        .bottom(px(2.))
                        .left(px(5.))
                        .w(px(14.))
                        .h(px(2.))
                        .rounded(px(1.))
                        .bg(crate::theme::tint(0x26))
                        .child(
                            div()
                                .h_full()
                                .w(relative(f))
                                .rounded(px(1.))
                                .bg(rgb(pal().accent_bright)),
                        )
                }))
                .on_click(cx.listener(|this, _, window, cx| {
                    let just_closed = this
                        .downloads_closed_at
                        .is_some_and(|t| t.elapsed() < Duration::from_millis(300));
                    if !this.downloads_open && !just_closed {
                        this.open_downloads(window, cx);
                    }
                }))
                .into_any_element(),
        )
    }

    /// The downloads list, under the toolbar at the right.
    fn render_downloads(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let list = self.downloads.read(cx).list.clone();
        let rows: Vec<_> = list
            .iter()
            .rev()
            .map(|d| {
                let id = d.id;
                let status = match d.state {
                    downloads::State::Running => match d.total {
                        Some(t) => {
                            format!("{} of {}", downloads::size(d.written), downloads::size(t))
                        }
                        None => format!("{} so far", downloads::size(d.written)),
                    },
                    downloads::State::Done => downloads::size(d.written),
                    downloads::State::Failed => "Failed".into(),
                    downloads::State::Canceled => "Canceled".into(),
                };
                let running = d.state == downloads::State::Running;
                let done = d.state == downloads::State::Done;
                let path = d.path.clone();
                let reveal = path.clone();
                div()
                    .id(("download", id as usize))
                    .mx(px(6.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(done, |r| {
                        r.cursor_pointer().hover(|s| s.bg(rgba(pal().hover)))
                    })
                    .on_click(move |_, _, _| {
                        if done {
                            let _ = abromux_platform::opener::open(&path);
                        }
                    })
                    .child(icon("download").flex_none().text_color(rgb(pal().muted)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(rgb(pal().text))
                                    .child(d.name()),
                            )
                            .children(d.fraction().filter(|_| running).map(|f| {
                                div().h(px(3.)).rounded(px(2.)).bg(tint(0x1a)).child(
                                    div()
                                        .h_full()
                                        .w(relative(f))
                                        .rounded(px(2.))
                                        .bg(rgb(pal().accent_bright)),
                                )
                            }))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(pal().muted))
                                    .child(status),
                            ),
                    )
                    .when(running, |r| {
                        r.child(icon_button(("download-cancel", id as usize), "x").on_click(
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.downloads.update(cx, |d, cx| d.cancel(id, cx));
                            }),
                        ))
                    })
                    .when(done, |r| {
                        r.child(
                            icon_button(("download-reveal", id as usize), "search").on_click(
                                move |_, _, cx| {
                                    cx.stop_propagation();
                                    let _ = abromux_platform::opener::reveal(&reveal);
                                },
                            ),
                        )
                    })
            })
            .collect();
        let finished = list.iter().any(|d| d.state != downloads::State::Running);
        div()
            .id("downloads-list")
            .absolute()
            .top(px(4.))
            .right(px(8.))
            .w(px(340.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .py(px(6.))
            .flex()
            .flex_col()
            .gap(px(1.))
            .rounded(px(8.))
            .bg(rgb(pal().menu_bg))
            .border_1()
            .border_color(rgb(pal().menu_border))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.set_downloads_open(false, cx)))
            .child(
                div()
                    .px(px(14.))
                    .pb(px(4.))
                    .flex()
                    .items_center()
                    .text_size(px(11.))
                    .text_color(rgb(pal().muted))
                    .child(div().flex_1().child("Downloads"))
                    .when(finished, |h| {
                        h.child(
                            div()
                                .id("downloads-clear")
                                .cursor_pointer()
                                .hover(|s| s.text_color(rgb(pal().text)))
                                .child("Clear")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.downloads.update(cx, |d, cx| d.clear(cx));
                                    if this.downloads.read(cx).list.is_empty() {
                                        this.set_downloads_open(false, cx);
                                    }
                                })),
                        )
                    }),
            )
            .children(rows)
    }
}

impl Render for BrowserView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for img in self.stale_covers.drain(..) {
            let _ = window.drop_image(img);
        }
        let cover = match &self.cover {
            Cover::Shown(img) => Some(img.clone()),
            Cover::Pending { hidden: true, .. } => Some(None),
            _ => None,
        }
        .map(|img| {
            div()
                .absolute()
                .inset_0()
                .bg(rgb(pal().pane_bg))
                .children(img.map(|img| gpui::img(img).size_full()))
        });
        let downloads_button = self.render_downloads_button(cx);
        let downloads = self.downloads_open.then(|| self.render_downloads(cx));
        let address = if let Some(path) = self
            .markdown
            .then(|| markdown::path_of(&self.url))
            .flatten()
        {
            // A Markdown tab shows the file it's on instead of an address bar.
            div()
                .flex_1()
                .min_w_0()
                .h(px(24.))
                .mx_1()
                .px_2()
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(12.))
                .text_color(rgb(pal().muted))
                .child(icon("markdown").size(px(13.)).text_color(rgb(pal().muted)))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(crate::paths::tilde(&path.to_string_lossy())),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .h(px(24.))
                .mx_1()
                .px_2()
                .flex()
                .items_center()
                .rounded(px(6.))
                .bg(rgb(pal().input_bg))
                .text_size(px(12.))
                .key_context(OMNIBAR)
                .on_action(
                    cx.listener(|this, _: &SuggestNext, _, cx| this.move_suggestion(true, cx)),
                )
                .on_action(
                    cx.listener(|this, _: &SuggestPrev, _, cx| this.move_suggestion(false, cx)),
                )
                .on_action(cx.listener(|this, _: &DismissSuggestions, window, cx| {
                    this.dismiss_suggestions(window, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &RemoveSuggestion, _, cx| this.remove_suggestion(cx)),
                )
                .child(
                    Input::new(&self.address)
                        .appearance(false)
                        .text_size(px(12.)),
                )
                .into_any_element()
        };
        let downloads_button = if self.markdown {
            None
        } else {
            downloads_button
        };
        let find_bar = self
            .find
            .shown()
            .map(|input| self.render_find_bar(input, cx));
        div()
            .key_context("Browser")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Back, _, cx| this.nav(Nav::Back, cx)))
            .on_action(cx.listener(|this, _: &Forward, _, cx| this.nav(Nav::Forward, cx)))
            .on_action(cx.listener(|this, _: &Reload, _, cx| this.nav(Nav::Reload, cx)))
            .on_action(
                cx.listener(|this, _: &ToggleDevTools, _, cx| this.show_inspector(false, cx)),
            )
            .on_action(cx.listener(|this, _: &ShowConsole, _, cx| this.show_inspector(true, cx)))
            .on_action(
                cx.listener(|this, _: &ZoomIn, _, cx| {
                    this.set_zoom(zoom_step(this.zoom, true), cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                this.set_zoom(zoom_step(this.zoom, false), cx)
            }))
            .on_action(cx.listener(|this, _: &ActualSize, _, cx| this.set_zoom(1.0, cx)))
            .on_action(cx.listener(|this, _: &ToggleDownloads, window, cx| {
                if this.downloads_open {
                    this.set_downloads_open(false, cx);
                } else {
                    this.open_downloads(window, cx);
                }
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if this.downloads_open && ev.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.set_downloads_open(false, cx);
                    this.focus_page(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &FindNext, _, cx| this.find_step(Step::Down, cx)))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.find_step(Step::Up, cx)))
            .on_action(cx.listener(|this, _: &UseSelectionForFind, _, cx| this.find_selection(cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(pal().pane_bg))
            // A Claude or VS Code tab is all page: no toolbar.
            .when(self.chat.is_none() && self.vscode.is_none(), |d| {
                d.child(
                    div()
                        .h(px(34.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .border_b_1()
                        .border_color(rgb(pal().border))
                        .child(self.render_nav(Nav::Back, cx))
                        .child(self.render_nav(Nav::Forward, cx))
                        .child(self.render_nav(Nav::Reload, cx))
                        .child(address)
                        .children(downloads_button),
                )
            })
            .children(find_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(self.page.element())
                    .children(cover)
                    .children(self.render_suggestions(cx))
                    .children(downloads),
            )
    }
}

/// Context menus open now: pages under them show as bitmaps, so the menus
/// aren't hidden behind them.
static MENUS_OPEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn menus_open() -> bool {
    MENUS_OPEN.load(std::sync::atomic::Ordering::Relaxed) > 0
}

/// Count a context menu as open until it's dismissed (or dropped). Call it
/// from the menu's builder.
pub fn track_menu(window: &mut Window, cx: &mut Context<gpui_component::menu::PopupMenu>) {
    use std::{cell::Cell, rc::Rc, sync::atomic::Ordering};
    MENUS_OPEN.fetch_add(1, Ordering::Relaxed);
    let done = Rc::new(Cell::new(false));
    let close = {
        let done = done.clone();
        move || {
            if !done.replace(true) {
                MENUS_OPEN.fetch_sub(1, Ordering::Relaxed);
            }
        }
    };
    let on_dismiss = close.clone();
    cx.subscribe_in(
        &cx.entity(),
        window,
        move |_, _, _: &DismissEvent, window, _| {
            on_dismiss();
            window.refresh();
        },
    )
    .detach();
    cx.on_release(move |_, _| close()).detach();
    window.refresh();
}

const SEARCH: &str = "https://www.google.com/search?q=";

/// Whether `url` is a search `normalize_url` made.
fn is_search(url: &str) -> bool {
    url.starts_with(SEARCH)
}

pub fn normalize_url(text: &str) -> String {
    if text.contains("://") || text.starts_with("about:") {
        text.into()
    } else if text.contains('.') && !text.contains(' ') || text.starts_with("localhost") {
        format!("https://{text}").replace("https://localhost", "http://localhost")
    } else {
        let q: String = text
            .bytes()
            .map(|b| match b {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                    (b as char).to_string()
                }
                b' ' => "+".into(),
                _ => format!("%{b:02X}"),
            })
            .collect();
        format!("{SEARCH}{q}")
    }
}

#[cfg(test)]
mod tests {
    use super::{VimiumAction, WebMsg, ipc_request, zoom_step};

    #[test]
    fn zoom_steps_through_levels_and_stops_at_the_ends() {
        assert_eq!(zoom_step(1.0, true), 1.15);
        assert_eq!(zoom_step(1.0, false), 0.85);
        assert_eq!(zoom_step(3.0, true), 3.0);
        assert_eq!(zoom_step(0.5, false), 0.5);
        // A zoom between steps (restored from elsewhere) goes to the next one.
        assert_eq!(zoom_step(1.1, true), 1.15);
        assert_eq!(zoom_step(1.1, false), 1.0);
    }

    #[test]
    fn ipc_request_parses_open_tab_and_vimium_actions() {
        assert!(matches!(
            ipc_request(r#"{"openTab":"https://example.com","focus":true}"#),
            Some(WebMsg::OpenTab { url, focus: true }) if url == "https://example.com"
        ));
        assert!(matches!(
            ipc_request(r#"{"vimium":{"action":"back"}}"#),
            Some(WebMsg::Vimium(VimiumAction::Back))
        ));
        assert!(matches!(
            ipc_request(r#"{"vimium":{"action":"copy","text":"https://a.test"}}"#),
            Some(WebMsg::Vimium(VimiumAction::Copy { text })) if text == "https://a.test"
        ));
        assert!(matches!(
            ipc_request(r#"{"vimium":{"action":"openClipboard","newTab":true}}"#),
            Some(WebMsg::Vimium(VimiumAction::OpenClipboard { new_tab: true }))
        ));
        assert!(ipc_request(r#"{"vimium":{"action":"unknown"}}"#).is_none());
    }
}

//! Workspace folders in the app: New Workspace Folder… (⇧⌘I), Clean Up and
//! Delete Workspace Folder… (⇧⌘X), the `folder.*` socket methods and
//! `abromux folder …`. The files-and-git part is `abromux_core::folder`,
//! shared with `abromux-server`.

use crate::{AbroMux, channel, settings::Settings};
use abromux_core::folder;
use futures::channel::oneshot;
use gpui::{Context, Window};
use gpui_component::{WindowExt, notification::Notification};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// Where folders go: `$ABROMUX_WORKSPACES_DIR`, else
/// `app.workspaceFoldersDirectory`, else `~/.abromux/ws` (per channel).
pub fn root(s: &Settings) -> PathBuf {
    folder::root(
        s.app.workspace_folders_directory.as_deref(),
        channel::workspaces_dir(),
    )
}

/// Where the user's own copy of a folder template goes:
/// `<config dir>/workspace/<file>`.
pub fn template_path(file: &str) -> PathBuf {
    crate::settings::path()
        .with_file_name("workspace")
        .join(file)
}

/// The user's own copy of a folder template, if it has text.
fn own(file: &str) -> Option<String> {
    std::fs::read_to_string(template_path(file))
        .ok()
        .filter(|t| !t.trim().is_empty())
}

/// Whether the user has their own copy of `file`.
pub fn is_own_template(file: &str) -> bool {
    own(file).is_some()
}

/// The built-in text of a folder template.
fn built_in(file: &str) -> &'static str {
    match file {
        "cleanup.md" => folder::CLEANUP_MD,
        _ => folder::AGENTS_MD,
    }
}

/// The user's own copy of `file`, made from the built-in text if there's
/// none yet, to open in an editor.
pub fn own_template(file: &str) -> Result<PathBuf, String> {
    let path = template_path(file);
    if !is_own_template(file) {
        let err = |e: std::io::Error| format!("{}: {e}", path.display());
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        std::fs::write(&path, built_in(file)).map_err(err)?;
    }
    Ok(path)
}

/// Go back to the built-in `file`: the user's copy is kept beside it as
/// `<file>.bak`, in case they want it back.
pub fn reset_template(file: &str) -> Result<(), String> {
    let path = template_path(file);
    if !path.exists() {
        return Ok(());
    }
    let bak = path.with_file_name(format!("{file}.bak"));
    std::fs::rename(&path, &bak).map_err(|e| format!("{}: {e}", path.display()))
}

/// The AGENTS.md a new folder gets.
pub fn agents_md() -> String {
    own("AGENTS.md").unwrap_or_else(|| folder::AGENTS_MD.into())
}

/// The cleanup agent's instructions.
pub fn cleanup_md() -> String {
    own("cleanup.md").unwrap_or_else(|| folder::CLEANUP_MD.into())
}

/// `name` with runs of whitespace made one space, trimmed.
fn tidy(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl AbroMux {
    /// A workspace with a new folder of its own, named `name` (empty: a
    /// made-up name its agent may replace). `{workspace, folder}`.
    pub(crate) fn new_folder_workspace(
        &mut self,
        name: &str,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<Value> {
        let typed = tidy(name);
        let named = !typed.is_empty();
        let name = if named { typed } else { folder::random_name() };
        let dir = folder::create(&root(cx.global::<Settings>()), &name, &agents_md())
            .map_err(anyhow::Error::msg)?;
        let ws = self.call_now(
            "workspace.create",
            &json!({
                "name": name,
                "folder": dir.to_string_lossy(),
                // A made-up name is a stand-in: its agent names it.
                "provisional": !named,
                "focus": focus,
                // Compose stacks started there are the workspace's, for cleanup.
                "env": { "COMPOSE_PROJECT_NAME": folder::tag(&dir) },
            }),
            window,
            cx,
        )?;
        Ok(json!({ "workspace": ws["ref"], "folder": dir.to_string_lossy() }))
    }

    /// ⇧⌘I: ask for a name in the palette. The answer (`{"answer": text}`)
    /// comes on the receiver; dropped unanswered, it was cancelled.
    pub(crate) fn ask_folder_name(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (oneshot::Receiver<Value>, u64) {
        let (tx, rx) = oneshot::channel();
        let shown = abromux_core::paths::tilde(&root(cx.global::<Settings>()).to_string_lossy());
        let prompt = crate::palette::Prompt {
            id: 0,
            title: format!("New workspace folder in {shown}"),
            pick: false,
            allow_other: false,
            confirm: Some("Create (empty: a made-up name)".into()),
            answer: Some(tx),
        };
        let id = self.open_prompt(
            prompt,
            vec![],
            Some("Name (optional)".into()),
            None,
            window,
            cx,
        );
        (rx, id)
    }

    /// The ⇧⌘I action: ask, then make it.
    pub(crate) fn prompt_new_folder_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (rx, _) = self.ask_folder_name(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = rx.await else { return };
            let name = answer["answer"].as_str().unwrap_or_default().to_string();
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(e) = this.new_folder_workspace(&name, true, window, cx) {
                    window.push_notification(
                        Notification::error(format!("{e:#}"))
                            .title("Couldn't make the workspace folder"),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// ⇧⌘X: move workspace `wi` into the Cleanup group and open a tab in its
    /// folder running the cleanup agent on `.abromux/cleanup.md`, which ends
    /// with `abromux folder remove`. `{workspace, folder, surface}`.
    pub(crate) fn clean_up_folder(
        &mut self,
        wi: usize,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<Value> {
        let ws = self
            .workspaces
            .get(wi)
            .ok_or_else(|| anyhow::anyhow!("no workspace {wi}"))?;
        let home = ws
            .home
            .clone()
            .filter(|h| folder::is_folder(h))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "{} isn't a workspace folder: only one made with New Workspace Folder… \
                     has a folder to clean up",
                    ws.name(cx)
                )
            })?;
        folder::write_cleanup(&home, &cleanup_md()).map_err(anyhow::Error::msg)?;
        let agent = cx
            .global::<Settings>()
            .automation
            .workspace_cleanup_agent
            .clone()
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| "claude".into());
        let wi = self.move_to_cleanup(wi, cx);
        let r = self.ws_ref(wi);
        if focus {
            self.call_now("workspace.select", &json!({ "workspace": r }), window, cx)?;
        }
        let tab = self.call_now(
            "surface.create",
            &json!({
                "workspace": r,
                "cwd": home.to_string_lossy(),
                "command": format!("{agent} '{}'", folder::ASK),
                "focus": focus,
            }),
            window,
            cx,
        )?;
        Ok(json!({
            "workspace": r,
            "folder": home.to_string_lossy(),
            "surface": tab["ref"],
        }))
    }

    /// The ⇧⌘X action, on the selected workspace.
    pub(crate) fn clean_up_selected_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clean_up_folder_or_say(self.active, window, cx);
    }

    /// Right-click › Clean Up and Delete Folder…, and ⇧⌘X: a failure is a toast.
    pub(crate) fn clean_up_folder_or_say(
        &mut self,
        wi: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(e) = self.clean_up_folder(wi, true, window, cx) {
            window.push_notification(
                Notification::error(format!("{e:#}")).title("Couldn't start the cleanup"),
                cx,
            );
        }
    }

    /// The open workspace whose folder is `dir`.
    pub(crate) fn workspace_with_home(&self, dir: &Path) -> Option<usize> {
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let dir = real(dir);
        self.workspaces.iter().position(|w| {
            w.home
                .as_deref()
                .is_some_and(|h| h == dir || real(h) == dir)
        })
    }
}

// ---- `abromux folder …` ---------------------------------------------------

fn call(method: &str, params: Value) -> Result<Value, String> {
    crate::ipc::call(method, params).map_err(|e| e.to_string())
}

/// `abromux folder [path|root|new|add|list|all|repos|resources|remove]`.
/// Works on files and git; only `new` needs the app, and `remove` and `all`
/// use it when it's there.
pub fn cli(pos: Vec<String>, opts: Map<String, Value>, as_json: bool) -> Result<(), String> {
    let (sub, rest) = match pos.split_first() {
        Some((s, r)) => (s.as_str(), r),
        None => ("path", &[][..]),
    };
    let flag = |k: &str| opts.get(k).is_some_and(|v| v == &json!(true));
    let settings = || crate::settings::load().unwrap_or_default();
    let current = || folder::current().map_err(|e| e.replace("⇧⌘I", &key("newFolderWorkspace")));
    match sub {
        "path" => println!("{}", current()?.display()),
        "root" => println!("{}", root(&settings()).display()),
        "new" => {
            let mut p = json!({ "name": rest.join(" ") });
            if let Some(f) = opts.get("focus") {
                p["focus"] = f.clone();
            }
            let v = call("folder.create", p)?;
            if as_json {
                println!("{v}");
            } else {
                println!(
                    "OK {} {}",
                    v["workspace"].as_str().unwrap_or_default(),
                    v["folder"].as_str().unwrap_or_default()
                );
            }
        }
        "add" => {
            let src = rest.first().ok_or("folder add: missing <path>")?;
            let ws = current()?;
            let branch = opts.get("branch").and_then(Value::as_str);
            let c = folder::add(&ws, &abromux_core::paths::expand_tilde(src), branch)?;
            match &c.branch {
                Some(b) => println!(
                    "OK {}/{} (worktree of {} on {b})",
                    ws.display(),
                    c.path,
                    c.source
                ),
                None => println!("OK {}/{} (copy of {})", ws.display(), c.path, c.source),
            }
        }
        "list" => {
            let meta = folder::read_meta(&current()?).unwrap_or_default();
            for c in meta.checkouts {
                let kind = c
                    .branch
                    .as_deref()
                    .map_or("copy".into(), |b| format!("worktree {b}"));
                println!("{}  {kind}  from {}", c.path, c.source);
            }
        }
        "resources" => {
            let ws = current()?;
            match std::fs::read_to_string(ws.join(folder::LEDGER)) {
                Ok(t) if !t.trim().is_empty() => {
                    println!("Recorded in {}:", folder::LEDGER);
                    println!("{}", t.trim_end());
                }
                _ => println!("Nothing recorded in {}.", folder::LEDGER),
            }
            let tag = folder::tag(&ws);
            match folder::docker_resources(&ws) {
                Err(e) => println!("Docker not checked: {e}"),
                Ok(found) if found.is_empty() => println!(
                    "No Docker resources labelled abromux.workspace={tag} or in compose project {tag}."
                ),
                Ok(found) => {
                    println!(
                        "Docker (labelled abromux.workspace={tag} or in compose project {tag}):"
                    );
                    for l in found {
                        println!("  {l}");
                    }
                }
            }
        }
        "remove" => {
            // A folder given by path (one whose workspace is closed), else this one.
            let ws = match rest.first() {
                Some(p) => {
                    let p = abromux_core::paths::expand_tilde(p)
                        .canonicalize()
                        .map_err(|e| format!("{p}: {e}"))?;
                    if !folder::is_folder(&p) {
                        return Err(format!("{}: not a workspace folder", p.display()));
                    }
                    p
                }
                None => current()?,
            };
            let force = flag("force");
            if !force {
                let mut problems = folder::blockers(&ws);
                match folder::docker_resources(&ws) {
                    Ok(left) if !left.is_empty() => problems.push(format!(
                        "Docker resources are still there: {} (`abromux folder resources`)",
                        left.join(", ")
                    )),
                    Ok(_) => {}
                    Err(e) => eprintln!("abromux: Docker not checked for leftovers: {e}"),
                }
                if !problems.is_empty() {
                    return Err(format!(
                        "not removing {}; clean these up first, or --force:\n  {}",
                        ws.display(),
                        problems.join("\n  ")
                    ));
                }
            }
            for line in folder::remove(&ws, force)? {
                println!("{line}");
            }
            // Last, and held until this prints: this shell (and an agent in
            // it) may be one of the workspace's terminals.
            use std::io::Write;
            let _ = std::io::stdout().flush();
            if let Ok((v, conn)) =
                crate::ipc::call_held("folder.close", json!({ "folder": ws.to_string_lossy() }))
                && let Some(r) = v["closing"].as_str()
            {
                println!("closing {r}");
                let _ = std::io::stdout().flush();
                drop(conn);
            }
        }
        "all" => {
            let open: Option<Vec<PathBuf>> = call("workspace.list", json!({})).ok().map(|l| {
                l.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|w| w["home"].as_str().map(PathBuf::from))
                    .collect()
            });
            for (dir, meta) in folder::list(&root(&settings())) {
                let mark = match &open {
                    None => "",
                    Some(o) if o.contains(&dir) => "  open",
                    Some(_) => "  closed",
                };
                if flag("closed") && mark != "  closed" {
                    continue;
                }
                println!(
                    "{}  {}  ({} checked out){mark}",
                    dir.display(),
                    meta.name,
                    meta.checkouts.len()
                );
            }
        }
        "repos" => {
            for r in folder::known_repos() {
                println!("{}", r.display());
            }
        }
        other => {
            return Err(format!(
                "folder: unknown subcommand {other:?} (path, root, new, add, list, all, repos, resources, remove)"
            ));
        }
    }
    Ok(())
}

fn key(name: &str) -> String {
    crate::keymap::default_label(name)
}

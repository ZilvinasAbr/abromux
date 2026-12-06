//! The command palette's commands, run by the server itself, with an app
//! attached or not: `command.list` says which apply where the caller is
//! (a workspace, a tab), `command.run` runs one. The phone apps (the iPhone
//! app's palette, the web app) list and call them; the server does the
//! work, so they work the same on a Mac with its app closed and on a Linux
//! host with no app at all.
//!
//! What they change goes into the server's model as a client's change does
//! (`alone::change`), so an app attached follows it in its views, and one
//! that attaches later does then.
//!
//! - `command.list {workspace?, surface?}` → `[{id, title, group, input?,
//!   confirm?, description?}]`. `input` asks for text first (`{prompt,
//!   value?}`), or for a choice (`{prompt, choices: [..], other: bool}`);
//!   `confirm` asks before it runs.
//! - `command.run {command, workspace?, surface?, input?}` → what it made
//!   (`{workspace?, surface?}`), or `{ok: true}`.

use crate::alone::num;
use crate::{Server, folder};
use abromux_model::{Event, Workspace};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The group a workspace being cleaned up goes into (as the Mac's).
const CLEANUP_GROUP: &str = "Cleanup";

/// A palette command (`run`: what typing it in a terminal does).
struct Command {
    id: String,
    title: String,
    group: &'static str,
    input: Option<Value>,
    confirm: Option<String>,
    description: Option<String>,
}

impl Command {
    fn new(id: &str, title: &str, group: &'static str) -> Self {
        Command {
            id: id.into(),
            title: title.into(),
            group,
            input: None,
            confirm: None,
            description: None,
        }
    }

    fn ask(mut self, prompt: &str, value: Option<&str>) -> Self {
        self.input = Some(json!({ "prompt": prompt, "value": value }));
        self
    }

    fn choose(mut self, prompt: &str, choices: Vec<String>, other: bool) -> Self {
        self.input = Some(json!({ "prompt": prompt, "choices": choices, "other": other }));
        self
    }

    fn confirm(mut self, why: impl Into<String>) -> Self {
        self.confirm = Some(why.into());
        self
    }

    fn describe(mut self, d: impl Into<String>) -> Self {
        self.description = Some(d.into());
        self
    }

    fn json(&self) -> Value {
        let mut v = json!({ "id": self.id, "title": self.title, "group": self.group });
        if let Some(i) = &self.input {
            v["input"] = i.clone();
        }
        if let Some(c) = &self.confirm {
            v["confirm"] = json!(c);
        }
        if let Some(d) = &self.description {
            v["description"] = json!(d);
        }
        v
    }
}

/// A `"commands"` entry from a config file that types into a terminal.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Typed {
    pub title: String,
    pub run: String,
    pub new_tab: bool,
    pub confirm: bool,
    pub description: Option<String>,
}

/// The `"commands"` of a config file that run text (a `url` or `script`
/// one is the app's: no browser or Lua here).
pub(crate) fn typed_commands(config: &Value) -> Vec<Typed> {
    config["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            Some(Typed {
                title: c["title"].as_str()?.to_string(),
                run: c["run"].as_str()?.to_string(),
                new_tab: c["newTab"] == true,
                confirm: c["confirm"] == true,
                description: c["description"].as_str().map(String::from),
            })
        })
        .collect()
}

/// A JSON file, comments allowed (`//` lines), as the app reads its config.
fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok().or_else(|| {
        let stripped: String = text
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        serde_json::from_str(&stripped).ok()
    })
}

/// The user's config (`~/.config/abromux/config.json`, or the nightly's).
fn user_config() -> Option<Value> {
    let dir = match std::env::var("ABROMUX_CHANNEL") {
        Ok(c) if c.starts_with("nightly") => format!("abromux-{c}"),
        _ => "abromux".into(),
    };
    read_json(
        &abromux_core::paths::xdg_config()
            .join(dir)
            .join("config.json"),
    )
}

/// The project's `.abromux/config.json`, from `dir` upward: its folder and
/// what it says.
fn project_config(dir: &Path) -> Option<(PathBuf, Value)> {
    let home = abromux_core::paths::home();
    let mut at = Some(dir);
    while let Some(d) = at {
        let f = d.join(".abromux/config.json");
        // A workspace folder's own `.abromux` has no config, and the home
        // folder's is the user's, not a project's.
        if d != home
            && f.is_file()
            && let Some(v) = read_json(&f)
        {
            return Some((d.to_path_buf(), v));
        }
        at = d.parent();
    }
    None
}

fn hash(s: &str) -> String {
    // Stable across runs (no RandomState): FNV-1a.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

impl Server {
    /// `command.list` / `command.run`.
    pub(crate) fn command(&mut self, method: &str, p: &Value) -> Result<Value, String> {
        match method {
            "command.list" => Ok(json!(
                self.commands(p)
                    .iter()
                    .map(Command::json)
                    .collect::<Vec<_>>()
            )),
            "command.run" => self.run_command(p),
            m => Err(format!("unknown method {m:?}")),
        }
    }

    /// The workspace a call is about: `workspace`, else the one `surface`
    /// is in, else the selected one.
    fn workspace_of(&self, p: &Value) -> Option<usize> {
        let ws = &self.state.model.workspaces;
        if let Some(n) = p["workspace"].as_str().and_then(|r| num(r, "workspace")) {
            return ws.iter().position(|w| w.id == n);
        }
        if let Some(n) = p["surface"].as_str().and_then(|r| num(r, "surface")) {
            return ws
                .iter()
                .position(|w| w.layout.tabs().iter().any(|t| t.surface == n));
        }
        let sel = self.state.model.selected?;
        ws.iter().position(|w| w.id == sel)
    }

    /// The server's terminal a surface is, if it's here.
    fn term_id(&self, surface: &Value) -> Option<String> {
        let n = surface.as_str().and_then(|r| num(r, "surface"))?;
        self.state
            .model
            .workspaces
            .iter()
            .flat_map(|w| w.layout.tabs())
            .find(|t| t.surface == n)?
            .held
            .clone()
            .filter(|h| self.terms.contains_key(h))
    }

    /// A workspace's terminals run here (not on another machine).
    fn is_here(&self, w: &Workspace) -> bool {
        w.host.is_none()
            || w.layout
                .tabs()
                .iter()
                .any(|t| t.held.as_ref().is_some_and(|h| self.terms.contains_key(h)))
    }

    /// Where the caller's terminal is (its folder), else its workspace's.
    fn folder_of(&self, p: &Value, w: Option<&Workspace>) -> Option<PathBuf> {
        let term = self
            .term_id(&p["surface"])
            .map(|id| self.terms[&id].cwd.clone());
        term.filter(|c| !c.is_empty())
            .or_else(|| w.and_then(|w| w.cwd.clone()))
            .map(PathBuf::from)
    }

    fn commands(&self, p: &Value) -> Vec<Command> {
        let m = &self.state.model;
        let w = self.workspace_of(p).map(|i| &m.workspaces[i]);
        let here = w.is_some_and(|w| self.is_here(w));
        let term = self.term_id(&p["surface"]);
        let mut out = vec![
            Command::new("workspace.new", "New Workspace", "Workspace")
                .describe("A shell in the home folder"),
            Command::new("workspace.folder.new", "New Workspace Folder…", "Workspace")
                .ask("Folder name", None)
                .describe(format!(
                    "In {}",
                    abromux_core::paths::tilde(&folder::root().to_string_lossy())
                )),
        ];
        if let Some(w) = w {
            out.push(
                Command::new("workspace.rename", "Rename Workspace…", "Workspace")
                    .ask("Name", Some(&w.name)),
            );
            out.push(
                Command::new(
                    "workspace.describe",
                    "Set Workspace Description…",
                    "Workspace",
                )
                .ask("Description", w.description.as_deref()),
            );
            let mut groups: Vec<String> = vec![];
            for g in m.workspaces.iter().filter_map(|w| w.group.clone()) {
                if !groups.contains(&g) && g != CLEANUP_GROUP {
                    groups.push(g);
                }
            }
            groups.retain(|g| Some(g) != w.group.as_ref());
            out.push(
                Command::new("workspace.group", "Move Workspace to Group…", "Workspace")
                    .choose("Group", groups, true),
            );
            if w.group.is_some() {
                out.push(Command::new(
                    "workspace.ungroup",
                    "Remove Workspace from Group",
                    "Workspace",
                ));
            }
            if here && w.folder.is_some() {
                out.push(
                    Command::new(
                        "workspace.folder.clean_up",
                        "Clean Up and Delete Workspace Folder…",
                        "Workspace",
                    )
                    .confirm(format!(
                        "An agent removes what “{}” made and then deletes its folder.",
                        w.name
                    )),
                );
            }
            if here {
                out.push(
                    Command::new("workspace.close", "Close Workspace", "Workspace").confirm(
                        format!(
                            "Its shells end, and whatever runs in them. Close “{}”?",
                            w.name
                        ),
                    ),
                );
                out.push(Command::new("tab.new", "New Terminal Tab", "Tab"));
                out.push(Command::new("tab.new.claude", "New Claude Code Tab", "Tab"));
            }
        }
        if term.is_some() {
            let title = p["surface"]
                .as_str()
                .and_then(|r| num(r, "surface"))
                .and_then(|n| {
                    m.workspaces
                        .iter()
                        .flat_map(|w| w.layout.tabs())
                        .find(|t| t.surface == n)
                        .map(|t| t.title.clone())
                });
            out.push(
                Command::new("tab.rename", "Rename Tab…", "Tab").ask("Name", title.as_deref()),
            );
            out.push(
                Command::new("tab.close", "Close Tab", "Tab")
                    .confirm("Its shell ends, and whatever runs in it."),
            );
            out.push(Command::new("terminal.clear", "Clear Screen", "Terminal"));
            out.push(Command::new(
                "terminal.interrupt",
                "Send Ctrl-C",
                "Terminal",
            ));
        }
        // The user's commands, then the project's (they type into the
        // terminal, or run in a new tab).
        let can_type = term.is_some() || here;
        if can_type {
            for (i, c) in user_config()
                .map(|c| typed_commands(&c))
                .unwrap_or_default()
                .iter()
                .enumerate()
            {
                let mut cmd = Command::new(&format!("user.{i}"), &c.title, "Commands");
                cmd.description = Some(c.description.clone().unwrap_or_else(|| c.run.clone()));
                if c.confirm {
                    cmd = cmd.confirm(format!("Runs `{}`.", c.run));
                }
                out.push(cmd);
            }
            if let Some(dir) = self.folder_of(p, w)
                && let Some((root, cfg)) = project_config(&dir)
            {
                let name = root
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                for c in typed_commands(&cfg) {
                    // Anyone who can commit to a project can add one: it
                    // always asks, naming what it types.
                    out.push(
                        Command::new(&format!("project.{}", hash(&c.title)), &c.title, "Project")
                            .describe(format!(
                                "{name}: {}",
                                c.description.clone().unwrap_or_else(|| c.run.clone())
                            ))
                            .confirm(format!("{name}'s command runs `{}`.", c.run)),
                    );
                }
            }
        }
        out
    }

    fn run_command(&mut self, p: &Value) -> Result<Value, String> {
        let id = p["command"]
            .as_str()
            .ok_or("command.run: missing command")?;
        // Only what command.list offers here, with what it says it needs.
        let cmd = self
            .commands(p)
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| format!("{id}: not a command here"))?;
        let input = p["input"]
            .as_str()
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if let Some(asks) = &cmd.input
            && input.is_empty()
            && id != "workspace.describe"
        {
            let what = asks["prompt"].as_str().unwrap_or("input").to_lowercase();
            return Err(format!("{}: needs {what}", cmd.title));
        }
        let wi = self.workspace_of(p);
        let wref = wi.map(|i| json!(format!("workspace:{}", self.state.model.workspaces[i].id)));
        let ok = json!({ "ok": true });
        match id {
            "workspace.new" => self.new_workspace(&json!({ "focus": p["focus"] })),
            "workspace.folder.new" => {
                let dir = abromux_core::folder::create(
                    &folder::root(),
                    &input,
                    abromux_core::folder::AGENTS_MD,
                )?;
                let dir_s = dir.to_string_lossy().into_owned();
                let r = self
                    .new_workspace(&json!({ "cwd": dir_s, "name": input, "focus": p["focus"] }))?;
                self.edit_workspace(&r["ref"], |w| w.folder = Some(dir_s.clone()))?;
                Ok(r)
            }
            "workspace.rename" => {
                self.edit_workspace(&wref.unwrap_or_default(), |w| w.name = input.clone())?;
                Ok(ok)
            }
            "workspace.describe" => {
                self.edit_workspace(&wref.unwrap_or_default(), |w| {
                    w.description = (!input.is_empty()).then(|| input.clone())
                })?;
                Ok(ok)
            }
            "workspace.group" => {
                self.edit_workspace(&wref.unwrap_or_default(), |w| w.group = Some(input.clone()))?;
                Ok(ok)
            }
            "workspace.ungroup" => {
                self.edit_workspace(&wref.unwrap_or_default(), |w| w.group = None)?;
                Ok(ok)
            }
            "workspace.close" => {
                let w = self.state.model.workspaces[wi.ok_or("no workspace")?].clone();
                for t in w.layout.tabs() {
                    if let Some(h) = &t.held
                        && let Some(term) = self.terms.get_mut(h)
                    {
                        let _ = term.child.kill();
                    }
                }
                let mut events = vec![Event::Removed { id: w.id }];
                if self.state.model.selected == Some(w.id) {
                    let next = self
                        .state
                        .model
                        .workspaces
                        .iter()
                        .find(|x| x.id != w.id)
                        .map(|x| x.id);
                    events.push(Event::Selected { id: next });
                }
                self.change(events);
                Ok(ok)
            }
            "workspace.folder.clean_up" => {
                let w = self.state.model.workspaces[wi.ok_or("no workspace")?].clone();
                let dir = PathBuf::from(w.folder.clone().ok_or("that workspace has no folder")?);
                abromux_core::folder::write_cleanup(&dir, abromux_core::folder::CLEANUP_MD)?;
                let wref = json!(format!("workspace:{}", w.id));
                self.edit_workspace(&wref, |w| w.group = Some(CLEANUP_GROUP.into()))?;
                let agent = format!("claude {}", shell_quote(abromux_core::folder::ASK));
                self.new_tab(
                    &json!({ "workspace": wref, "command": agent, "focus": true, "cwd": dir }),
                )
            }
            "tab.new" => {
                self.new_tab(&json!({ "workspace": wref, "pane": p["pane"], "focus": p["focus"] }))
            }
            "tab.new.claude" => {
                self.new_tab(&json!({ "workspace": wref, "type": "claude", "focus": p["focus"] }))
            }
            "tab.rename" => {
                let n = p["surface"]
                    .as_str()
                    .and_then(|r| num(r, "surface"))
                    .ok_or("no tab")?;
                let i = wi.ok_or("no workspace")?;
                let mut w = self.state.model.workspaces[i].clone();
                rename_tab(&mut w.layout, n, &input);
                self.change(vec![Event::Workspace {
                    index: i,
                    workspace: Box::new(w),
                }]);
                Ok(ok)
            }
            "tab.close" => self.close_tab(p),
            "terminal.clear" => self.type_into(&p["surface"], b"\x0c").map(|()| ok),
            "terminal.interrupt" => self.type_into(&p["surface"], b"\x03").map(|()| ok),
            _ => {
                let typed = if let Some(i) = id.strip_prefix("user.") {
                    let i: usize = i.parse().map_err(|_| "no such command")?;
                    user_config()
                        .map(|c| typed_commands(&c))
                        .unwrap_or_default()
                        .get(i)
                        .cloned()
                } else if let Some(h) = id.strip_prefix("project.") {
                    let w = wi.map(|i| self.state.model.workspaces[i].clone());
                    self.folder_of(p, w.as_ref())
                        .and_then(|d| project_config(&d))
                        .map(|(_, c)| typed_commands(&c))
                        .unwrap_or_default()
                        .into_iter()
                        .find(|c| hash(&c.title) == h)
                } else {
                    None
                };
                let c = typed.ok_or_else(|| format!("{id}: no such command"))?;
                if c.new_tab || self.term_id(&p["surface"]).is_none() {
                    return self
                        .new_tab(&json!({ "workspace": wref, "command": c.run, "focus": true }));
                }
                let mut text = c.run.into_bytes();
                text.push(b'\r');
                self.type_into(&p["surface"], &text).map(|()| ok)
            }
        }
    }

    /// Change one workspace of the model (as a client does).
    fn edit_workspace(
        &mut self,
        wref: &Value,
        f: impl FnOnce(&mut Workspace),
    ) -> Result<(), String> {
        let n = wref
            .as_str()
            .and_then(|r| num(r, "workspace"))
            .ok_or("no workspace")?;
        let m = &self.state.model;
        let i = m
            .workspaces
            .iter()
            .position(|w| w.id == n)
            .ok_or("no such workspace")?;
        let mut w = m.workspaces[i].clone();
        f(&mut w);
        self.change(vec![Event::Workspace {
            index: i,
            workspace: Box::new(w),
        }]);
        Ok(())
    }

    /// Type into a surface's terminal, as if pressed there.
    fn type_into(&mut self, surface: &Value, bytes: &[u8]) -> Result<(), String> {
        let id = self
            .term_id(surface)
            .ok_or("that terminal isn't on this server")?;
        if let Some(t) = self.terms.get_mut(&id) {
            t.input.extend_from_slice(bytes);
        }
        self.write_input(&id);
        Ok(())
    }
}

fn rename_tab(n: &mut abromux_model::Node, surface: u64, title: &str) {
    match n {
        abromux_model::Node::Pane { tabs, .. } => {
            for t in tabs.iter_mut().filter(|t| t.surface == surface) {
                t.title = title.to_string();
            }
        }
        abromux_model::Node::Split { children, .. } => {
            rename_tab(&mut children[0], surface, title);
            rename_tab(&mut children[1], surface, title);
        }
    }
}

/// `s` as one word for a POSIX shell.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_commands_are_the_ones_that_run_text() {
        let cfg = json!({ "commands": [
            { "title": "Run Tests", "run": "cargo test" },
            { "title": "Dev", "run": "npm run dev", "newTab": true, "confirm": true },
            { "title": "Docs", "url": "https://docs.rs" },
            { "title": "Lua", "script": "x.lua" },
        ]});
        let c = typed_commands(&cfg);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].run, "cargo test");
        assert!(c[1].new_tab && c[1].confirm);
    }

    #[test]
    fn quoting_keeps_one_word() {
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }
}

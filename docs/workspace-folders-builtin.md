# Spec: workspace folders built into the app again

## Why

Workspace folders (⇧⌘I to make one, ⇧⌘X to clean one up, `abromux folder …`)
were written in Rust (`src/folder.rs`) until #101 (2026-11-22). That PR moved
them into a bundled Lua module, `abromux.workspace_folders`
(`src/lua/workspace_folders.lua`), which is off until `init.lua` has
`require("abromux.workspace_folders").setup{}`. Since then:

- The feature depends on init.lua. A broken, missing or slow init.lua, or a
  fresh install, means no ⇧⌘I or ⇧⌘X, and `abromux folder` fails.
- There are two implementations. `crates/abromux-server/src/folder.rs`
  (#109–#112) re-implements the same files and rules in Rust, and gets its
  AGENTS.md by searching the Lua source for `M.AGENTS_MD = [==[`.
- The phone app (`src/remote/web/app.js`) checks `action.list` to find out
  whether the feature is on, and only then offers New Workspace Folder or
  Clean Up.
- `abromux folder` is an init.lua action, so it needs the app running and the
  script loaded, even for subcommands that only touch files and git
  (`path`, `add`, `list`, `repos`).

## Goal

Workspace folders become a built-in feature that is always on, with one
implementation in Rust that the app, the CLI and `abromux-server` all use.

- **⇧⌘I** (`cmd-shift-i`; Linux `ctrl-alt-n`): **New Workspace Folder…**
- **⇧⌘X** (`cmd-shift-x`; Linux `ctrl-alt-x`): **Clean Up and Delete
  Workspace Folder…**

Users see the same behaviour as today's Lua module (0.54.0), including the
changes made since #101: `focus=false`, an empty name gets a made-up one,
the "Pinned tabs" AGENTS.md text, and `surface` in the clean-up result.

## Not in scope

- The cleanup stays agent-driven (`.abromux/cleanup.md` plus
  `claude '<ask>'`). No native cleanup UI.
- No change to the on-disk format: `.abromux/workspace.json`,
  `.abromux/resources.md`, `.abromux/cleanup.md`, `AGENTS.md` and
  `CLAUDE.md` stay the same. Existing folders keep working unchanged.
- Lua scripting itself stays. Only this one module leaves it.

## Design

### 1. One implementation: `abromux-core::folder`

Make a new module, `crates/abromux-core/src/folder.rs`, by moving
`crates/abromux-server/src/folder.rs` into core and completing it against the
Lua module. It works only with files and git, so no OS calls are needed and
`scripts/check-os-calls.sh` stays clean.

```rust
pub const META: &str = ".abromux/workspace.json";
pub const LEDGER: &str = ".abromux/resources.md";
pub const CLEANUP: &str = ".abromux/cleanup.md";
pub const ASK: &str = "Read .abromux/cleanup.md and follow it.";

#[derive(Serialize, Deserialize)] pub struct Meta { name, created, checkouts: Vec<Checkout> }
#[derive(Serialize, Deserialize)] pub struct Checkout { path, source, branch: Option<String>, new_branch: bool }

pub fn root(configured: Option<&str>, channel_default: &Path) -> PathBuf; // $ABROMUX_WORKSPACES_DIR > config > default
pub fn create(root: &Path, name: &str, agents_md: &str) -> Result<PathBuf>;
pub fn find(path: &Path) -> Option<PathBuf>;          // nearest ancestor holding META
pub fn current() -> Result<PathBuf>;                  // $ABROMUX_WORKSPACE_DIR, else find(cwd)
pub fn read_meta(dir: &Path) -> Option<Meta>;
pub fn add(ws: &Path, source: &Path, branch: Option<&str>) -> Result<Checkout>;
pub fn tag(ws: &Path) -> String;                      // slug of the folder name = COMPOSE_PROJECT_NAME
pub fn docker_resources(ws: &Path) -> Result<Vec<String>, String>;
pub fn blockers(ws: &Path) -> Vec<String>;
pub fn remove(ws: &Path, force: bool) -> Result<Vec<String>>;
pub fn list(root: &Path) -> Vec<(PathBuf, Meta)>;     // oldest first
pub fn known_repos() -> Vec<PathBuf>;
pub fn random_name() -> String;                       // ADJ-ADJ-NOUN, same word lists
pub fn write_cleanup(ws: &Path, cleanup_md: &str) -> Result<()>;
```

- Typed `Meta` and `Checkout` replace `serde_json::Value`, as in the
  pre-#101 `src/folder.rs`. Unknown fields are kept when the file is
  rewritten (`#[serde(flatten)] extra`).
- `slug` stays in `abromux_core::names`.
- The default texts move into Markdown files in the crate,
  `crates/abromux-core/src/folder/agents.md` and `cleanup.md`, loaded with
  `include_str!`. They are copied word for word from the current Lua
  `M.AGENTS_MD` and `M.CLEANUP_MD`.
- `abromux-server` uses this module. Its own `folder.rs` shrinks to the
  `folder new|add|list|all|path|remove` command and socket op, and the
  `include_str!("…/workspace_folders.lua")` text-scraping goes away.

### 2. App: actions, keys, menus, palette

These were removed in #101 (see `git show df9815a`). Restore them, updated:

| Where | What |
|---|---|
| `src/keymap.rs` `ACTIONS` | `"newFolderWorkspace"` → `NewFolderWorkspace`, `cmd-shift-i`; `"cleanUpWorkspaceFolder"` → `CleanUpWorkspaceFolder`, `cmd-shift-x`. These are the keymap ids used before #101, so keybinding overrides users wrote then still apply. |
| `src/keymap.rs` `LINUX` | `ctrl-alt-n`, `ctrl-alt-x` |
| `src/menu.rs` File menu | "New Workspace Folder…" under "New Workspace" |
| `src/sidebar.rs` workspace context menu | "Clean Up and Delete Folder…" above "Close Workspace", shown only when the workspace's `home` holds `META` |
| `src/palette.rs` | `Mode::NewFolder`: a name field only. The placeholder is a `random_name()`. Enter with an empty field takes the placeholder and makes the workspace `provisional` (so auto-naming renames it). Esc cancels. The title is "New workspace folder in ~/…". Both commands are listed in the palette with the same titles and keywords as today. |

The handlers go in `src/main.rs` (or a new `src/folder.rs` for the app side):

- `new_folder_workspace(name: Option<String>, focus: bool)`:
  1. `core::folder::create(root, name, agents_md)`
  2. `create_workspace{ name, folder: dir, provisional: !named, focus, env: { COMPOSE_PROJECT_NAME: tag } }`.
     `ABROMUX_WORKSPACE_DIR` is already added from `folder`.
  3. It returns `{workspace, folder}`. An error shows a toast titled
     "Couldn't make the workspace folder".
- `clean_up_folder(wi, focus: bool)`:
  1. Check that `home` holds `META`. If not, show a toast titled
     "Not a workspace folder".
  2. `write_cleanup`, then `move_to_cleanup(wi)`, which already exists in
     `src/sidebar.rs:412`.
  3. Select the workspace if `focus`.
  4. Open a terminal tab in that workspace with
     `cwd = home, command = "<agent> '<ASK>'"`.
  5. It returns `{workspace, folder, surface}`.
- `remove_folder_later(id, force)`: the old held-connection close.
  `abromux folder remove` runs inside one of that workspace's own shells, so
  the app closes the workspace only after the CLI has printed its report and
  dropped the connection. Restore `ipc::call_held` for this.

### 3. Socket methods (what the CLI, the phone app and Lua use)

Add a `folder` namespace to `src/server.rs` and `crates/abromux-cli/src/api.rs`:

| Method | Params | Result |
|---|---|---|
| `folder.create` | `name?` (if missing, the app asks; if `""`, a made-up name), `focus?` (default true) | `{workspace, folder}` |
| `folder.clean_up` | `workspace?` (default: the caller's, else the selected one), `focus?` | `{workspace, folder, surface}` |
| `folder.close` | `folder` (absolute path) | Closes the open workspace whose `home` is that folder, after the caller disconnects |

Because Lua exposes every socket method as `abromux.<ns>.<method>`, scripts
get `abromux.folder.create{}` and the others for free. This covers the
"other scripts can build on it" use case the Lua module's `M` table served.

**Phone app compatibility.** `action.list` keeps listing the two built-ins
under their current names, `new_workspace_folder` and
`clean_up_workspace_folder`, and `action.run` sends them to the methods
above. That way an already-loaded phone page keeps working. Update
`app.js` to call `folder.create` and `folder.clean_up` directly, and to
always show both choices, since the feature is always on. Keep the
`action.run` path as a fallback for an older Mac app.

### 4. CLI: `abromux folder …` native again

`folder` becomes a built-in command in `crates/abromux-cli` again, not an
init.lua action. Remove `"folder"` from the list of names that fall through
to actions (`src/main.rs:254`, `crates/abromux-cli/src/lib.rs:1292`).

| Subcommand | Needs the app? |
|---|---|
| `folder [path]`, `root`, `add <path> [--branch b]`, `list`, `repos`, `resources` | No: files, git and docker only |
| `all [--closed]` | Optional: open or closed marks only when the app answers |
| `remove [<path>] [--force]` | Optional: removes and prints, then `folder.close` over a held connection |
| `new [<name>]` (new) | Yes: `folder.create`. For a terminal or an agent that wants a fresh folder without the GUI |

Output text and the refusal rules for `remove` stay the same as in the Lua
version: blockers, Docker leftovers, `--force`, and the "won't delete that"
guard for `/`, `$HOME` and empty paths.

### 5. Settings

These are now read by Rust, and no `setup{}` options remain:

- `app.workspaceFoldersDirectory`. The root's order of precedence is
  `$ABROMUX_WORKSPACES_DIR`, then this setting, then
  `channel::workspaces_dir()`. Settings › New Workspaces already shows it;
  only its help text changes ("the script" becomes the app).
- `automation.workspaceCleanupAgent` (default `claude`).
- **New: template overrides.** If `<config dir>/workspace/AGENTS.md` or
  `<config dir>/workspace/cleanup.md` exists, it is used instead of the
  built-in text. This replaces `setup{agents_md=…, cleanup_md=…}`.
- Shortcuts are changed in the keymap like any other action. This replaces
  `setup{key=…, cleanup_key=…}`, and `null` unbinds.

### 6. Moving existing users over

- Keep `abromux.workspace_folders` as a module name that still loads
  (`src/lua/workspace_folders.lua` becomes a small shim):
  - `setup{}` does nothing, silently. A warning would be printed on every
    `abromux <action>` run, because each run loads init.lua, so the guide
    says the line can go instead. It must not register actions, because
    that would register ⇧⌘I and ⇧⌘X twice.
  - The old `M.*` helpers error with a pointer to `abromux.folder.*` and
    `abromux folder …`.

  This keeps today's init.lua (which has that `require` line) working
  without changes.
- Remove the `require(...)` line from the init.lua template that new
  installs get (`src/lua.rs:75`).
- If init.lua binds an action of its own to `cmd-shift-i` or `cmd-shift-x`,
  use the existing rule for conflicts between init.lua and the keymap
  (user bindings win), and document it.
- Replace the Lua module's unit test (`src/lua.rs`
  `workspace_folders_module`) with Rust tests in core, plus a test that the
  shim loads and registers nothing.

### 7. Docs

- `docs/guide.md` § Workspace folders: describe it as built in, drop
  "Turn it on in init.lua", list the `folder.*` socket methods, and describe
  the template override files.
- `docs/guide.md` § config: fix the `workspaceFoldersDirectory` line
  ("the script reads it").
- `docs/guide.md` § Lua: drop the `require("abromux.workspace_folders")`
  paragraph. Keep `abromux.workspaces_dir` and `abromux.config_path`.
- `skills/abromux/SKILL.md`: update the `abromux folder` note.
- Help text in `crates/abromux-cli`: restore the `folder …` lines with
  `{key:newFolderWorkspace}`.

## Tests

- **core::folder unit tests** (temp dirs and a temp git repo):
  - slug, `unique` (`-2`, `-3`), and `create` writing all four files
  - `add` for a worktree: a new branch versus an existing one, and a copy
    for a folder that isn't a git repo
  - `blockers`
  - `remove`: deletes a merged new branch, keeps an unmerged one, keeps a
    branch that existed before, handles a source that's gone, refuses
    without `--force`
  - `list` order, `find`, `current`
- **App:**
  - `folder.create`: named versus empty name, where empty gives a
    provisional name; `focus=false` leaves the selection alone; the
    terminal env has `ABROMUX_WORKSPACE_DIR` and `COMPOSE_PROJECT_NAME`
  - `folder.clean_up`: the workspace moves to the Cleanup group, the tab
    runs the agent, a workspace without a folder is refused
  - Restarting the app keeps the folder and env
- **CLI:** `abromux folder path|add|list` with the app not running.
  `folder remove` inside one of the workspace's own shells prints the whole
  report before the workspace closes.
- **Migration:** an init.lua with the old `require(...).setup{}` loads and
  registers no actions, so ⇧⌘I and ⇧⌘X aren't bound twice.
- **Phone app:** New Workspace › Workspace folder, and Clean Up, against the
  new app and against an older one (the `action.run` fallback).
- **Manual check in the nightly:** run `scripts/nightly.sh --name
  workspace-folders`. Then ⇧⌘I, Enter (made-up name),
  `abromux folder add ~/repos/x`, and ⇧⌘X through to the workspace closing.

## Order of work

1. `abromux-core::folder` plus its tests. Move the server onto it.
2. Socket methods `folder.create`, `folder.clean_up` and `folder.close` in
   the app, plus the `action.list`/`action.run` aliases.
3. Keymap, menu, sidebar and palette (⇧⌘I, ⇧⌘X).
4. Native `abromux folder` in the CLI, plus `call_held`.
5. Settings: template overrides and help text.
6. The Lua shim in place of `workspace_folders.lua`, and the init.lua
   template.
7. The phone app's `app.js`.
8. Docs and the skill.

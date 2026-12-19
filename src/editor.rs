//! Files abromux is asked to open: from Finder (Open With, or a file type
//! whose default app is abromux; the app's `CFBundleDocumentTypes` are in
//! `scripts/bundle-app.sh`), `abromux edit`, or a restored session. Each
//! opens in a terminal running the editor `editor.program` names, in a new
//! pane beside the focused one. Quitting the editor closes the pane. Images
//! from Finder open in the Markdown viewer's tab instead, which shows them.
//!
//! `abromux default-app` makes abromux the default app for file
//! extensions (`set_default_app`), so a double-click opens them here.

use crate::{
    AbroMux, TerminalOpts,
    settings::{EditorProgram, Settings},
    terminal::TerminalApp,
    terminal_browser::shell_quote,
    vscode,
    workspace::Surface,
};
use gpui::{App, Axis, Context, Window};
use gpui_component::{WindowExt, notification::Notification};
use std::path::{Path, PathBuf};

/// The tab of a terminal editing a file.
pub struct Tab {
    file: PathBuf,
}

impl TerminalApp for Tab {
    fn icon(&self) -> &'static str {
        "pencil"
    }

    fn title(&self) -> String {
        self.file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.file.to_string_lossy().into_owned())
    }

    fn edits(&self) -> Option<&Path> {
        Some(&self.file)
    }
}

/// The shell command that edits `file` with `program`, or None if it isn't
/// installed or isn't a terminal editor. A bare `tode <file>` hands the
/// file to a tode window that's already open and exits, so `-n` keeps it in
/// this pane.
pub fn command(program: EditorProgram, file: &Path) -> Option<String> {
    let flags = match program {
        EditorProgram::Nvim => "",
        EditorProgram::Tode => " -n",
        EditorProgram::VsCode => return None,
    };
    let bin = crate::paths::find_program(program.key())?;
    Some(format!(
        "exec {}{flags} {}",
        shell_quote(&bin.to_string_lossy()),
        shell_quote(&file.to_string_lossy())
    ))
}

/// The local paths among the URLs macOS asked the app to open.
pub fn paths(urls: &[String]) -> Vec<PathBuf> {
    urls.iter()
        .filter_map(|u| crate::link::file_url_path(u))
        .collect()
}

/// How deep `dir` is, if `file` is in it. The home folder and `/` hold
/// everything, so they say nothing about where a file belongs.
fn depth_in(file: &Path, dir: &Path) -> Option<usize> {
    let shallow = dir == Path::new("/") || dir == crate::paths::home();
    (!shallow && file.starts_with(dir)).then(|| dir.components().count())
}

impl AbroMux {
    /// A terminal tab running the editor on `file`, in `cwd`.
    pub(crate) fn make_editor(
        &mut self,
        ws: usize,
        file: &Path,
        cwd: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Surface, String> {
        let program = cx.global::<Settings>().editor.program;
        if program == EditorProgram::VsCode {
            return Ok(self.make_vscode(file, cwd.as_deref(), window, cx));
        }
        let command = command(program, file).ok_or_else(|| {
            format!(
                "`editor.program` is {0}, but {0} isn't on PATH or in ~/.local/bin, \
                 /opt/homebrew/bin or /usr/local/bin.",
                program.key()
            )
        })?;
        let opts = TerminalOpts {
            cwd,
            command: Some(command),
            ..Default::default()
        };
        let s = self.make_terminal(ws, opts, window, cx);
        if let Surface::Terminal(t) = &s {
            t.update(cx, |t, _| {
                t.app = Some(Box::new(Tab { file: file.into() }));
            });
        }
        Ok(s)
    }

    /// A VS Code tab on `file`: a folder opens as VS Code's workspace; a
    /// file opens in `cwd` (the workspace's folder when it's in it).
    fn make_vscode(
        &mut self,
        file: &Path,
        cwd: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Surface {
        let target = if file.is_dir() {
            vscode::Target::folder(file)
        } else {
            let folder = cwd
                .map(PathBuf::from)
                .filter(|d| d.is_absolute())
                .or_else(|| file.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| PathBuf::from("/"));
            vscode::Target {
                folder,
                file: Some(file.into()),
                line: None,
            }
        };
        self.make_browser(&vscode::tab_url(&target), window, cx)
    }

    /// Open what macOS handed the app (a file opened from Finder): files
    /// in the editor, each in the workspace it belongs to, and folders as
    /// workspaces.
    pub(crate) fn open_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for path in paths {
            if path.is_dir() {
                self.create_workspace(Some(path.to_string_lossy().into_owned()), true, window, cx);
                continue;
            }
            let wi = self.workspace_for(&path, cx);
            let pane = self.workspaces[wi].focused_pane;
            if crate::markdown::is_image(&path) {
                self.view_image(wi, pane, &path, window, cx);
                continue;
            }
            if let Err(e) = self.edit_file(wi, pane, &path, true, window, cx) {
                window.push_notification(Notification::warning(e).title("Can't open the file"), cx);
            }
        }
        cx.activate(true);
        window.activate_window();
    }

    /// Show image `file` in a viewer tab, in a new pane right of pane
    /// `pane` of workspace `wi`, which is selected.
    fn view_image(
        &mut self,
        wi: usize,
        pane: usize,
        file: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = self.make_browser(&crate::markdown::view_url_for(file), window, cx);
        if wi != self.active {
            self.select_workspace(wi, window, cx);
        }
        self.split_pane(wi, pane, Axis::Horizontal, false, s, true, window, cx);
    }

    /// The workspace a file belongs to: the one whose folder, or focused
    /// terminal's directory, holds it most closely. Else the selected one.
    fn workspace_for(&self, file: &Path, cx: &App) -> usize {
        let mut best = (self.active, 0);
        for (i, w) in self.workspaces.iter().enumerate() {
            let dirs = w
                .home
                .clone()
                .into_iter()
                .chain(w.cwd(cx).map(PathBuf::from));
            for d in dirs.filter_map(|d| depth_in(file, &d)) {
                if d > best.1 || (d == best.1 && i == self.active) {
                    best = (i, d);
                }
            }
        }
        best.0
    }

    /// Workspace `wi`'s folder (else its focused terminal's directory) in
    /// the editor `editor.program` names, in a new tab of its focused pane;
    /// the workspace is selected.
    pub(crate) fn open_workspace_in_editor(
        &mut self,
        wi: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.workspaces.get(wi) else {
            return;
        };
        let dir = ws.home.clone().or_else(|| ws.cwd(cx).map(PathBuf::from));
        let Some(dir) = dir else {
            let e = "The workspace has no folder, and its terminal no directory.";
            window.push_notification(Notification::warning(e).title("Can't open the editor"), cx);
            return;
        };
        let id = ws.id;
        let cwd = Some(dir.to_string_lossy().into_owned());
        match self.make_editor(id, &dir, cwd, window, cx) {
            Ok(s) => {
                if wi != self.active {
                    self.select_workspace(wi, window, cx);
                }
                self.add_tab(s, window, cx);
            }
            Err(e) => window
                .push_notification(Notification::warning(e).title("Can't open the editor"), cx),
        }
    }

    /// Edit `file` in a new pane right of pane `pane` of workspace `wi`,
    /// which `focus` selects. The new tab and its pane's id.
    pub(crate) fn edit_file(
        &mut self,
        wi: usize,
        pane: usize,
        file: &Path,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(Surface, usize), String> {
        let ws = &self.workspaces[wi];
        // The workspace's folder when the file is in it, so the editor's
        // project (a tode window, nvim's :pwd) is the workspace's.
        let cwd = ws
            .home
            .as_deref()
            .filter(|h| file.starts_with(h))
            .or(file.parent())
            .map(|d| d.to_string_lossy().into_owned());
        let s = self.make_editor(ws.id, file, cwd, window, cx)?;
        if focus && wi != self.active {
            self.select_workspace(wi, window, cx);
        }
        let new = self
            .split_pane(
                wi,
                pane,
                Axis::Horizontal,
                false,
                s.clone(),
                focus,
                window,
                cx,
            )
            .ok_or("pane not found")?;
        Ok((s, new))
    }
}

/// Make the app this binary is in the default for files ending in each of
/// `extensions` (without the dot), for opening and editing. macOS asks
/// nothing: it's what Finder's "Change All…" does, one type at a time.
pub fn set_default_app(bundle_id: &str, extensions: &[String]) -> Result<(), String> {
    let mut failed = Vec::new();
    for ext in extensions {
        if let Err(code) = abromux_platform::file_types::set_default(bundle_id, ext) {
            failed.push(format!(".{ext} (error {code})"));
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "couldn't set the default app for {}",
            failed.join(", ")
        ))
    }
}

/// Extensions of source and text files that `abromux default-app code`
/// sets in one go.
pub const CODE_EXTENSIONS: &[&str] = &[
    "c",
    "cc",
    "cpp",
    "cxx",
    "h",
    "hh",
    "hpp",
    "m",
    "mm",
    "swift",
    "rs",
    "go",
    "zig",
    "java",
    "kt",
    "kts",
    "scala",
    "groovy",
    "gradle",
    "cs",
    "fs",
    "py",
    "rb",
    "php",
    "pl",
    "lua",
    "r",
    "jl",
    "ex",
    "exs",
    "erl",
    "hs",
    "ml",
    "clj",
    "dart",
    "js",
    "mjs",
    "cjs",
    "jsx",
    "ts",
    "mts",
    "cts",
    "tsx",
    "vue",
    "svelte",
    "astro",
    "css",
    "scss",
    "sass",
    "less",
    "sh",
    "bash",
    "zsh",
    "fish",
    "json",
    "jsonc",
    "json5",
    "yaml",
    "yml",
    "toml",
    "ini",
    "cfg",
    "conf",
    "env",
    "xml",
    "sql",
    "graphql",
    "gql",
    "proto",
    "tf",
    "hcl",
    "nix",
    "vim",
    "txt",
    "log",
    "csv",
    "diff",
    "patch",
    "lock",
    "mk",
    "cmake",
    "dockerfile",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_become_paths() {
        let urls = [
            "file:///Users/me/My%20Code/main.rs".to_string(),
            "https://example.com/x.rs".to_string(),
        ];
        assert_eq!(paths(&urls), [PathBuf::from("/Users/me/My Code/main.rs")]);
    }

    #[test]
    fn depth_skips_home_and_root() {
        let home = crate::paths::home();
        let file = home.join("code/app/src/main.rs");
        assert_eq!(depth_in(&file, &home), None);
        assert_eq!(depth_in(&file, Path::new("/")), None);
        assert_eq!(depth_in(&file, &home.join("other")), None);
        let deeper = depth_in(&file, &home.join("code/app")).unwrap();
        assert!(deeper > depth_in(&file, &home.join("code")).unwrap());
    }
}

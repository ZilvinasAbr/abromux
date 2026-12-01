# AbroMux Server plan

Goal: AbroMux runs as a **server** that can live on a Linux VPS (or any
machine) and keep workspaces, terminals and their agents going there, while
the AbroMux app on a Mac (or Linux desktop, later a phone) is one of its
**clients**. A client can be connected to several servers at once. The local
case, where the app and the server are on the same Mac, must stay as fast as
it is today.

The model is [Rex](https://www.superlogical.com/rex/docs)'s: every machine
runs its own server, servers don't know about each other, and clients keep a
list of hosts.

## Decisions

| Question | Decision |
|---|---|
| Where the state lives | **In the server** (option B). Workspaces, layouts, terminals, agent status, notifications, pins and folders belong to the server; the app shows them and sends requests. *As built:* the server owns the terminals, the control socket and the workspaces' model; every change, from the app or any other client, is ordered and merged there, and the app's windows are a copy of it (phase 2). The app runs only what needs its views. |
| The holder | **Grows into the server.** `abromux hold` becomes `abromux server`: the same long-lived process per machine, on the Mac and on a VPS. `abromux hold` stays as an alias. |
| Local terminals | **The server stays out of the data path.** An app on the same machine gets the PTY's descriptor (`SCM_RIGHTS`), exactly as from the holder today, and reads and writes it itself. |
| Remote terminals | Streamed over the connection, in frames. The app parses them with libghostty-vt as it does local ones, so scrollback, find and selection stay local. |
| Headless build | `crates/abromux-server`, a crate and a binary (`abromux-server`) with no gpui, no Wayland, no libghostty: it builds on any Linux box with just cargo. The app's `abromux server` runs the same code. |
| Transport | **SSH first**: `ssh HOST abromux-server --stdio` bridges to the server's socket there. Auth is SSH's (keys, agent, Tailscale SSH), one connection per host with `ControlMaster`. A Tailscale listener (`tailnet://`, callers identified with tailscaled's whois) comes later, for clients that can't run ssh (a phone). No embedded tsnet. |
| Several servers | Independent. A workspace belongs to exactly one server and can't move (its processes run there). The app groups workspaces by host. Hosts are a label and endpoints tried in order; the list lives in the app's settings first, a shared "home" list later. *As built:* `servers.json` (Settings › Servers, `abromux servers`), and the shared list: `abromux servers home <name>` (or **Keep the List Here** in Settings) keeps it on that server, for every app whose home it is. |
| Version skew | Every connection starts with `hello`, which reports the protocol revision. An older server answers `bad request`, which means revision 1 (the holder). Features check the revision. |
| Upgrades | A server from an older app keeps running its terminals until they end; the new app takes those terminals back over the old protocol, which revision 2 still speaks. |

## Performance rules

The local app is the case that matters most. Every phase checks these with
`scripts/perf.py run` (and `--headless`) against the last run on `main`.

1. **The local data path doesn't change.** PTY bytes go from the PTY to the
   app's reader thread, as today. The server never reads, copies or parses a
   terminal while a local app holds it. *Checked by:* throughput (plain,
   colored, CJK) and per-terminal memory within noise.
2. **No round trip while drawing.** The app keeps a replica of the server's
   state (a snapshot, then events in order) and draws from it. Requests
   (split, switch, rename) go to the server and come back as events; none
   blocks a frame.
3. **Events are coalesced.** A burst of status, progress or log events from
   agents costs one redraw per frame, not one per event.
4. **The local wire is lean.** JSON for requests and the CLI is fine; terminal
   bytes are never JSON, and the local snapshot at connect is read once.
5. **The server idles at 0%.** No polling loops: it sleeps in `poll` until
   something happens. Timers only while something is pending (the idle exit).
6. **Startup stays as fast.** Launch → socket answers and launch → prompt are
   measured at each phase. An already-running server should make startup
   faster, not slower.
7. **Remote costs stay remote.** Double parsing (server and app), framing and
   backlogs are only paid for terminals that are actually streamed.

## Architecture (target)

```
   AbroMux app (Mac)                         VPS
 ┌──────────────────────────┐       ┌──────────────────────────┐
 │ GPUI views               │       │ abromux-server           │
 │ replica per host  ◄──────┼─ ssh ─┼► model, PTYs, folders,   │
 │ libghostty-vt per term   │stream │  agent status, control   │
 └────▲──────────┬──────────┘       │  socket for its shells   │
  fd  │          │ requests/events  └──────────────────────────┘
 ┌────┴──────────▼──────────┐
 │ abromux server (local)   │  same code, same protocol; hands
 │ model, PTYs, control sock│  the local app PTY descriptors
 └──────────────────────────┘
```

Crates:

```
crates/
  abromux-core/     wire format (frames, hello), ipc, dialing a server
                    (dial: ssh, Unix, tailnet), method kinds, ... (no gpui)
  abromux-server/   the server: PTYs, terminals' lifetimes, the model and
                    its merging, listeners (unix, stdio, tailnet), the web
                    client. Binary: abromux-server.
  abromux-cli/      the abromux command line, run by the app and by
                    abromux-server (the whole CLI on a host)
  abromux-model/    workspaces, panes, tabs, status: pure Rust, ids instead
                    of gpui entities; events, diff, apply
  abromux-vt/       libghostty-vt: the app's and the server's parser
  abromux-term/     the app's PTY side: Held (descriptor), Remote (stream)
```

## Wire protocol (revision 3)

A connection to the server's socket starts in **line mode**: one JSON request
per line, one JSON reply per line.

- `{"op":"hello"}` → `{"ok":true,"server":"abromux","protocol":2,"version":".."}`
- `{"op":"spawn",..}` / `{"op":"attach","id":..}`: as the holder's (revision 1):
  the reply carries the PTY's descriptor, and `attach` is followed by the backlog.
- `{"op":"spawn",..,"stream":true}` / `{"op":"attach","id":..,"stream":true}`:
  the reply has no descriptor. For `spawn`, an empty `argv` means the
  server's user's login shell, and `"inherit_env":true` starts from the
  server's environment with `env` on top (a remote app's PATH means nothing
  there). `attach` replies `{"ok":true,"pid":n,"snapshot":len,"backlog":len}`
  followed by that many bytes of each. Then the connection switches to
  **frames**: `[type: u8][len: u32 big-endian][payload]`.

| Frame | Direction | Payload |
|---|---|---|
| `OUTPUT` 1 | server → app | PTY bytes |
| `EXIT` 2 | server → app | JSON `{"code":n\|null}`; the program ended |
| `INPUT` 3 | app → server | bytes for the PTY |
| `RESIZE` 4 | app → server | cols u16, rows u16, width u16, height u16 (pixels) |
| `SNAPSHOT` 5 | app → server | the screen as the app last saw it (`Terminal::snapshot`); the next `attach` sends it back |
| `KILL` 6 | app → server | end the program and forget the terminal |
| `DETACH` 7 | app → server | the app quits: what's left goes out, then `DETACHED`, and output after it goes to the backlog |
| `DETACHED` 8 | server → app | the last frame of a detached stream, so the app's saved screen and the backlog meet exactly |

A stream that closes without `KILL` lets go, like quitting: the server keeps
reading the PTY into the backlog (16 MiB) until someone attaches again. A
streamed `attach` with `"take":true` takes a terminal from another streamed
connection: the app coming back over a new connection after the old one
broke, before the server noticed.

`abromux-server --stdio` connects to the local server's socket (starting it if
needed) and copies stdin and stdout to it, so any byte pipe (`ssh`) can reach
it. Descriptors can't cross it, which is why remote terminals use `stream`.

Revision 3 adds (`abromux_server`'s module docs have the details):

- `hello` reports `host_id`, `control` (the control socket) and `app`.
- `app` (the app's link: `{"open":N}`, `{"release":id}`, `{"reclaim":id}`
  from the server; `{"op":"state"}`, `{"op":"terms"}` from the app),
  `control` (`conn` N: the app's side of a control connection; none: this
  connection is one), `get-state`, `terms`, `connect` (a TCP port there,
  spliced), `ports`.
- A streamed `attach` takes `owner` (which machine), `fresh`, and `vt` (the
  screen as VT text); its reply adds `screen` and `parsed` (the snapshot is
  the server's own).
- Several streamed clients per terminal; a streamed attach to a terminal a
  local app holds waits while the app is asked to share it.

## Phases

Each phase lands as small PRs, with macOS behaving the same after each.

### Phase 1: the holder becomes the server; remote terminals

- [x] `crates/abromux-server`: the holder's loop moves here, with no gpui
      and no libghostty. Binary `abromux-server`. The app's `abromux server`
      (and the `abromux hold` alias) runs it.
- [x] Socket `server.sock` (`$ABROMUX_SERVER_SOCKET`, `$ABROMUX_HOLD_SOCKET`
      still honoured). Attaching falls back to `hold.sock`, so terminals held
      by the previous version come back after the update.
- [x] `hello`, revision 2.
- [x] `stream` spawn/attach, frames, snapshot handed to the server.
- [x] `--stdio` bridge.
- [x] The server sleeps in `poll` with no timeout unless an idle exit is due
      (the holder wakes every second today).
- [x] App: `Pty::Remote`, a terminal streamed from a server at an endpoint
      (`ssh://[user@]host[:port]`, `unix:///path`).
- [x] App: a workspace can be bound to a host (`abromux new-workspace --host
      ENDPOINT`); its terminals start there and come back after a restart.
      Interim: until phase 3 the workspace itself is still the app's.
- [x] Docs: running `abromux-server` on a VPS (build, PATH, linger).

**Done when:** a workspace on a Linux box over ssh runs agents that keep
going when the app quits, and come back with their screens; `perf.py run`
shows no change for local terminals.

Status: done on branch `server`. Checked against a Debian container over
real ssh (`ABROMUX_E2E_HOST=ssh://box cargo test -p abromux-term e2e --
--ignored`) and in the app: a ticker kept counting while the app was closed
and came back with no gap. `perf.py run`: startup, throughput, app CPU and
per-terminal memory within the range of earlier runs.

Two things left at first, both done since:

- [x] **A reconnect redraws a full-screen program.** A server that parses
      (feature `vt`, as the app's and the Linux packages from 0.44.0 are)
      sends its whole screen to a client coming back, not just what it had
      kept since. Checked on the Docker VPS: a program drawing 20 rows once
      on the alternate screen, then waiting, showed all 20 after every ssh
      bridge there was killed, and after the app was quit and opened again,
      with no resize.
- [x] **The loop doesn't wait for a program to be reaped.** A terminal
      whose output ends before its program does is set aside; the loop
      looks every 10 ms (only while there's one) and sends the exit code to
      its streams, or to a `status` call, once it's reaped, or after 300 ms
      without one. Test: `an_ending_program_doesnt_hold_the_server_up` (a
      `hello` answered within 100 ms meanwhile; the stream got its code).

### Phase 2: the model leaves GPUI; the server owns the control socket

- [x] `crates/abromux-model`: workspaces, the pane/tab tree (surface ids,
      not GPUI entities), groups, status, progress, unread, selection;
      events (`Workspace`, `Removed`, `Selected`) with a gapless `seq`,
      `diff` and `apply`. Unit-tested without a window: any change's diff,
      applied, gives the new model; a gap is refused, a resend ignored.
- [x] Model methods vs view methods: every control method is one or the
      other (`api::kind`, shown by `abromux rpc describe`); a test keeps
      what the server takes for an absent app to model methods.
- [x] **The server is the source of the model.** It orders every change:
      the app *proposes* what changed in its views (`{"op":"change"}`,
      unstamped events from `diff`), the server stamps them (a gapless
      `seq`), applies them and sends them back (`applied`). The app keeps a
      replica of the server's model, changed only by what the server sends
      (its model when the app attaches or asks, `sync`; the stamped
      events), on its main thread together with its views. Remote servers
      have a replica of the workspaces with something on them.
- [x] **The server runs the model methods it owns itself**
      (`abromux_server::owned`): it answers `workspace.list`,
      `workspace.current`, `status.list` and `log.list` from its model,
      and changes it for status, progress, the log, a workspace's name,
      description and colour (`workspace.action`), the selection, the
      order (`workspace.reorder`) and a tab's name (`surface.rename`),
      whether or not the app is attached: it reads the first request on each
      control connection, changes its model, answers the caller, and has the
      app mirror the change in its views (`{"mirror":..}`, with the stamped
      events), or keeps it for when the app is back. Everything else is
      spliced to the app's handlers, which propose their changes as above.
- [x] Any client gets the model (`{"op":"model"}`) or a snapshot then every
      event (`{"op":"subscribe"}`).
- [x] The control socket (`abromux.sock`) is the server's. While the app is
      attached, each connection is handed to it and spliced to its
      handlers; while it's away, the server answers model methods from its
      state (`list-workspaces`, status/log/notification lists), keeps the
      ones that change it (status, progress, log, notifications, agent
      reports) and replays them when the app is back; view methods are
      refused (`app_closed`). One app at a time; a server without a control
      socket leaves the app binding it itself.
- [x] The server saves its state, the replica and the app's session
      (`server-state.json`). The app bootstraps from that snapshot at
      launch when it's newer than its own session file or the file is gone
      (checked: deleting `session.json` and relaunching brought every
      workspace back from the server, terminals and all); a lost workspace
      is opened again from a remote server too (phase 3).
- [x] Server-side folders (`abromux_server::folder`, the same files and
      rules as the app's Lua module): `abromux-server folder new|add|list|
      all|path|remove`, and `abromux new-workspace --host H --folder NAME`
      makes the folder on H and puts the workspace's terminals in it.

- [x] **Every model method is committed by the server.** The ones that
      make or close views (a workspace, a split, a tab, closing them, moving
      them: `owned::executed`) the server has the app carry out
      (`{"exec":..}`): the app runs its handler, which makes the views, and
      reports the result with the model change it made (`{"op":"done"}`);
      the server stamps and applies the change, publishes it, and only then
      answers the caller, whose next request waits its turn. The server
      answers the ones it owns itself, as above. So a caller never hears back
      before the server's model has the change. The app's own UI changes
      (keyboard, mouse) are proposed to the server right after they're drawn
      (`change`, within ~50 ms, one diff for a burst of renders: a
      keyboard-driven move was in the server's model 0.3 s later; no events
      while idle or while a terminal prints 300k lines).
- [x] Costs measured: through the server, `surface.create` takes 3.3 ms and
      `surface.close` 1.9 ms on the control socket, against 3.0 and 1.5 ms
      straight to the app. (A first version took 105 ms: building the model
      looked up the git branch of remote workspaces' folders, which on macOS
      wakes the `/home` automounter; the sidebar did the same every 3 s.
      Folders on another machine are no longer looked up here.)

- [x] **Other clients change the model; the app's views follow.** Any
      client sends `{"op":"change","events":[..]}` (events against the model
      it has, `abromux_model::diff`): the server stamps and applies them,
      publishes them and answers with the new `seq`, and the app
      (`follow_model`) makes its views match what another client changed:
      workspaces come, go, move and are renamed; terminal tabs open
      (attached to the server's terminal when the event names one) and
      close; the selection moves. A workspace keeps the id the client gave
      it when it's free. Browser and plugin tabs only the app makes. Views
      need the app, so with no app attached a change is refused
      (`app_closed`).
- [x] The app's proposals are throttled while it keeps redrawing: the first
      change after a quiet spell within 50 ms, then at most every 250 ms;
      building the model uses the sidebar's cached git-branch lookup.

- [x] **The app's windows are a copy of the server's model.** The layout
      follows the model whole (`rebuild_layout`): splits and their ratios,
      panes, tabs in order across panes and workspaces, the active tab. The
      views it names are kept by surface number, including a tab moved from
      another workspace or out of one being removed in the same change. The
      terminals it lacks are made, attached when the server keeps one. Pane
      ids are kept. What it no longer names is closed once the whole change
      is in. A layout that already matches is left alone.
- [x] **The server decides between the app and the others.** The app's
      own actions stay optimistic: its windows change at once, and it
      proposes the change with the model version it was made against
      (`base`). The server merges it (`control::State::merge_app`), knowing
      who last changed each workspace and when (`Source`: the app, the
      server's own methods, other clients):
      - **another client changed the workspace since:** the app's version
        is dropped; the app has been sent the client's change to follow, so
        its windows end up as the server has them;
      - **the server changed it since** (status, progress, the log, the
        name, description, colour): the app's layout goes in with those
        fields as the server has them, so an agent's status is never undone
        by an older proposal;
      - **the selection someone else moved since** stays.

      So every change, from anywhere, is ordered and decided by the server,
      and the app's windows converge to its model. Keystrokes don't wait
      for a round trip. A user's action that loses a race to another
      client's change to the same workspace (within ~50 ms) is dropped, as
      in any optimistic editor.

- [x] Costs: on the control socket, against `main` (98bac30), each
      action costs the same within 0.1 ms (new tab 4.30 vs 4.34 ms, split
      4.12 vs 4.05, new workspace 4.02 vs 4.07, select 0.06 both), and the
      CLI as a process the same (9.96 vs 10.00 ms for `abromux ping`).
      On screen (`scripts/perf.py run --full`, two runs each in alternating
      order), the drawing after each action is the same too: a new tab
      draws in 0.99 vs 1.00 ms, a split in 0.71 vs 0.71, a workspace
      switch in 2.6 vs 2.3; new tab 28.8 vs 27.3 ms, new workspace 28.1
      vs 26.8, focus a tab 7.8 vs 6.7, open a browser tab 75.6 vs 72.7.

What stays in the app is what only it can do: making the views a model
describes, and the view methods (browser automation, input, focus,
prompts).

- [x] **Browser and plugin tabs come from the model too.** A model tab
      carries a browser's `url`, and a plugin's `plugin` and saved `state`
      (as the session does), so another client can open either: the app
      makes a page in the built-in browser (whatever `browser.engine` says:
      a terminal-browser tab arranges its own panes, and this one must be
      where the model puts it) or opens the plugin with its state. Checked:
      a client's split with a terminal left and example.com right opened
      as described.

**Done when:** quitting the app leaves every workspace's state (status pills,
progress, notifications, agents' state) live in the server, and the app picks
it back up at launch. *Met:* checked in the app (status, notification and log
reported while it was closed came back on the right workspace and tab); the
replica followed a rename live on a VPS's server (`subscribe`).

### Phase 3: the app as a client of several servers

- [x] Servers by name: Settings › Servers (add, check, remove), ⌘⇧P "New
      Workspace on …" / "New Tab on …", `abromux servers`, `--host NAME`.
      In `servers.json`, not `config.json` (app versions share that file and
      refuse keys they don't know).
- [x] Several addresses per server (`also`), tried in order by terminals,
      links and checks; the first answer's host id is kept, a different
      machine at the address is reported.
- [x] A control link to every host with something of the app's on it
      (`control_link`, over ssh `ControlMaster`), reconnecting with backoff;
      a host's workspaces fade while it's away.
- [x] The sidebar groups by host: a new workspace on a server joins that
      server's group (made, named after it, if there's none), unless it's
      put in another; ⌘⇧P Group Workspaces by Server (`group by-server`)
      for older ones. ⌘P lists every host's workspaces, says which server
      each is on, and finds them by the server's name or address.
- [x] **The shared "home" list.** `abromux servers home <name>` (Settings ›
      Servers: Keep the List Here) keeps the servers on that server
      (`{"op":"servers"}`, its `servers.json`); every app with that home
      has the same list. Adding or removing one goes to the home first; the
      app's copy is brought up to date at launch (every 10 minutes after)
      and before `servers list`. The first app to make a server its home
      puts its list there; the next takes it. Checked: two configurations
      with the Docker VPS as home saw each other's additions and removals.
- [x] `abromux --server NAME …`; agents' hooks on a host reach the app
      through that host's control socket (remote shells get
      `ABROMUX_SOCKET_PATH`, `ABROMUX_BIN`, `ABROMUX_SURFACE_ID`). On a
      host without the app, `abromux-server` is the `abromux` they call
      (the whole CLI, below)
      (`hooks install`, `notify`, `set-status`, ..., `call`).
- [x] The remote server keeps the app's workspaces there (also ones the app
      lost, while their terminals run): ⌘⇧P Open Workspaces from <server>.

### Phase 4: several clients per terminal; server-side parsing

- [x] `abromux-vt` (libghostty-vt in its own crate); the server parses a
      terminal whenever no local app holds it (feature `vt`, on in the app's
      server): titles, folders, answers to the program's queries, and
      notifications printed while nobody watches, kept for the app. Clients
      coming back get the server's whole screen.
- [x] A streamed attach to a terminal a local app holds: the app is asked
      (`{"release":id}`) and streams it from its own server; the waiting
      client is served; once it leaves, the app holds it again
      (`{"reclaim":id}`). Several streamed clients each get the output, any
      may type; `take` replaces only the same machine's connection.
- [x] The app reports the titles and folders of the terminals it holds
      (`{"op":"terms"}`), which the server lists.

### Phase 5: browser panes and ports

- [x] `abromux forward <port>`: 127.0.0.1:<local> here reaches <port> on the
      workspace's host through its server (`{"op":"connect"}`); per
      workspace, saved with the session (same local port), closed with it.
- [x] `abromux forward ports`: what listens on the host.
- [x] A dev server starting on a host is offered: the app has each remote
      server watch its listening ports (`watch-ports`, a look every 3 s,
      only while asked), and a new one shows a notification and ⌘⇧P
      "Forward Port N of <server>", which forwards it in that server's
      workspace.

### Phase 6: Tailscale and other clients

- [x] `--tailnet [PORT]` (7297): on the tailnet addresses, callers
      identified by `tailscale whois`; the owner, plus `--tailnet-allow`
      logins or tags. Apps use `tailnet://host`. (The CLI rather than the
      LocalAPI socket: one less thing to get right per OS.)
- [x] `abromux-server install [--tailnet ..]`: a systemd user unit;
      `loginctl enable-linger` reminder.
- [x] `scripts/package-server.sh` (tarball, `.deb`), AUR `abromux-server`.
      `--target x86_64-unknown-linux-gnu` (with `GHOSTTY_TARGET` for
      `scripts/build-libghostty.sh`) cross-compiles, so one arm64 Linux box
      (or container) builds both: Docker's x86_64 emulation on Apple
      silicon crashes Zig. 0.44.0 shipped both, needing glibc 2.34.
- [x] A web client on the tailnet listener for a phone's browser: the
      terminals, each in xterm.js over a WebSocket streaming it.
- [x] Tried on a real tailnet (this Mac's own Tailscale node, 1.x): the
      listener came up on its 100.x and fd7a: addresses; `hello` and the web
      page answered over the MagicDNS name, with the real `tailscale whois`
      letting the owner in; the nightly app, with the server added as
      `tailnet://<name>:7397`, opened a workspace whose shell ran under it.
      From a second machine too: the nightly app on the Mac opened a
      workspace on another tailnet machine's 0.44.0 server
      (`tailnet://hermes-agent`), its shell there; that server's own app
      link (another app) was kept, a second one refused.

### Phase 7: one server everywhere, and the phone app on it

The server on a Mac (the app's own) and `abromux-server` on Linux are the
same program and serve phones the same way, so the phone app connects to
either. Phone access moves out of the app into the server; the simple web
client of Phase 6 goes, replaced by the phone app itself.

- [x] **Phone access is the server's.** `src/remote` (the phone app's
      files, `/api/ws`, push notifications, `tailscale serve`, keeping the
      machine awake) moves into abromux-server. Its settings are the
      server's own (`phone.json` beside its socket): on a Mac the app's
      `"remote"` settings and `push.json` move there once. Settings ›
      Phone Access and `abromux remote …` (now on Linux too) ask the
      server (`phone.*` methods). `/api/ws` relays to the server's control
      socket, as it relayed to the app's.
- [x] **HTTPS through `tailscale serve`, on Linux too.** The phone app is
      installed to the Home Screen and gets push notifications only from
      an `https://` page. On Linux, `tailscale serve` needs root or
      `tailscale set --operator=$USER`; the server says which when it
      can't. The `--tailnet` listener stays, for apps (`tailnet://`).
- [x] **The server answers the phone with no app.** What the phone app
      calls, from the model and the server's terminals:
      - `workspace.tree`, `group.list`, `events.subscribe` (the model's
        changes, notifications, agents), `notification.*`;
      - `surface.stream`: the screen as VT text (its parsed copy), then
        the output, in the app's stream format; `surface.own` (who sets
        the size: the phone, while no app shows it);
      - `surface.send_text`, `surface.send_key` (keys encoded for the
        terminal's modes, which the server's parser knows);
      - `workspace.create`, `surface.create`, `surface.close`: the server
        starts the shell and changes the model; an app that attaches later
        follows the model (Phase 2).
      - Only the app can: `action.*` (init.lua), the Claude chat view
        (`surface.chat`, `surface.stream --claude`), browser and plugin
        tabs. The phone app hides them when the server says there's no
        app (`/api/info`).
- [x] **With an app on the same machine** (the Mac), the server passes the
      phone's calls to it as before, so nothing a Mac phone does today is
      lost. An app linked from another machine isn't asked: a phone on a
      VPS sees that server, whether a Mac is connected or not. (The app's
      `owner`, hostname and uid, is the server's own.)
- [x] **What a phone made with no app is there when it comes.** The server
      keeps those changes and sends them to the next app to attach, as a
      client's (`applied`, from `client`): it follows them, attaching the
      server's terminals. A view stands for a model tab only if it is that
      terminal (`is_tab`), so a new workspace's own first shell, which can
      have the tab's number, doesn't take its place.
- [x] Checked: `tests/phone.rs` on `abromux-server` (with a stand-in
      `tailscale`): `tailscale serve` set up and taken down, the page for
      the owner only, the WebSocket from the page only; with no app, a
      workspace made, its terminal streamed, typed into and sized, a tab
      made and closed, the workspace gone when its shell exits. On the
      Mac, a private instance of the app: the phone through the app; the
      app quit, the server answering (the app's own terminal typed into,
      a workspace made); the app back, showing that workspace on the same
      shell with what the phone typed.
- [x] **An app follows another machine's server onto that machine.** A
      workspace a phone makes on a VPS has no host in that server's model
      (it's on the server itself); an app linked from elsewhere took that
      as its own machine and made a local shell. Changes from a link to
      another machine now put what has no host on that machine.
- [x] On the real tailnet (hermes-agent, x86_64 Ubuntu, `--tailnet` as a
      systemd service): `abromux remote enable` set up `tailscale serve`
      on :8443; from the Mac, over HTTPS with Tailscale's certificate, the
      page, `/api/info` and the WebSocket: the tree in ~55 ms, a workspace
      made, a terminal streamed, sized and typed into, its echo back 70 ms
      after Enter, with a Mac app linked from another machine (not asked).
      Found there: a server whose model's selection is another server's
      workspace crashed on a method with no workspace given (a Phase 2
      `unwrap`); fixed, with a test.

## Decided along the way

- **TERM on hosts:** `xterm-256color`, the same as local terminals (the
  app's shells use it too); nothing to install on a host.
- **The `abromux` CLI on a host without the app: the whole of it.** The CLI
  is its own crate (`crates/abromux-cli`), which the app and
  `abromux-server` both run; the binary adds a `Host` (its control socket,
  and commands of its own). On a host, `abromux` (`abromux-server` linked
  as it) talks to the server's control socket. The server answers the
  model's methods and passes the rest to the app over its link, so
  `new-split`, `send`, `read-screen`, `browser open`, `tree` and the rest
  work as they do on the Mac, and act on the app's windows wherever it is.
  A command run there means that machine: a new workspace with no host
  opens on it (`serve`'s `origin`, and the same for an `exec`).
  - What needs the app on the same machine says so instead of being
    unknown: `edit`, `config`, `markdown`, `do` (Lua), `remote`,
    `default-app`, local `diff`.
  - The server's own commands: `folder`, `install`, `serve`, `--stdio`.
    `call <method> [json]` stays as `rpc`.
  - What that took: dialing a server (`Endpoint`, ssh, the tailnet) moved
    from abromux-term to `abromux_core::dial`, which the CLI's `--server`
    and `--host --folder` use; the method table (`api`), `servers` and
    `skills` moved into the CLI crate; `is_model_method` and the folder
    `slug` moved to abromux-core.
  - Checked on the Docker VPS against the nightly: `version`, `ping`,
    `identify`, `list-workspaces`, `tree`, `new-split`, `new-workspace`
    (its shell on the VPS), `browser open`, `notify`, `set-status`,
    `log`, `folder`, `call`, `rpc`; `edit` said it needs the app.
- **The phone:** at first the Mac's phone access (the app's) and the
  server's web client served different machines. Replaced by Phase 7: one
  phone app, served by every server.
- **Multi-user servers** (Rex's login server): out of scope; one server per
  user account, which is what ssh and Tailscale identity give.

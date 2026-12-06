# AbroMux for iPhone

A native client for abromux's phone access (docs/guide.md, "The iPhone
app"): SwiftUI, with [SwiftTerm](https://github.com/migueldeicaza/SwiftTerm)
drawing the terminals. It speaks the web app's protocol: one WebSocket to
`/api/ws` per server, carrying control-socket calls and subscriptions.

## Build

Open `AbroMux.xcodeproj` in Xcode, pick your team under Signing &
Capabilities (the project says `S3UW7WCAX6`), and run the AbroMux scheme on
a device or simulator. The bundle id is `dev.abromux.phone`; change it if
your team can't have it. Push needs the Push Notifications capability,
which automatic signing adds for the `aps-environment` entitlement.

SwiftTerm is pinned to 1.18.x: 1.19 adds a build-tool plugin, which Xcode
asks you to trust before it builds.

From the command line (a simulator build, unsigned):

    xcodebuild -project ios/AbroMux.xcodeproj -scheme AbroMux \
      -destination 'generic/platform=iOS Simulator' CODE_SIGNING_ALLOWED=NO build

## Files

- `Connection.swift`: the WebSocket, calls and subscriptions, reconnecting.
- `Servers.swift`: the servers (kept in UserDefaults) and each one's
  workspaces, notifications, uploads and push registration.
- `TerminalScreen.swift`: a terminal (`surface.stream` into SwiftTerm,
  typing as `surface.send_text` / `send_key`, its size with `surface.own`).
- `PaletteView.swift`: the command palette (the app's actions, the server's
  `command.list`, `init.lua`'s `action.list`, tabs and workspaces).
- `RootView.swift`, `WorkspaceScreen.swift`: the sidebar and a workspace.
- `AbroMuxApp.swift`: the app, and APNs registration.

## UI test

`AbroMuxUITests` drives the app against a live server: it types into a
terminal, and makes a workspace folder from the palette. It's skipped unless
told where one is. A test server with phone access, without Tailscale:

    # the server, with a stand-in `tailscale` (see crates/abromux-server/tests/phone.rs)
    ABROMUX_TAILSCALE=/path/to/fake-tailscale abromux-server serve --no-idle-exit --socket /tmp/rig/server.sock
    # with /tmp/rig/phone.json: {"enabled":true,"port":18555}

and something in front of it that adds `Tailscale-User-Login` (and
`X-Forwarded-Host` matching the app's Origin), as `tailscale serve` does.
Then:

    TEST_RUNNER_ABROMUX_TEST_SERVER=http://127.0.0.1:18556/ \
    TEST_RUNNER_ABROMUX_TEST_WORKSPACE=workspace:1 \
    TEST_RUNNER_ABROMUX_TEST_MARKER=/tmp/rig/typed \
    xcodebuild -project ios/AbroMux.xcodeproj -scheme AbroMux \
      -destination 'platform=iOS Simulator,name=<a simulator>' CODE_SIGNING_ALLOWED=NO test

The test types `echo typed-on-the-iphone > $MARKER` into the workspace's
terminal; the file says it arrived.

import SwiftUI

/// The command palette: the app's own actions, the server's commands
/// (`command.list`, run in the server), init.lua's actions when an app is
/// on that machine, and every workspace and tab to jump to.
struct PaletteView: View {
    @EnvironmentObject var app: AppModel
    @Environment(\.dismiss) var dismiss
    @State private var query = ""
    @State private var commands: [ServerCommand] = []
    @State private var actions: [(name: String, title: String)] = []
    @State private var loading = true
    @State private var asking: ServerCommand?
    @State private var answer = ""
    @State private var confirming: (ServerCommand, String?)?
    @FocusState private var searchFocused: Bool

    private var session: ServerSession? { app.current ?? app.servers.first.flatMap { app.session($0.id) } }
    private var workspaceRef: String? { app.place?.workspace }
    private var surfaceRef: String? {
        guard let w = workspaceRef, let ws = session?.workspace(w) else { return nil }
        if let s = app.tabs[w], ws.surfaces.contains(where: { $0.ref == s }) { return s }
        return ws.activeSurface?.ref
    }

    struct Entry: Identifiable {
        let id: String
        let title: String
        let subtitle: String?
        let section: String
        let symbol: String
        let run: () -> Void
    }

    var body: some View {
        NavigationStack {
            Group {
                if let cmd = asking {
                    InputStep(cmd: cmd, answer: $answer) { value in
                        asking = nil
                        go(cmd, input: value)
                    } cancel: { asking = nil }
                } else {
                    list
                }
            }
            .navigationTitle(asking?.title ?? "Commands")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Close") { dismiss() } } }
        }
        .task { await load() }
        .alert(confirming?.0.title ?? "", isPresented: Binding(get: { confirming != nil }, set: { if !$0 { confirming = nil } })) {
            Button("Run", role: .destructive) {
                if let (cmd, input) = confirming { run(cmd, input: input) }
                confirming = nil
            }
            Button("Cancel", role: .cancel) { confirming = nil }
        } message: { Text(confirming?.0.confirm ?? "") }
    }

    private var list: some View {
        List {
            ForEach(sections, id: \.0) { name, entries in
                Section(name) {
                    ForEach(entries) { e in
                        Button {
                            e.run()
                        } label: {
                            HStack(spacing: 10) {
                                Image(systemName: e.symbol).frame(width: 22).foregroundStyle(.secondary)
                                VStack(alignment: .leading, spacing: 1) {
                                    Text(e.title).foregroundStyle(.primary)
                                    if let s = e.subtitle {
                                        Text(s).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if loading { HStack { Spacer(); ProgressView(); Spacer() } }
        }
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search commands, workspaces, tabs")
        .autocorrectionDisabled()
        .textInputAutocapitalization(.never)
    }

    private func load() async {
        guard let s = session else { return loading = false }
        async let c = s.commands(workspace: workspaceRef, surface: surfaceRef)
        async let a = s.actions()
        commands = await c
        actions = await a
        loading = false
    }

    private var entries: [Entry] {
        var out: [Entry] = []
        let inTerminal = surfaceRef != nil
        func act(_ id: String, _ title: String, _ symbol: String, _ a: PaletteAction) {
            out.append(Entry(id: "app.\(id)", title: title, subtitle: nil, section: "Terminal", symbol: symbol) {
                dismiss()
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) {
                    NotificationCenter.default.post(name: .paletteAction, object: a)
                }
            })
        }
        if inTerminal {
            act("photo", "Insert Photo…", "photo", .insertPhoto)
            act("file", "Insert File…", "doc", .insertFile)
            act("paste", "Paste", "doc.on.clipboard", .paste)
            act("esc", "Send Escape", "escape", .key("escape"))
            act("fit", "Fit Terminal to Phone", "arrow.down.right.and.arrow.up.left", .fitToPhone)
            act("zoomin", "Increase Font Size", "textformat.size.larger", .zoomIn)
            act("zoomout", "Decrease Font Size", "textformat.size.smaller", .zoomOut)
            act("zoomreset", "Reset Font Size", "textformat.size", .zoomReset)
            act("next", "Show Next Tab", "chevron.right", .nextTab)
            act("prev", "Show Previous Tab", "chevron.left", .previousTab)
        }
        for c in commands {
            out.append(Entry(id: "cmd.\(c.id)", title: c.title, subtitle: c.description, section: c.group,
                             symbol: symbol(c)) { start(c) })
        }
        for a in actions {
            out.append(Entry(id: "lua.\(a.name)", title: a.title, subtitle: "init.lua", section: "Actions",
                             symbol: "curlybraces") { runAction(a.name) })
        }
        // Where to go: tabs here, then every workspace.
        if let s = session, let w = workspaceRef, let ws = s.workspace(w) {
            for t in ws.surfaces where t.ref != surfaceRef {
                out.append(Entry(id: "tab.\(t.ref)", title: t.title.isEmpty ? t.type : t.title,
                                 subtitle: tilde(t.cwd), section: "Tabs", symbol: t.symbol) {
                    app.selectTab(t.ref, in: w)
                    dismiss()
                })
            }
        }
        for c in app.servers {
            guard let s = app.session(c.id) else { continue }
            for w in s.workspaces where w.ref != workspaceRef || s.id != app.place?.server {
                let sub = [app.servers.count > 1 ? c.name : nil, s.groupName(w.group), w.branch ?? tilde(w.cwd)]
                    .compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
                out.append(Entry(id: "ws.\(c.id).\(w.ref)", title: w.name, subtitle: sub, section: "Workspaces",
                                 symbol: w.home != nil ? "folder" : "rectangle.stack") {
                    app.open(server: s.id, workspace: w.ref)
                    dismiss()
                })
            }
        }
        out.append(Entry(id: "app.notes", title: "Notifications", subtitle: nil, section: "App", symbol: "bell") {
            dismiss()
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) { app.showNotifications = true }
        })
        out.append(Entry(id: "app.settings", title: "Settings…", subtitle: nil, section: "App", symbol: "gearshape") {
            dismiss()
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) { app.showSettings = true }
        })
        out.append(Entry(id: "app.add", title: "Add Server…", subtitle: nil, section: "App", symbol: "server.rack") {
            dismiss()
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) { app.showAddServer = true }
        })
        if let s = session {
            out.append(Entry(id: "app.reconnect", title: "Reconnect to \(s.config.name)", subtitle: nil, section: "App",
                             symbol: "arrow.clockwise") {
                s.connection.wake()
                s.refresh()
                dismiss()
            })
        }
        return out
    }

    /// Matching entries, by section in this order (search: every word in
    /// the title or subtitle).
    private var sections: [(String, [Entry])] {
        let words = query.lowercased().split(separator: " ")
        let found = entries.filter { e in
            let hay = (e.title + " " + (e.subtitle ?? "") + " " + e.section).lowercased()
            return words.allSatisfy { hay.contains($0) }
        }
        let order = ["Terminal", "Tab", "Commands", "Project", "Workspace", "Actions", "Tabs", "Workspaces", "App"]
        var out: [(String, [Entry])] = []
        for name in order {
            let items = found.filter { $0.section == name }
            if !items.isEmpty { out.append((name, items)) }
        }
        let rest = Dictionary(grouping: found.filter { !order.contains($0.section) }, by: \.section)
        for (k, v) in rest.sorted(by: { $0.key < $1.key }) { out.append((k, v)) }
        return out
    }

    private func symbol(_ c: ServerCommand) -> String {
        switch c.id {
        case "workspace.new": return "plus.rectangle.on.rectangle"
        case "workspace.folder.new": return "folder.badge.plus"
        case "workspace.folder.clean_up": return "trash"
        case "workspace.close", "tab.close": return "xmark.square"
        case "workspace.rename", "tab.rename": return "pencil"
        case "workspace.describe": return "text.alignleft"
        case "workspace.group", "workspace.ungroup": return "rectangle.3.group"
        case "tab.new": return "plus.rectangle"
        case "tab.new.claude": return "sparkles"
        case "terminal.clear": return "clear"
        case "terminal.interrupt": return "stop.circle"
        default: return c.group == "Project" ? "hammer" : "chevron.right.square"
        }
    }

    private func start(_ c: ServerCommand) {
        if c.prompt != nil {
            answer = c.value ?? ""
            asking = c
        } else {
            go(c, input: nil)
        }
    }

    private func go(_ c: ServerCommand, input: String?) {
        if c.confirm != nil { confirming = (c, input) } else { run(c, input: input) }
    }

    private func run(_ c: ServerCommand, input: String?) {
        guard let s = session else { return }
        let (w, t) = (workspaceRef, surfaceRef)
        dismiss()
        Task {
            do {
                let r = try await s.run(c, input: input, workspace: w, surface: t)
                // Something made: go there.
                let made = r["ref"].text
                let ws = made.flatMap { $0.hasPrefix("workspace:") ? $0 : nil } ?? r["workspace"].text
                let tab = r["surface"].text ?? made.flatMap { $0.hasPrefix("surface:") ? $0 : nil }
                if c.id.hasPrefix("workspace.") || c.id.hasPrefix("tab.new"), let ws {
                    try? await Task.sleep(for: .milliseconds(300))
                    s.refresh()
                    app.open(server: s.id, workspace: ws, surface: tab)
                }
            } catch {
                app.say(error.localizedDescription)
            }
        }
    }

    private func runAction(_ name: String) {
        guard let s = session else { return }
        var p: [String: JSON] = ["action": .string(name), "origin": "phone"]
        if let w = workspaceRef { p["args"] = ["workspace": .string(w)] }
        dismiss()
        Task {
            do { _ = try await s.connection.call("action.run", .object(p)) } catch { app.say(error.localizedDescription) }
            s.refreshSoon()
        }
    }
}

/// A command's input: text, or a choice (with "Other…" for a new value).
struct InputStep: View {
    let cmd: ServerCommand
    @Binding var answer: String
    let done: (String) -> Void
    let cancel: () -> Void
    @FocusState private var focused: Bool

    var body: some View {
        Form {
            if let choices = cmd.choices, !choices.isEmpty {
                Section(cmd.prompt ?? "") {
                    ForEach(choices, id: \.self) { c in
                        Button(c) { done(c) }
                    }
                }
            }
            if cmd.choices == nil || cmd.other {
                Section(cmd.choices == nil ? (cmd.prompt ?? "") : "New") {
                    TextField(cmd.prompt ?? "", text: $answer)
                        .focused($focused)
                        .submitLabel(.done)
                        .onSubmit { submit() }
                    Button("Done", action: submit)
                        .disabled(answer.trimmingCharacters(in: .whitespaces).isEmpty && cmd.id != "workspace.describe")
                }
            }
            if let d = cmd.description { Section { Text(d).font(.caption).foregroundStyle(.secondary) } }
        }
        .onAppear { if cmd.choices == nil { focused = true } }
        .toolbar { ToolbarItem(placement: .topBarTrailing) { Button("Back", action: cancel) } }
    }

    private func submit() {
        let v = answer.trimmingCharacters(in: .whitespacesAndNewlines)
        if v.isEmpty && cmd.id != "workspace.describe" { return }
        done(v)
    }
}

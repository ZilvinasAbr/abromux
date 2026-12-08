import SwiftUI

/// The servers and their workspaces beside (or, on an iPhone, before) the
/// workspace that's open.
struct RootView: View {
    @EnvironmentObject var app: AppModel
    @State private var column = NavigationSplitViewVisibility.automatic
    /// On an iPhone: the list or the workspace.
    @State private var compactColumn = NavigationSplitViewColumn.detail
    /// The list's highlighted row. On an iPhone it clears when you go back
    /// to the list, as in the system's apps: a row still selected there
    /// didn't open again when tapped, so the terminal never showed until
    /// another workspace was picked first.
    @State private var selection: Place?
    @Environment(\.horizontalSizeClass) private var size

    var body: some View {
        NavigationSplitView(columnVisibility: $column, preferredCompactColumn: $compactColumn) {
            Sidebar(selection: $selection)
                .navigationTitle("AbroMux")
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button { app.showAddServer = true } label: { Image(systemName: "plus") }
                            .accessibilityLabel("Add Server")
                    }
                    ToolbarItem(placement: .topBarLeading) {
                        Button { app.showSettings = true } label: { Image(systemName: "gearshape") }
                            .accessibilityLabel("Settings")
                    }
                    ToolbarItem(placement: .topBarLeading) {
                        Button { app.showPalette = true } label: { Image(systemName: "command") }
                            .accessibilityLabel("Command Palette")
                    }
                }
        } detail: {
            if let place = app.place, let s = app.session(place.server) {
                WorkspaceScreen(session: s, ref: place.workspace)
                    .id(place)
            } else {
                ContentUnavailableView(
                    app.servers.isEmpty ? "Add a Server" : "No Workspace",
                    systemImage: app.servers.isEmpty ? "server.rack" : "rectangle.stack",
                    description: Text(app.servers.isEmpty
                        ? "On the Mac or Linux host: `abromux remote enable`, then add the URL it prints."
                        : "Pick a workspace.")
                )
            }
        }
        .sheet(isPresented: $app.showAddServer) { AddServerView() }
        .sheet(isPresented: $app.showPalette) { PaletteView() }
        .sheet(isPresented: $app.showNotifications) { NotificationsView() }
        .sheet(isPresented: $app.showSettings) { SettingsView() }
        .overlay(alignment: .bottom) {
            if let t = app.toast {
                Text(t)
                    .font(.callout)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 10)
                    .background(.thinMaterial, in: Capsule())
                    .padding(.bottom, 60)
                    .transition(.opacity)
                    .onTapGesture { app.toast = nil }
            }
        }
        .animation(.easeOut(duration: 0.2), value: app.toast)
        .onAppear {
            if app.servers.isEmpty { app.showAddServer = true }
            selection = app.place
            if app.place == nil { compactColumn = .sidebar }
        }
        // A row tapped: open it.
        .onChange(of: selection) { _, p in
            guard let p else { return }
            if p != app.place { app.open(server: p.server, workspace: p.workspace) }
            compactColumn = .detail
        }
        // Opened some other way (the palette, a notification): show it.
        .onChange(of: app.place) { _, p in
            selection = p
            if p != nil { compactColumn = .detail }
        }
        .onChange(of: compactColumn) { _, c in
            if size == .compact, c == .sidebar { selection = nil }
        }
    }
}

struct Sidebar: View {
    @EnvironmentObject var app: AppModel
    @Binding var selection: Place?

    var body: some View {
        List(selection: $selection) {
            ForEach(app.servers) { c in
                if let s = app.session(c.id) {
                    ServerSection(session: s)
                }
            }
        }
        .listStyle(.sidebar)
        .refreshable { for c in app.servers { app.session(c.id)?.refresh() } }
    }
}

struct ServerSection: View {
    @EnvironmentObject var app: AppModel
    @ObservedObject var session: ServerSession
    @ObservedObject var connection: Connection
    @State private var renaming = false
    @State private var newName = ""

    init(session: ServerSession) {
        self.session = session
        connection = session.connection
    }

    var body: some View {
        Section {
            ForEach(grouped, id: \.0) { group, items in
                if let group {
                    Text(group).font(.caption).foregroundStyle(.secondary).padding(.top, 4)
                }
                ForEach(items) { w in
                    WorkspaceRow(w: w)
                        .tag(Place(server: session.id, workspace: w.ref))
                }
            }
            if session.loaded && session.workspaces.isEmpty {
                Text("No workspaces").foregroundStyle(.secondary)
            }
        } header: {
            HStack(spacing: 6) {
                Circle().fill(dot).frame(width: 7, height: 7)
                Text(session.config.name)
                Spacer()
                if session.unreadCount > 0 {
                    Button { app.showNotifications = true } label: {
                        Label("\(session.unreadCount)", systemImage: "bell.badge").labelStyle(.titleAndIcon)
                    }
                    .font(.caption)
                }
                Menu {
                    Button("Rename…") { newName = session.config.name; renaming = true }
                    Button("Reconnect") { connection.wake() }
                    Button("Remove", role: .destructive) { app.remove(session.id) }
                } label: { Image(systemName: "ellipsis.circle") }
            }
        }
        .alert("Rename Server", isPresented: $renaming) {
            TextField("Name", text: $newName)
            Button("Rename") { app.rename(session.id, to: newName) }
            Button("Cancel", role: .cancel) {}
        }
    }

    private var dot: Color {
        switch connection.state {
        case .up: return .green
        case .connecting: return .orange
        case .down: return .red
        }
    }

    /// Ungrouped first, then each group, as the Mac's sidebar.
    private var grouped: [(String?, [Workspace])] {
        var out: [(String?, [Workspace])] = []
        let loose = session.workspaces.filter { $0.group == nil }
        if !loose.isEmpty { out.append((nil, loose)) }
        for g in session.groups {
            let items = session.workspaces.filter { $0.group == g.ref }
            if !items.isEmpty { out.append((g.name, items)) }
        }
        let known = Set(session.groups.map(\.ref))
        let orphans = session.workspaces.filter { $0.group != nil && !known.contains($0.group!) }
        if !orphans.isEmpty { out.append(("Other", orphans)) }
        return out
    }
}

struct WorkspaceRow: View {
    let w: Workspace

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
                if w.home != nil { Image(systemName: "folder").font(.caption).foregroundStyle(.secondary) }
                Text(w.name).lineLimit(1)
                Spacer(minLength: 4)
                if w.needsInput {
                    Image(systemName: "exclamationmark.bubble.fill").foregroundStyle(.orange)
                } else if w.running {
                    ProgressView().controlSize(.mini)
                }
                if w.unread > 0 {
                    Text("\(w.unread)").font(.caption2.bold()).padding(.horizontal, 6).padding(.vertical, 2)
                        .background(Color.accentColor, in: Capsule()).foregroundStyle(.white)
                }
            }
            if let sub = subtitle {
                Text(sub).font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            if let p = w.progress {
                ProgressView(value: min(1, max(0, p))).controlSize(.mini)
            }
        }
    }

    private var subtitle: String? {
        var parts: [String] = []
        if let b = w.branch { parts.append(b) }
        let pills = w.status.filter { !$0.value.isEmpty }.map { "\($0.key): \($0.value)" }
        parts.append(contentsOf: pills.prefix(2))
        if parts.isEmpty, let d = w.description { parts.append(d) }
        if parts.isEmpty, let c = w.cwd { parts.append(tilde(c)) }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
}

struct AddServerView: View {
    @EnvironmentObject var app: AppModel
    @Environment(\.dismiss) var dismiss
    @State private var address = ""
    @State private var name = ""
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("https://my-mac.tailnet.ts.net:8443", text: $address)
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    TextField("Name (optional)", text: $name)
                } footer: {
                    Text("Run `abromux remote enable` on the Mac or Linux host and use the URL it prints. This iPhone needs Tailscale on, signed in as a user that server allows.")
                }
                if let error { Section { Text(error).foregroundStyle(.red) } }
            }
            .navigationTitle("Add Server")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) { Button("Add", action: add).disabled(address.isEmpty) }
            }
        }
    }

    private func add() {
        var a = address.trimmingCharacters(in: .whitespacesAndNewlines)
        if !a.contains("://") { a = "https://" + a }
        guard var c = URLComponents(string: a), let host = c.host, !host.isEmpty else {
            error = "That isn't a URL."
            return
        }
        // A bare tailnet name: the phone app's default port.
        if c.port == nil && c.scheme == "https" && !a.contains(":443") { c.port = 8443 }
        c.path = "/"
        guard let url = c.url else { return }
        let n = name.trimmingCharacters(in: .whitespaces)
        app.add(name: n.isEmpty ? String(host.split(separator: ".").first ?? Substring(host)) : n, url: url)
        dismiss()
    }
}

struct NotificationsView: View {
    @EnvironmentObject var app: AppModel
    @Environment(\.dismiss) var dismiss

    var body: some View {
        NavigationStack {
            List {
                ForEach(app.servers) { c in
                    if let s = app.session(c.id), !s.notes.isEmpty {
                        NotesSection(session: s) { note in
                            if let w = note.workspace { app.open(server: s.id, workspace: w, surface: note.surface) }
                            dismiss()
                        }
                    }
                }
            }
            .overlay {
                if app.servers.allSatisfy({ app.session($0.id)?.notes.isEmpty ?? true }) {
                    ContentUnavailableView("No Notifications", systemImage: "bell.slash")
                }
            }
            .navigationTitle("Notifications")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } } }
        }
    }
}

struct NotesSection: View {
    @ObservedObject var session: ServerSession
    let open: (Note) -> Void

    var body: some View {
        Section(session.config.name) {
            ForEach(session.notes.reversed()) { n in
                Button { open(n) } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        HStack {
                            Text(n.title).font(.subheadline.bold()).foregroundStyle(.primary)
                            Spacer()
                            Text(age(n.age)).font(.caption).foregroundStyle(.secondary)
                        }
                        if !n.body.isEmpty { Text(n.body).font(.caption).foregroundStyle(.secondary).lineLimit(3) }
                        if let w = n.workspace.flatMap(session.workspace) {
                            Text(w.name).font(.caption2).foregroundStyle(.tertiary)
                        }
                    }
                }
            }
            Button("Clear", role: .destructive) {
                Task {
                    _ = try? await session.connection.call("notification.clear")
                    session.refresh()
                }
            }
        }
    }

    private func age(_ s: Int) -> String {
        if s < 60 { return "now" }
        if s < 3600 { return "\(s / 60)m" }
        if s < 86400 { return "\(s / 3600)h" }
        return "\(s / 86400)d"
    }
}

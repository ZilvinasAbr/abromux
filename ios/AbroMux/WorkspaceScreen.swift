import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// The terminals made for a workspace's tabs, kept while it's open.
@MainActor
final class Terminals: ObservableObject {
    private var made: [String: TerminalController] = [:]

    func controller(_ session: ServerSession, _ surface: String) -> TerminalController {
        if let c = made[surface] { return c }
        let c = TerminalController(session: session, surface: surface)
        made[surface] = c
        return c
    }

    /// Tabs no longer in the workspace stop streaming.
    func keep(_ surfaces: Set<String>) {
        for (s, c) in made where !surfaces.contains(s) {
            c.detach()
            made[s] = nil
        }
    }

    func stopAll() {
        for c in made.values { c.detach() }
        made.removeAll()
    }
}

/// A workspace: its tabs along the top, the one picked below.
struct WorkspaceScreen: View {
    @EnvironmentObject var app: AppModel
    @ObservedObject var session: ServerSession
    let ref: String
    @StateObject private var terminals = Terminals()
    @State private var photo: PhotosPickerItem?
    @State private var pickingPhoto = false
    @State private var pickingFile = false
    @State private var uploading: Double?
    @State private var renamingTab: Surface?
    @State private var newTabName = ""
    @State private var closingTab: Surface?

    private var workspace: Workspace? { session.workspace(ref) }

    private var surfaceRef: String? {
        guard let w = workspace else { return nil }
        if let s = app.tabs[ref], w.surfaces.contains(where: { $0.ref == s }) { return s }
        return w.activeSurface?.ref
    }

    private var surface: Surface? { workspace?.surfaces.first { $0.ref == surfaceRef } }

    var body: some View {
        VStack(spacing: 0) {
            if let w = workspace {
                TabStrip(workspace: w, selected: surfaceRef) { app.selectTab($0, in: ref) } add: {
                    newTab()
                } rename: { s in
                    newTabName = s.title
                    renamingTab = s
                } close: { s in
                    closingTab = s
                }
                Divider()
                content
            } else if session.loaded {
                ContentUnavailableView("Workspace Closed", systemImage: "rectangle.slash",
                                       description: Text("It's no longer on \(session.config.name)."))
            } else {
                ProgressView()
            }
        }
        .navigationTitle(workspace?.name ?? "")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar { toolbar }
        .photosPicker(isPresented: $pickingPhoto, selection: $photo, matching: .any(of: [.images, .videos]))
        .fileImporter(isPresented: $pickingFile, allowedContentTypes: [.item]) { result in
            if case .success(let url) = result { sendFile(url) }
        }
        .onChange(of: photo) { _, item in
            guard let item else { return }
            photo = nil
            sendPhoto(item)
        }
        .onChange(of: workspace?.surfaces.map(\.ref) ?? []) { _, refs in terminals.keep(Set(refs)) }
        .onDisappear { terminals.stopAll() }
        .onReceive(NotificationCenter.default.publisher(for: .paletteAction)) { n in
            guard let a = n.object as? PaletteAction else { return }
            handle(a)
        }
        .alert("Rename Tab", isPresented: Binding(get: { renamingTab != nil }, set: { if !$0 { renamingTab = nil } })) {
            TextField("Name", text: $newTabName)
            Button("Rename") { if let s = renamingTab { tabCommand("tab.rename", s, input: newTabName) } }
            Button("Cancel", role: .cancel) {}
        }
        .confirmationDialog(closingTitle,
                            isPresented: Binding(get: { closingTab != nil }, set: { if !$0 { closingTab = nil } }),
                            titleVisibility: .visible) {
            Button("Close Tab", role: .destructive) { if let s = closingTab { tabCommand("tab.close", s) } }
        } message: {
            Text("Its shell ends, and whatever runs in it.")
        }
        .overlay(alignment: .top) {
            if let u = uploading {
                ProgressView(value: u) { Text("Sending to \(session.config.name)…").font(.caption) }
                    .padding(10)
                    .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 10))
                    .padding()
            }
        }
    }

    @ViewBuilder private var content: some View {
        if let s = surface {
            if s.isTerminal && !s.unavailable {
                let c = terminals.controller(session, s.ref)
                TerminalPane(controller: c)
                    .id(s.ref)
            } else {
                ContentUnavailableView(
                    s.unavailable ? "Not on This Server" : "A \(s.type.capitalized) Tab",
                    systemImage: s.symbol,
                    description: Text(s.unavailable
                        ? "This terminal runs on another machine; add that machine's server to open it."
                        : "Open it on the Mac. The iPhone app shows terminals.")
                )
            }
        } else {
            ContentUnavailableView("No Tabs", systemImage: "rectangle.dashed")
        }
    }

    @ToolbarContentBuilder private var toolbar: some ToolbarContent {
        ToolbarItemGroup(placement: .topBarTrailing) {
            Menu {
                Button { pickingPhoto = true } label: { Label("Insert Photo…", systemImage: "photo") }
                Button { pickingFile = true } label: { Label("Insert File…", systemImage: "doc") }
                Divider()
                Button { newTab() } label: { Label("New Terminal Tab", systemImage: "plus.rectangle") }
                Button { app.showNotifications = true } label: { Label("Notifications", systemImage: "bell") }
            } label: { Image(systemName: "paperclip") }
            Button { app.showPalette = true } label: { Image(systemName: "command") }
                .accessibilityLabel("Command Palette")
        }
    }

    private func newTab() {
        Task {
            do {
                let r = try await session.connection.call("surface.create", [
                    "workspace": .string(ref), "type": "terminal", "focus": false,
                ])
                if let s = r["ref"].text { app.selectTab(s, in: ref) }
                session.refreshSoon()
            } catch { app.say(error.localizedDescription) }
        }
    }

    private var closingTitle: String {
        guard let s = closingTab else { return "" }
        return s.title.isEmpty ? "Close this tab?" : "Close “\(s.title)”?"
    }

    /// A tab's command from the server's palette, for that tab.
    private func tabCommand(_ id: String, _ s: Surface, input: String? = nil) {
        var p: [String: JSON] = ["command": .string(id), "workspace": .string(ref), "surface": .string(s.ref)]
        if let input { p["input"] = .string(input) }
        Task {
            do {
                _ = try await session.connection.call("command.run", .object(p))
                session.refreshSoon()
            } catch { app.say(error.localizedDescription) }
        }
    }

    private func current() -> TerminalController? {
        guard let s = surface, s.isTerminal, !s.unavailable else { return nil }
        return terminals.controller(session, s.ref)
    }

    private func handle(_ a: PaletteAction) {
        switch a {
        case .insertPhoto: pickingPhoto = true
        case .insertFile: pickingFile = true
        case .fitToPhone: current()?.claim(take: true)
        case .zoomIn: current().map { $0.zoom = min(10, $0.zoom + 1) }
        case .zoomOut: current().map { $0.zoom = max(-4, $0.zoom - 1) }
        case .zoomReset: current().map { $0.zoom = 0 }
        case .newTab: newTab()
        case .nextTab, .previousTab:
            guard let w = workspace, let i = w.surfaces.firstIndex(where: { $0.ref == surfaceRef }) else { return }
            let n = w.surfaces.count
            let j = a == .nextTab ? (i + 1) % n : (i - 1 + n) % n
            app.selectTab(w.surfaces[j].ref, in: ref)
        case .key(let k): current()?.key(k)
        case .paste: current()?.paste()
        }
    }

    private func sendPhoto(_ item: PhotosPickerItem) {
        Task {
            guard let data = try? await item.loadTransferable(type: Data.self) else {
                return app.say("Couldn't read that photo.")
            }
            let type = item.supportedContentTypes.first
            let ext = type?.preferredFilenameExtension ?? "jpg"
            let stamp = Int(Date().timeIntervalSince1970)
            await upload(data, name: "photo-\(stamp).\(ext)")
        }
    }

    private func sendFile(_ url: URL) {
        let ok = url.startAccessingSecurityScopedResource()
        defer { if ok { url.stopAccessingSecurityScopedResource() } }
        guard let data = try? Data(contentsOf: url) else { return app.say("Couldn't read that file.") }
        Task { await upload(data, name: url.lastPathComponent) }
    }

    private func upload(_ data: Data, name: String) async {
        let target = current()
        uploading = 0
        defer { uploading = nil }
        do {
            let path = try await session.upload(data, name: name) { p in uploading = p }
            if let target {
                target.typePath(path)
            } else {
                UIPasteboard.general.string = path
                app.say("Sent: \(tilde(path)) (copied)")
            }
        } catch {
            app.say(error.localizedDescription)
        }
    }
}

/// The terminal with its notes (closed, sized elsewhere).
struct TerminalPane: View {
    @ObservedObject var controller: TerminalController

    var body: some View {
        TerminalScreen(controller: controller)
            .background(Color(uiColor: controller.background).ignoresSafeArea(edges: .bottom))
            .sheet(item: $controller.selecting) { item in
                SelectTextView(item: item, background: controller.background, foreground: controller.foreground)
            }
            .overlay(alignment: .top) {
                ConnectionNote(connection: controller.session.connection)
            }
            .overlay(alignment: .top) {
                if let n = controller.note {
                    Text(n).font(.caption).padding(8).background(.thinMaterial, in: Capsule()).padding(6)
                }
            }
            .overlay(alignment: .topTrailing) {
                if controller.sizedElsewhere {
                    Button { controller.claim(take: true) } label: {
                        Label("Fit to Phone", systemImage: "arrow.down.right.and.arrow.up.left")
                            .font(.caption)
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .padding(6)
                }
            }
            .overlay(alignment: .bottomTrailing) {
                // With the keyboard down: where it comes back from (a tap
                // on the terminal does too).
                if !keyboardUp {
                    Button {
                        _ = controller.view?.becomeFirstResponder()
                    } label: {
                        Image(systemName: "keyboard")
                            .font(.system(size: 17, weight: .medium))
                            .frame(width: 46, height: 46)
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(.primary)
                    .modifier(GlassCircle())
                    .padding(14)
                    .transition(.scale(scale: 0.6).combined(with: .opacity))
                    .accessibilityLabel("Show Keyboard")
                }
            }
            .animation(.snappy(duration: 0.25), value: keyboardUp)
            .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)) { _ in
                keyboardUp = true
            }
            .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)) { _ in
                keyboardUp = false
            }
    }

    @State private var keyboardUp = false
}

/// Liquid Glass where there is (iOS 26), a material circle before.
private struct GlassCircle: ViewModifier {
    func body(content: Content) -> some View {
        if #available(iOS 26.0, *) {
            content.glassEffect(.regular.interactive(), in: Circle())
        } else {
            content.background(.regularMaterial, in: Circle()).shadow(color: .black.opacity(0.25), radius: 6, y: 2)
        }
    }
}

/// Over the terminal while its server is out of reach: it's still the last
/// screen it showed, and it comes back on its own.
struct ConnectionNote: View {
    @ObservedObject var connection: Connection
    /// Not up for a moment: a quick reconnect shows nothing.
    @State private var shown = false

    var body: some View {
        ZStack {
            if shown {
                Button { connection.wake() } label: {
                    Label { Text("Reconnecting…") } icon: { ProgressView().controlSize(.mini) }
                }
                .buttonStyle(.plain)
                .modifier(NotePill())
                .accessibilityHint("Tries again now")
            }
        }
        .animation(.easeInOut(duration: 0.2), value: shown)
        .task(id: connection.isUp) {
            if connection.isUp { return shown = false }
            try? await Task.sleep(for: .milliseconds(800))
            if !Task.isCancelled, !connection.isUp { shown = true }
        }
    }
}

private struct NotePill: ViewModifier {
    func body(content: Content) -> some View {
        content
            .font(.caption)
            .lineLimit(1)
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .background(.thinMaterial, in: Capsule())
            .padding(6)
            .transition(.move(edge: .top).combined(with: .opacity))
    }
}

struct TabStrip: View {
    let workspace: Workspace
    let selected: String?
    let pick: (String) -> Void
    let add: () -> Void
    let rename: (Surface) -> Void
    let close: (Surface) -> Void
    @Namespace private var chip

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach(workspace.surfaces) { s in
                        tab(s).id(s.ref)
                    }
                    Button(action: add) {
                        Image(systemName: "plus").font(.footnote.weight(.semibold)).frame(width: 30, height: 30)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(.secondary)
                    .accessibilityLabel("New Terminal Tab")
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 6)
            }
            .onChange(of: selected) { _, s in
                guard let s else { return }
                withAnimation(.snappy) { proxy.scrollTo(s, anchor: .center) }
            }
            .onAppear { if let s = selected { proxy.scrollTo(s, anchor: .center) } }
        }
        .sensoryFeedback(trigger: selected) { _, _ in Prefs.haptics ? .selection : nil }
    }

    private func tab(_ s: Surface) -> some View {
        let on = s.ref == selected
        return Button {
            withAnimation(.snappy(duration: 0.25)) { pick(s.ref) }
        } label: {
            HStack(spacing: 5) {
                Image(systemName: s.symbol).font(.caption2.weight(.semibold))
                Text(s.title.isEmpty ? s.type : s.title).lineLimit(1)
            }
            .font(.footnote.weight(on ? .semibold : .regular))
            .foregroundStyle(on ? .primary : .secondary)
            .padding(.horizontal, 11)
            .padding(.vertical, 6)
            .frame(maxWidth: 200)
            .background {
                if on {
                    Capsule().fill(Color.accentColor.opacity(0.22)).matchedGeometryEffect(id: "on", in: chip)
                } else {
                    Capsule().fill(Color.secondary.opacity(0.1))
                }
            }
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .opacity(s.unavailable ? 0.5 : 1)
        .contextMenu {
            if s.isTerminal && !s.unavailable {
                Button { rename(s) } label: { Label("Rename…", systemImage: "pencil") }
                Button(role: .destructive) { close(s) } label: { Label("Close Tab", systemImage: "xmark") }
            }
        }
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

extension Notification.Name {
    static let paletteAction = Notification.Name("abromux.paletteAction")
}

/// What the palette asks of the open workspace's screen.
enum PaletteAction: Equatable {
    case insertPhoto, insertFile, fitToPhone, zoomIn, zoomOut, zoomReset, newTab, nextTab, previousTab, paste
    case key(String)
}

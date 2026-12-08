import Foundation
import SwiftUI
import UIKit

/// A server the app talks to: its phone address
/// (`https://<host>.<tailnet>.ts.net:8443/`, what `abromux remote pair`
/// prints).
struct ServerConfig: Codable, Identifiable, Hashable {
    var id = UUID()
    var name: String
    var url: URL
}

/// Where the app is: a server, one of its workspaces, a tab.
struct Place: Hashable {
    let server: UUID
    let workspace: String
}

/// Everything: the servers, their connections, where the app is.
@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var servers: [ServerConfig] = []
    @Published var place: Place?
    /// The tab shown in each workspace (`workspace ref` → `surface ref`).
    @Published var tabs: [String: String] = [:]
    @Published var toast: String?
    @Published var showPalette = false
    @Published var showAddServer = false
    @Published var showNotifications = false
    @Published var showSettings = false
    private(set) var sessions: [UUID: ServerSession] = [:]
    /// The APNs device token, once iOS gave it (hex).
    var pushToken: String? {
        didSet {
            UserDefaults.standard.set(pushToken, forKey: "pushToken")
            for s in sessions.values { s.registerPush() }
        }
    }
    private var toastTask: Task<Void, Never>?

    init() {
        if let d = UserDefaults.standard.data(forKey: "servers"),
           let s = try? JSONDecoder().decode([ServerConfig].self, from: d)
        {
            servers = s
        }
        pushToken = UserDefaults.standard.string(forKey: "pushToken")
        for s in servers { sessions[s.id] = ServerSession(config: s, app: self) }
        if let d = UserDefaults.standard.data(forKey: "place"), let p = try? JSONDecoder().decode(PlaceCodable.self, from: d),
           sessions[p.server] != nil
        {
            place = Place(server: p.server, workspace: p.workspace)
        }
        if let t = UserDefaults.standard.dictionary(forKey: "tabs") as? [String: String] { tabs = t }
    }

    func session(_ id: UUID) -> ServerSession? { sessions[id] }

    var current: ServerSession? { place.flatMap { sessions[$0.server] } }

    func startAll() {
        for s in sessions.values { s.connection.start() }
    }

    func setActive(_ active: Bool) {
        for s in sessions.values {
            if active { s.connection.wake() }
            s.connection.setVisible(active)
        }
    }

    func add(name: String, url: URL) {
        let c = ServerConfig(name: name, url: url)
        servers.append(c)
        save()
        let s = ServerSession(config: c, app: self)
        sessions[c.id] = s
        s.connection.start()
    }

    func remove(_ id: UUID) {
        sessions[id]?.connection.stopAll()
        sessions[id] = nil
        servers.removeAll { $0.id == id }
        if place?.server == id { place = nil }
        save()
    }

    func rename(_ id: UUID, to name: String) {
        guard let i = servers.firstIndex(where: { $0.id == id }) else { return }
        servers[i].name = name
        sessions[id]?.config.name = name
        save()
    }

    private func save() {
        UserDefaults.standard.set(try? JSONEncoder().encode(servers), forKey: "servers")
    }

    func open(server: UUID, workspace: String, surface: String? = nil) {
        place = Place(server: server, workspace: workspace)
        if let surface { tabs[workspace] = surface }
        UserDefaults.standard.set(try? JSONEncoder().encode(PlaceCodable(server: server, workspace: workspace)),
                                  forKey: "place")
        UserDefaults.standard.set(tabs, forKey: "tabs")
    }

    func selectTab(_ surface: String, in workspace: String) {
        tabs[workspace] = surface
        UserDefaults.standard.set(tabs, forKey: "tabs")
    }

    /// A tapped notification: its server (by tailnet name), workspace, tab.
    func openNotification(_ info: [AnyHashable: Any]) {
        let host = info["server"] as? String
        let server = servers.first { c in host.map { c.url.host?.hasPrefix($0) == true } ?? false } ?? servers.first
        guard let server, let ws = info["workspace"] as? String else { return }
        open(server: server.id, workspace: ws, surface: info["surface"] as? String)
    }

    func say(_ text: String) {
        toast = text
        toastTask?.cancel()
        toastTask = Task {
            try? await Task.sleep(for: .seconds(2.5))
            if !Task.isCancelled { toast = nil }
        }
    }
}

private struct PlaceCodable: Codable {
    let server: UUID
    let workspace: String
}

/// One server: its connection, and its workspaces, groups and
/// notifications as it last said.
@MainActor
final class ServerSession: ObservableObject, Identifiable {
    var config: ServerConfig
    let connection: Connection
    weak var app: AppModel?
    @Published private(set) var workspaces: [Workspace] = []
    @Published private(set) var groups: [WorkspaceGroup] = []
    @Published private(set) var notes: [Note] = []
    @Published private(set) var loaded = false
    @Published private(set) var info: JSON = .null
    private var events: Subscription?
    private var refreshTask: Task<Void, Never>?

    var id: UUID { config.id }

    init(config: ServerConfig, app: AppModel) {
        self.config = config
        self.app = app
        connection = Connection(base: config.url)
        connection.onConnect = { [weak self] in
            guard let self else { return }
            self.refresh()
            self.registerPush()
            self.loadInfo()
        }
        events = connection.subscribe("events.subscribe", [:], onData: { [weak self] ev in
            guard let self, let name = ev["event"].string else { return }
            if name == "command.finished" || name == "surface.focused" { return }
            self.refreshSoon()
        })
    }

    func workspace(_ ref: String) -> Workspace? { workspaces.first { $0.ref == ref } }

    func groupName(_ ref: String?) -> String? {
        guard let ref else { return nil }
        return groups.first { $0.ref == ref }?.name
    }

    var unreadCount: Int { notes.filter(\.unread).count }

    func refresh() {
        Task {
            guard connection.isUp else { return }
            do {
                async let tree = connection.call("workspace.tree", ["all": true])
                async let gs = connection.call("group.list")
                async let ns = connection.call("notification.list")
                let t = try await tree
                workspaces = t.array.map(Workspace.init)
                groups = ((try? await gs) ?? .array([])).array.map {
                    WorkspaceGroup(ref: $0["ref"].text ?? "", name: $0["name"].string ?? "")
                }
                notes = ((try? await ns) ?? .array([])).array.map(Note.init)
                loaded = true
            } catch {
                if connection.isUp { app?.say(error.localizedDescription) }
            }
        }
    }

    func refreshSoon() {
        refreshTask?.cancel()
        refreshTask = Task {
            try? await Task.sleep(for: .milliseconds(200))
            if !Task.isCancelled { refresh() }
        }
    }

    private func loadInfo() {
        var req = URLRequest(url: config.url.appending(path: "api/info"))
        req.timeoutInterval = 15
        Task {
            if let (d, _) = try? await URLSession.shared.data(for: req), let j = JSON.parse(d) { info = j }
        }
    }

    /// Tell the server where to send this iPhone's notifications.
    func registerPush() {
        guard let token = app?.pushToken, connection.isUp else { return }
        #if DEBUG
        let sandbox = true
        #else
        let sandbox = false
        #endif
        Task {
            _ = try? await connection.call("push.register", [
                "token": .string(token),
                "topic": .string(Bundle.main.bundleIdentifier ?? "dev.abromux.phone"),
                "sandbox": .bool(sandbox),
            ])
        }
    }

    /// Send a file to this server (under `~/.abromux/uploads`): its path there.
    func upload(_ data: Data, name: String, progress: @escaping (Double) -> Void = { _ in }) async throws -> String {
        let chunk = 512 * 1024
        var token: String?
        var offset = 0
        var path = ""
        repeat {
            let end = min(offset + chunk, data.count)
            let piece = data.subdata(in: offset..<end)
            var p: JSON = ["data": .string(piece.base64EncodedString()), "done": .bool(end == data.count)]
            if case .object(var o) = p {
                if let token { o["upload"] = .string(token) } else { o["name"] = .string(name) }
                p = .object(o)
            }
            let r = try await connection.call("file.upload", p)
            token = r["upload"].string ?? token
            path = r["path"].string ?? path
            offset = end
            progress(data.isEmpty ? 1 : Double(offset) / Double(data.count))
        } while offset < data.count
        return path
    }

    /// The server's palette for where the app is.
    func commands(workspace: String?, surface: String?) async -> [ServerCommand] {
        var p: [String: JSON] = [:]
        if let workspace { p["workspace"] = .string(workspace) }
        if let surface { p["surface"] = .string(surface) }
        guard let r = try? await connection.call("command.list", .object(p)) else { return [] }
        return r.array.map(ServerCommand.init)
    }

    /// init.lua's actions (an app on that machine has them).
    func actions() async -> [(name: String, title: String)] {
        guard let r = try? await connection.call("action.list") else { return [] }
        return r.array.compactMap { a in
            guard a["builtin"].bool != true, let n = a["name"].string else { return nil }
            return (n, a["title"].string ?? a["description"].string ?? n.replacingOccurrences(of: "_", with: " ").capitalized)
        }
    }

    func run(_ cmd: ServerCommand, input: String?, workspace: String?, surface: String?) async throws -> JSON {
        var p: [String: JSON] = ["command": .string(cmd.id)]
        if let input { p["input"] = .string(input) }
        if let workspace { p["workspace"] = .string(workspace) }
        if let surface { p["surface"] = .string(surface) }
        let r = try await connection.call("command.run", .object(p))
        refreshSoon()
        return r
    }
}

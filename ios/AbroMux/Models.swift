import Foundation

/// A tab, as `workspace.tree` describes it.
struct Surface: Identifiable, Hashable {
    let ref: String
    let title: String
    let type: String
    let active: Bool
    let cwd: String?
    let unavailable: Bool
    var id: String { ref }

    init(_ j: JSON) {
        ref = j["ref"].text ?? ""
        title = j["title"].string ?? ""
        type = j["type"].string ?? "terminal"
        active = j["active"].bool ?? false
        cwd = j["cwd"].string
        unavailable = j["unavailable"].bool ?? false
    }

    var isTerminal: Bool { type == "terminal" }
    var symbol: String {
        switch type {
        case "terminal": return "terminal"
        case "browser": return "globe"
        case "claude", "chat": return "sparkles"
        case "markdown": return "doc.text"
        default: return "square.on.square"
        }
    }
}

struct Pane: Identifiable, Hashable {
    let ref: String
    let surfaces: [Surface]
    var id: String { ref }

    init(_ j: JSON) {
        ref = j["ref"].text ?? ""
        surfaces = j["surfaces"].array.map(Surface.init)
    }
}

struct StatusPill: Hashable {
    let key: String
    let value: String
    let color: String?
}

struct Workspace: Identifiable, Hashable {
    let ref: String
    let name: String
    let selected: Bool
    let unread: Int
    let cwd: String?
    let branch: String?
    let description: String?
    let group: String?
    let home: String?
    let host: String?
    let status: [StatusPill]
    let progress: Double?
    let panes: [Pane]
    var id: String { ref }

    init(_ j: JSON) {
        ref = j["ref"].text ?? ""
        name = j["name"].string ?? ""
        selected = j["selected"].bool ?? false
        unread = j["unread"].int ?? 0
        cwd = j["cwd"].string
        branch = j["branch"].string
        description = j["description"].string
        group = j["group"].text
        home = j["home"].string
        host = j["host"].string
        status = j["status"].array.map {
            StatusPill(key: $0["key"].string ?? "", value: $0["value"].string ?? "", color: $0["color"].string)
        }
        progress = j["progress"]["value"].double
        panes = j["panes"].array.map(Pane.init)
    }

    var surfaces: [Surface] { panes.flatMap(\.surfaces) }

    /// The tab shown first: the first pane's active one.
    var activeSurface: Surface? {
        panes.first.flatMap { p in p.surfaces.first(where: \.active) ?? p.surfaces.first }
    }

    /// An agent waiting on a person, as the sidebar's pill says.
    var needsInput: Bool { status.contains { $0.value.localizedCaseInsensitiveContains("input") } }
    var running: Bool { status.contains { $0.value == "Running" } }
}

struct WorkspaceGroup: Identifiable, Hashable {
    let ref: String
    let name: String
    var id: String { ref }
}

struct Note: Identifiable, Hashable {
    let id: Int
    let title: String
    let body: String
    let surface: String?
    let workspace: String?
    let age: Int
    let unread: Bool

    init(_ j: JSON) {
        id = j["id"].int ?? 0
        title = j["title"].string ?? ""
        body = j["body"].string ?? ""
        surface = j["surface"].text
        let w = j["workspace"].text
        workspace = w.map { $0.hasPrefix("workspace:") ? $0 : "workspace:\($0)" }
        age = j["age_seconds"].int ?? 0
        unread = j["unread"].bool ?? true
    }
}

/// A command from the server's palette (`command.list`).
struct ServerCommand: Identifiable, Hashable {
    let id: String
    let title: String
    let group: String
    let description: String?
    let confirm: String?
    let prompt: String?
    let value: String?
    let choices: [String]?
    let other: Bool

    init(_ j: JSON) {
        id = j["id"].string ?? ""
        title = j["title"].string ?? ""
        group = j["group"].string ?? ""
        description = j["description"].string
        confirm = j["confirm"].string
        let input = j["input"]
        prompt = input.isNull ? nil : (input["prompt"].string ?? "Input")
        value = input["value"].string
        let c = input["choices"]
        choices = c.isNull ? nil : c.array.compactMap(\.string)
        other = input["other"].bool ?? false
    }
}

func tilde(_ path: String?) -> String {
    guard let p = path else { return "" }
    for prefix in ["/Users/", "/home/"] where p.hasPrefix(prefix) {
        let rest = p.dropFirst(prefix.count)
        if let slash = rest.firstIndex(of: "/") { return "~" + rest[slash...] }
        return "~"
    }
    if p == "/root" { return "~" }
    if p.hasPrefix("/root/") { return "~" + p.dropFirst(5) }
    return p
}

import Foundation

struct RPCError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

/// A call that streams after its answer (`surface.stream`,
/// `events.subscribe`): started again under a new id after a reconnect.
@MainActor
final class Subscription {
    let method: String
    let params: JSON
    var onStart: (JSON) -> Void
    var onData: (JSON) -> Void
    var onEnd: () -> Void
    var onError: (String) -> Void
    fileprivate(set) var id = 0
    fileprivate(set) var cancelled = false
    fileprivate weak var connection: Connection?

    init(method: String, params: JSON, onStart: @escaping (JSON) -> Void, onData: @escaping (JSON) -> Void,
         onEnd: @escaping () -> Void, onError: @escaping (String) -> Void) {
        self.method = method
        self.params = params
        self.onStart = onStart
        self.onData = onData
        self.onEnd = onEnd
        self.onError = onError
    }

    func cancel() {
        cancelled = true
        connection?.stop(self)
    }

    /// Start it again (a fresh screen, after the stream fell behind).
    func restart() {
        guard let c = connection else { return }
        c.stop(self)
        c.start(self)
    }
}

/// One server's phone endpoint: a WebSocket (`/api/ws`) carrying
/// `{id, method, params}` calls and their answers, and subscriptions'
/// `{sub, data}` lines. It reconnects on its own.
@MainActor
final class Connection: ObservableObject {
    enum State: Equatable {
        case connecting
        case up
        case down(String)
    }

    @Published private(set) var state: State = .connecting
    let base: URL
    private var task: URLSessionWebSocketTask?
    private var session: URLSession
    private var next = 1
    private var calls: [Int: CheckedContinuation<JSON, Error>] = [:]
    private var replies: [Int: (Result<JSON, Error>) -> Void] = [:]
    private var live: [Int: Subscription] = [:]
    private var wanted: [Subscription] = []
    private var backoff: Double = 0.5
    private var running = false
    private var generation = 0
    private var visible = true
    var onConnect: (() -> Void)?

    init(base: URL) {
        self.base = base
        let cfg = URLSessionConfiguration.default
        cfg.waitsForConnectivity = false
        cfg.timeoutIntervalForRequest = 30
        session = URLSession(configuration: cfg)
    }

    var isUp: Bool { state == .up }

    /// `https://host:port`: what the server checks the WebSocket's Origin
    /// against (the web app's own page).
    var origin: String {
        var s = "https://\(base.host ?? "")"
        if let p = base.port { s += ":\(p)" }
        return s
    }

    func start() {
        guard !running else { return }
        running = true
        connect()
    }

    func stopAll() {
        running = false
        generation += 1
        task?.cancel(with: .goingAway, reason: nil)
        task = nil
        failAll("Disconnected")
        state = .down("Disconnected")
    }

    /// The app came to the front: reconnect now rather than after the backoff.
    func wake() {
        guard running else { return start() }
        if state != .up {
            backoff = 0.5
            connect()
        }
    }

    func setVisible(_ v: Bool) {
        visible = v
        if state == .up { send(["visible": .bool(v)]) }
    }

    private func connect() {
        generation += 1
        let gen = generation
        task?.cancel(with: .goingAway, reason: nil)
        var comps = URLComponents(url: base, resolvingAgainstBaseURL: false)!
        comps.scheme = comps.scheme == "http" ? "ws" : "wss"
        comps.path = "/api/ws"
        var req = URLRequest(url: comps.url!)
        req.setValue(origin, forHTTPHeaderField: "Origin")
        let t = session.webSocketTask(with: req)
        t.maximumMessageSize = 16 << 20
        task = t
        state = .connecting
        t.resume()
        receive(t, gen)
        // The socket is up once something comes back: ask for nothing much.
        t.sendPing { [weak self] err in
            Task { @MainActor in
                guard let self, gen == self.generation else { return }
                if let err { self.dropped(gen, err.localizedDescription) } else { self.opened(gen) }
            }
        }
    }

    private func opened(_ gen: Int) {
        guard gen == generation, state != .up else { return }
        state = .up
        backoff = 0.5
        send(["visible": .bool(visible)])
        let again = wanted.filter { !$0.cancelled }
        live.removeAll()
        for s in again { start(s) }
        onConnect?()
    }

    private func dropped(_ gen: Int, _ why: String) {
        guard gen == generation else { return }
        generation += 1
        task?.cancel(with: .goingAway, reason: nil)
        task = nil
        failAll(why)
        state = .down(why)
        guard running else { return }
        let delay = backoff
        backoff = min(backoff * 2, 5)
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
            guard let self, self.running, self.state != .up else { return }
            self.connect()
        }
    }

    private func failAll(_ why: String) {
        let pending = calls
        calls.removeAll()
        for (_, c) in pending { c.resume(throwing: RPCError(message: why)) }
        let waiting = replies
        replies.removeAll()
        for (_, r) in waiting { r(.failure(RPCError(message: why))) }
        live.removeAll()
    }

    private func receive(_ t: URLSessionWebSocketTask, _ gen: Int) {
        t.receive { [weak self] result in
            Task { @MainActor in
                guard let self, gen == self.generation else { return }
                switch result {
                case .failure(let e):
                    self.dropped(gen, e.localizedDescription)
                case .success(let m):
                    self.opened(gen)
                    switch m {
                    case .string(let s): self.handle(Data(s.utf8))
                    case .data(let d): self.handle(d)
                    @unknown default: break
                    }
                    self.receive(t, gen)
                }
            }
        }
    }

    private func handle(_ data: Data) {
        guard let msg = JSON.parse(data) else { return }
        if let sub = msg["sub"].int {
            guard let s = live[sub] else { return }
            if msg["ended"].bool == true {
                live[sub] = nil
                if s.id == sub { s.id = 0 }
                s.onEnd()
                return
            }
            s.onData(msg["data"])
            return
        }
        guard let id = msg["id"].int else { return }
        // A subscription's first answer.
        if let s = wanted.first(where: { $0.id == id && !$0.cancelled }), calls[id] == nil {
            if msg["ok"].bool == true {
                live[id] = s
                s.onStart(msg["result"])
            } else {
                s.id = 0
                s.onError(msg["error"].string ?? "failed")
            }
            return
        }
        if let r = replies.removeValue(forKey: id) {
            if msg["ok"].bool == true { r(.success(msg["result"])) } else {
                r(.failure(RPCError(message: msg["error"].string ?? "failed")))
            }
            return
        }
        guard let c = calls.removeValue(forKey: id) else { return }
        if msg["ok"].bool == true {
            c.resume(returning: msg["result"])
        } else {
            c.resume(throwing: RPCError(message: msg["error"].string ?? "failed"))
        }
    }

    private func send(_ obj: JSON) {
        guard let t = task, let s = String(data: obj.data(), encoding: .utf8) else { return }
        t.send(.string(s)) { _ in }
    }

    func call(_ method: String, _ params: JSON = [:]) async throws -> JSON {
        guard state == .up else { throw RPCError(message: "Not connected") }
        let id = next
        next += 1
        return try await withCheckedThrowingContinuation { c in
            calls[id] = c
            send(["id": .number(Double(id)), "method": .string(method), "params": params])
        }
    }

    /// A call sent now, in order with the ones before it (typing), its
    /// answer to `done`.
    func send(_ method: String, _ params: JSON, done: @escaping (Result<JSON, Error>) -> Void) {
        guard state == .up else { return done(.failure(RPCError(message: "Not connected"))) }
        let id = next
        next += 1
        replies[id] = done
        send(["id": .number(Double(id)), "method": .string(method), "params": params])
    }

    func subscribe(_ method: String, _ params: JSON, onStart: @escaping (JSON) -> Void = { _ in },
                   onData: @escaping (JSON) -> Void, onEnd: @escaping () -> Void = {},
                   onError: @escaping (String) -> Void = { _ in }) -> Subscription {
        let s = Subscription(method: method, params: params, onStart: onStart, onData: onData, onEnd: onEnd,
                             onError: onError)
        s.connection = self
        wanted.append(s)
        if state == .up { start(s) }
        return s
    }

    fileprivate func start(_ s: Subscription) {
        guard !s.cancelled, state == .up else { return }
        let id = next
        next += 1
        s.id = id
        send(["id": .number(Double(id)), "method": .string(s.method), "params": s.params])
    }

    fileprivate func stop(_ s: Subscription) {
        if s.id != 0 {
            live[s.id] = nil
            send(["cancel": .number(Double(s.id))])
            s.id = 0
        }
        if s.cancelled { wanted.removeAll { $0 === s } }
    }
}

import AppKit
import Darwin
import Network

/// REQ-PAP-340 / DET-PAP-335: one native chooser, owned by the editor window.
/// The private bridge never accepts a path from browser JavaScript.
final class PapyrusFolderChooser {
    enum Purpose: String, Decodable, CaseIterable {
        case chat, download, plugin, library
        /// Issue #1424: folders and files, several at once, for a chat.
        case chatSources = "chat_sources"

        static let maximumItems = 100

        var choosesFiles: Bool { self == .chatSources }

        var prompt: String {
            switch self {
            case .chat: return "Choose a folder for this Papyrus chat"
            case .download: return "Choose where to save the signed Papyrus document"
            case .plugin: return "Choose an Agent Plugin folder to review"
            case .library: return "Choose a folder for the Papyrus library"
            case .chatSources: return "Choose folders or files for this Papyrus chat"
            }
        }
    }

    struct Request: Decodable {
        let version: Int
        let token: String
        let purpose: Purpose

        static func decode(_ data: Data, token: String) -> Request? {
            guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                  Set(object.keys) == Set(["version", "token", "purpose"]),
                  let request = try? JSONDecoder().decode(Self.self, from: data),
                  request.version == 1, request.token == token else { return nil }
            return request
        }
    }

    private final class Client {
        let connection: NWConnection
        var data = Data()
        var finished = false
        var timer: DispatchWorkItem?

        init(_ connection: NWConnection) { self.connection = connection }
    }

    private let windowProvider: () -> NSWindow?
    private let schedule: (Double, DispatchWorkItem) -> Void
    private let makePanel: () -> NSOpenPanel
    private let token = UUID().uuidString + UUID().uuidString
    private var listener: NWListener?
    private var endpointURL: URL?
    private var clients: [ObjectIdentifier: Client] = [:]
    private var active: Client?
    private var panel: NSOpenPanel?
    private var closeObserver: NSObjectProtocol?

    init(
        window: @escaping () -> NSWindow?,
        makePanel: @escaping () -> NSOpenPanel = { NSOpenPanel() },
        schedule: @escaping (Double, DispatchWorkItem) -> Void = { seconds, work in
            DispatchQueue.main.asyncAfter(deadline: .now() + seconds, execute: work)
        }
    ) {
        windowProvider = window
        self.makePanel = makePanel
        self.schedule = schedule
    }

    func start(at url: URL, completion: @escaping (Error?) -> Void) throws {
        precondition(Thread.isMainThread)
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        let listener = try NWListener(using: parameters)
        self.listener = listener
        self.endpointURL = url
        var didComplete = false
        listener.stateUpdateHandler = { [weak self] state in
            guard let self else { return }
            switch state {
            case .ready:
                guard !didComplete, let port = listener.port else { return }
                didComplete = true
                do {
                    try self.publishEndpoint(port: port.rawValue, at: url)
                    completion(nil)
                } catch {
                    self.stop()
                    completion(error)
                }
            case .failed(let error):
                self.stop()
                if !didComplete { didComplete = true; completion(error) }
            default: break
            }
        }
        listener.newConnectionHandler = { [weak self] connection in
            guard let self, self.clients.count < 8 else { connection.cancel(); return }
            let client = Client(connection)
            self.clients[ObjectIdentifier(client)] = client
            connection.stateUpdateHandler = { [weak self, weak client] state in
                guard let self, let client else { return }
                if case .failed = state { self.finish(client, response: nil) }
                if case .cancelled = state { self.finish(client, response: nil) }
            }
            connection.start(queue: .main)
            self.deadline(client, seconds: 5, message: "the native folder chooser request timed out")
            self.receive(client)
        }
        listener.start(queue: .main)
    }

    private func publishEndpoint(port: UInt16, at url: URL) throws {
        let data = try JSONSerialization.data(withJSONObject: [
            "version": 1, "port": Int(port), "token": token,
        ])
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700]
        )
        let temporary = url.deletingLastPathComponent().appendingPathComponent(".chooser-\(UUID().uuidString)")
        let descriptor = Darwin.open(temporary.path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW, 0o600)
        guard descriptor >= 0 else { throw POSIXError(.EACCES) }
        let handle = FileHandle(fileDescriptor: descriptor, closeOnDealloc: true)
        defer { try? handle.close(); _ = Darwin.unlink(temporary.path) }
        try handle.write(contentsOf: data)
        try handle.synchronize()
        guard Darwin.rename(temporary.path, url.path) == 0 else { throw POSIXError(.EIO) }
    }

    private func deadline(_ client: Client, seconds: Double, message: String) {
        client.timer?.cancel()
        let work = DispatchWorkItem { [weak self, weak client] in
            guard let self, let client else { return }
            self.finish(client, response: ["status": "error", "message": message])
        }
        client.timer = work
        schedule(seconds, work)
    }

    private func receive(_ client: Client) {
        client.connection.receive(minimumIncompleteLength: 1, maximumLength: 4097) { [weak self, weak client] data, _, complete, error in
            guard let self, let client, !client.finished else { return }
            if let data { client.data.append(data) }
            guard error == nil, !complete else { self.finish(client, response: nil); return }
            guard client.data.count <= 4096 else {
                self.finish(client, response: ["status": "error", "message": "native folder chooser request is too large"])
                return
            }
            if let newline = client.data.firstIndex(of: 10) {
                guard newline == client.data.index(before: client.data.endIndex),
                      let request = Request.decode(client.data, token: self.token) else {
                    self.finish(client, response: ["status": "error", "message": "invalid native folder chooser request"])
                    return
                }
                self.present(request.purpose, for: client)
            } else {
                self.receive(client)
            }
        }
    }

    private func present(_ purpose: Purpose, for client: Client) {
        guard active == nil else {
            finish(client, response: ["status": "error", "message": "a native folder chooser is already open"])
            return
        }
        guard let window = windowProvider(), window.isVisible, window.attachedSheet == nil else {
            finish(client, response: ["status": "error", "message": "the Papyrus editor window is unavailable for folder selection"])
            return
        }
        let panel = makePanel()
        panel.message = purpose.prompt
        panel.canChooseDirectories = true
        panel.canChooseFiles = purpose.choosesFiles
        panel.allowsMultipleSelection = purpose.choosesFiles
        panel.canCreateDirectories = true
        self.active = client
        self.panel = panel
        closeObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.willCloseNotification, object: window, queue: .main
        ) { [weak self, weak client] _ in
            guard let self, let client else { return }
            self.finish(client, response: ["status": "cancelled"])
        }
        deadline(client, seconds: 300, message: "the native folder chooser timed out")
        // A dropped Rust caller must not leave a sheet owning the window.
        client.connection.receive(minimumIncompleteLength: 1, maximumLength: 1) { [weak self, weak client] _, _, _, _ in
            guard let self, let client else { return }
            self.finish(client, response: nil)
        }
        window.makeKeyAndOrderFront(nil)
        NSApplication.shared.activate(ignoringOtherApps: true)
        panel.beginSheetModal(for: window) { [weak self, weak client, weak panel] response in
            guard let self, let client, !client.finished else { return }
            if response == .OK, purpose == .chatSources {
                self.finish(client, response: Self.items(panel?.urls ?? []))
            } else if response == .OK {
                guard let url = panel?.url, url.isFileURL else {
                    self.finish(client, response: ["status": "error", "message": "the native folder chooser returned no directory"])
                    return
                }
                self.finish(client, response: ["status": "selected", "path": url.path])
            } else {
                self.finish(client, response: ["status": "cancelled"])
            }
        }
    }

    /// REQ-PAP-340 / DET-PAP-335: every chosen item with its kind, or one
    /// typed error; never a partial list.
    static func items(_ urls: [URL]) -> [String: Any] {
        guard !urls.isEmpty else {
            return ["status": "error", "message": "the native folder chooser returned no selection"]
        }
        guard urls.count <= Purpose.maximumItems else {
            return ["status": "error", "message": "Choose at most 100 folders or files at a time.", "code": "too_many_items"]
        }
        var items: [[String: String]] = []
        for url in urls {
            var directory: ObjCBool = false
            guard url.isFileURL, FileManager.default.fileExists(atPath: url.path, isDirectory: &directory) else {
                return ["status": "error", "message": "the native folder chooser returned an item that is no longer there"]
            }
            items.append(["path": url.path, "kind": directory.boolValue ? "directory" : "file"])
        }
        return ["status": "selected", "items": items]
    }

    private func finish(_ client: Client, response: [String: Any]?) {
        guard !client.finished else { return }
        client.finished = true
        client.timer?.cancel()
        client.timer = nil
        clients.removeValue(forKey: ObjectIdentifier(client))
        if active === client {
            active = nil
            if let observer = closeObserver { NotificationCenter.default.removeObserver(observer) }
            closeObserver = nil
            let oldPanel = panel
            panel = nil
            if let oldPanel, let parent = oldPanel.sheetParent { parent.endSheet(oldPanel, returnCode: .cancel) }
            oldPanel?.orderOut(nil)
        }
        guard let response, var data = try? JSONSerialization.data(withJSONObject: response) else {
            client.connection.cancel()
            return
        }
        data.append(10)
        client.connection.send(content: data, completion: .contentProcessed { _ in client.connection.cancel() })
    }

    func stop() {
        precondition(Thread.isMainThread)
        for client in Array(clients.values) { finish(client, response: nil) }
        listener?.stateUpdateHandler = nil
        listener?.newConnectionHandler = nil
        listener?.cancel()
        listener = nil
        if let url = endpointURL,
           let data = try? Data(contentsOf: url),
           let record = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
           record["token"] as? String == token {
            _ = Darwin.unlink(url.path)
        }
        endpointURL = nil
    }
}

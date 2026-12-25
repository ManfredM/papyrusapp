import AppKit
import Darwin
import Foundation
import Sparkle

private struct RuntimeRecord: Decodable {
    let port: UInt16
    let token: String
    let pid: Int32
}

/// DET-PAP-041: normal Dock-visible application host for the local Papyrus
/// server and host-integrated updater. Authentication capabilities never enter
/// argv or logs.
@main
final class PapyrusApplication: NSObject, NSApplicationDelegate {
    private var serverProcess: Process?
    private let immediateUpdaterDelegate = ImmediateUpdaterDelegate()
    private var updaterController: SPUStandardUpdaterController?
    private var recoveryWindow: NSWindow?
    private let editorWindow = PapyrusEditorWindow()
    private lazy var folderChooser = PapyrusFolderChooser { [weak self] in self?.editorWindow.chooserWindow }
    private var isTerminating = false
    private var serverLogHandle: FileHandle?
    private var protectedLibraryPackageURL: URL?
    private var wakeObserver: NSObjectProtocol?
    private var startupWaitBudget = PapyrusStartupWaitBudget()
    private var libraryChangeRelaunch = PapyrusLibraryChangeRelaunch()
    private var editorPollGeneration = 0
    private let startupID = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
    private var startupProgressURL: URL? {
        supportDirectoryURL?.appendingPathComponent(".library-startup-\(startupID).json")
    }
    private struct StartupProgress: Decodable {
        let stage: String
        let completed: UInt64?
        let total: UInt64?
        // DET-PAP-285 / DET-PAP-364 (issue #1309): a startup join names the
        // computer that last published the library and when.
        let sourceDevice: String?
        let sourceChangedUnixMs: UInt64?
        enum CodingKeys: String, CodingKey {
            case stage, completed, total
            case sourceDevice = "source_device"
            case sourceChangedUnixMs = "source_changed_unix_ms"
        }
    }
    private func updateStartup() -> Bool {
        guard let url = startupProgressURL else { return false }
        var metadata = stat()
        guard lstat(url.path, &metadata) == 0, metadata.st_mode & S_IFMT == S_IFREG,
              metadata.st_mode & 0o777 == 0o600, metadata.st_uid == getuid(),
              metadata.st_size > 0, metadata.st_size < 4096,
              let data = try? Data(contentsOf: url), data.count < 4096,
              let progress = try? JSONDecoder().decode(StartupProgress.self, from: data),
              PapyrusStartupStage.known.contains(progress.stage)
        else { return false }
        if progress.stage == "failed" { showRecoveryWindow(); return false }
        let converting = PapyrusStartupStage.isPreparing(progress.stage)
        let message = PapyrusStartupStage.message(progress.stage)
        let source = PapyrusLibraryChangeRelaunch.startupSourceLine(device: progress.sourceDevice, changedUnixMs: progress.sourceChangedUnixMs)
        var detail = PapyrusStartupStage.detail(progress.stage)
        if let total = progress.total, let completed = progress.completed, total > 0, completed <= total {
            detail = String(format: NSLocalizedString("%llu of %llu objects · %llu%%", comment: "Startup conversion progress"), completed, total, min(99, UInt64(Double(completed) / Double(total) * 100)))
        }
        editorWindow.presentStartup(message: message, detail: detail, completed: progress.completed, total: progress.total, source: source)
        return converting
    }


    private var bundleMacOSURL: URL {
        Bundle.main.bundleURL
            .appendingPathComponent("Contents", isDirectory: true)
            .appendingPathComponent("MacOS", isDirectory: true)
    }

    /// DET-PAP-041 / DET-PAP-112: the Application Support folder name is a
    /// property of the BUNDLE, not of the launch environment — Sparkle's
    /// relaunch strips the environment, so only bundle-carried identity
    /// survives an update. Production bundles declare no key and use
    /// "Papyrus" exactly as before; the update-rehearsal test bundle declares
    /// its own name so it can never collide with the real installation. Only
    /// a plain folder name is accepted.
    private var supportDirectoryName: String {
        guard let name = Bundle.main.object(
            forInfoDictionaryKey: "PapyrusApplicationSupportDirectory"
        ) as? String,
            !name.isEmpty,
            !name.contains("/"),
            !name.contains("\\"),
            name != ".",
            name != ".."
        else { return "Papyrus" }
        return name
    }

    private var serverURL: URL {
        bundleMacOSURL.appendingPathComponent("PapyrusServer", isDirectory: false)
    }

    private var runtimeRecordURL: URL? {
        supportDirectoryURL?
            .appendingPathComponent(".runtime-session.json", isDirectory: false)
    }

    private var developmentDiagnosticsEnabled: Bool {
        Bundle.main.object(forInfoDictionaryKey: "PapyrusDevelopmentDiagnostics") as? Bool == true
    }

    private var candidateAutomationEnabled: Bool {
        ProcessInfo.processInfo.arguments.contains("--test-provider-environment")
    }

    /// REQ-PAP-064 / DET-PAP-038: a source-built development bundle carries
    /// this immutable marker so every server child is environment-only for
    /// provider secrets even when LaunchServices did not preserve the host's
    /// launch environment. Production bundles never declare the marker.
    private var developmentEnvironmentSecretsEnabled: Bool {
        Bundle.main.object(
            forInfoDictionaryKey: "PapyrusDevelopmentEnvironmentSecrets"
        ) as? Bool == true
    }

    private var supportDirectoryURL: URL? {
        if candidateAutomationEnabled,
           let declared = ProcessInfo.processInfo.environment["PAPYRUS_TEST_SUPPORT_ROOT"]
        {
            let root = URL(fileURLWithPath: declared, isDirectory: true)
                .standardizedFileURL.resolvingSymlinksInPath()
            let temporary = URL(fileURLWithPath: NSTemporaryDirectory(), isDirectory: true)
                .standardizedFileURL.resolvingSymlinksInPath()
            guard root != temporary,
                  root.path.hasPrefix(temporary.path.hasSuffix("/")
                    ? temporary.path
                    : temporary.path + "/")
            else { return nil }
            return root
        }
        return NSSearchPathForDirectoriesInDomains(
            .applicationSupportDirectory,
            .userDomainMask,
            true
        ).first.map {
            URL(fileURLWithPath: $0, isDirectory: true)
                .appendingPathComponent(supportDirectoryName, isDirectory: true)
        }
    }

    static func main() {
        let application = NSApplication.shared
        let delegate = PapyrusApplication()
        application.delegate = delegate
        application.setActivationPolicy(.regular)
        application.run()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        editorWindow.presentStartup(
            message: NSLocalizedString("Opening Papyrus…", comment: "Startup waiting stage"),
            detail: NSLocalizedString("Checking for an iCloud library…", comment: "Startup step while resolving iCloud")
        )
        startUpdater()
        installApplicationMenu()
        wakeObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didWakeNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            self?.handleSystemDidWake()
        }
        NSApplication.shared.activate(ignoringOtherApps: true)

        // REQ-PAP-290 / DET-PAP-285: ubiquity lookup can block while account
        // state settles, so it never runs on the AppKit thread. The child gets
        // only the resolved app-specific package path, not permission to guess
        // at Mobile Documents. A recorded authority makes an unavailable URL
        // fail closed inside the server instead of opening an empty library.
        resolveProtectedLibrary { [weak self] package in
            guard let self, !self.isTerminating else { return }
            self.protectedLibraryPackageURL = package
            self.editorWindow.presentStartup(
                message: NSLocalizedString("Opening Papyrus…", comment: "Startup waiting stage"),
                detail: NSLocalizedString("Starting the editor…", comment: "Startup step while the local editor starts")
            )
            self.continueLaunching()
        }
    }

    private func continueLaunching() {
        guard let endpoint = chooserEndpointURL else { showRecoveryWindow(); return }
        do {
            try folderChooser.start(at: endpoint) { [weak self] error in
                guard let self, !self.isTerminating else { return }
                if error != nil { self.showRecoveryWindow(); return }
                self.continueLaunchingWithChooser()
            }
        } catch { showRecoveryWindow() }
    }

    private var chooserEndpointURL: URL? {
        supportDirectoryURL?.appendingPathComponent(".native-chooser.json")
    }

    private func continueLaunchingWithChooser() {

        // A previous host may have exited while its exact bundled server was
        // still winding down or alive. Reattach only after both executable and
        // bearer-authenticated node checks; otherwise start a fresh server.
        if let record = validatedRuntimeRecord() {
            authenticate(record) { [weak self] authenticated in
                guard let self, !self.isTerminating else { return }
                if authenticated {
                    self.openEditor(record)
                } else {
                    self.launchManagedProcesses()
                }
            }
        } else {
            launchManagedProcesses()
        }
    }

    private func resolveProtectedLibrary(completion: @escaping (URL?) -> Void) {
        let development = developmentDiagnosticsEnabled
        let candidateAutomation = candidateAutomationEnabled
        let supportName = supportDirectoryName
        // REQ-PAP-290 / DET-PAP-285 (issue #1354): only the shipping app
        // opens the shared library package; any other bundle (development,
        // the update rehearsal) keeps its own, so a test app never joins the
        // owner's library.
        let shipping = Bundle.main.bundleIdentifier == "ch.manfredm.papyrus"
        let environment = ProcessInfo.processInfo.environment
        DispatchQueue.global(qos: .userInitiated).async {
            let package: URL?
            if (development || candidateAutomation),
               let fixture = environment["PAPYRUS_ICLOUD_TEST_ROOT"],
               fixture.hasPrefix("/")
            {
                package = URL(fileURLWithPath: fixture, isDirectory: true)
                    .appendingPathComponent(supportName, isDirectory: true)
                    .appendingPathComponent("Documents", isDirectory: true)
                    .appendingPathComponent(".Papyrus Library.papyruslibrary", isDirectory: true)
            } else if FileManager.default.ubiquityIdentityToken != nil,
                      let container = FileManager.default.url(
                        forUbiquityContainerIdentifier: "iCloud.ch.manfredm.papyrus"
                      )
            {
                // The shipping package already occupies the shared name. A
                // development or rehearsal library keeps its own package in
                // that container.
                let packageName = (development || !shipping)
                    ? ".Papyrus Library \(supportName).papyruslibrary"
                    : ".Papyrus Library.papyruslibrary"
                package = container
                    .appendingPathComponent("Documents", isDirectory: true)
                    .appendingPathComponent(packageName, isDirectory: true)
            } else {
                package = nil
            }
            DispatchQueue.main.async { completion(package) }
        }
    }

    private func launchManagedProcesses() {
        do {
            serverProcess = try launch(serverURL, required: true)
        } catch {
            showRecoveryWindow()
            return
        }

        serverProcess?.terminationHandler = { [weak self] process in
            DispatchQueue.main.async {
                guard let self, !self.isTerminating, process === self.serverProcess else { return }
                // A zero exit means this child safely reactivated an already
                // running exact-bundle server. Present that session's editor
                // window. A failure retains the native updater.
                if PapyrusLibraryChangeRelaunch.isLibraryChange(
                    reason: process.terminationReason, status: process.terminationStatus
                ) {
                    self.relaunchForLibraryChange()
                } else if process.terminationStatus != 0 {
                    self.showRecoveryWindow()
                } else {
                    self.reopenEditor()
                }
            }
        }
        presentEditorWhenReady()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    private func startUpdater() {
        let controller = SPUStandardUpdaterController(
            startingUpdater: true,
            updaterDelegate: immediateUpdaterDelegate,
            userDriverDelegate: nil
        )
        updaterController = controller
        if controller.updater.automaticallyChecksForUpdates {
            immediateUpdaterDelegate.noteLaunchCheck()
            controller.updater.checkForUpdatesInBackground()
        }
    }

    func applicationShouldHandleReopen(
        _ sender: NSApplication,
        hasVisibleWindows flag: Bool
    ) -> Bool {
        if let recoveryWindow {
            recoveryWindow.makeKeyAndOrderFront(nil)
            sender.activate(ignoringOtherApps: true)
        } else if !editorWindow.raiseIfPresent() {
            reopenEditor()
        }
        return false
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        isTerminating = true
        return .terminateNow
    }

    func applicationWillTerminate(_ notification: Notification) {
        isTerminating = true
        if let wakeObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(wakeObserver)
            self.wakeObserver = nil
        }
        folderChooser.stop()
        if let url = startupProgressURL { try? FileManager.default.removeItem(at: url) }
        let recordedServer = validatedRuntimeRecord()?.pid

        terminate(serverProcess)

        if let pid = recordedServer,
           serverProcess?.processIdentifier != pid,
           executablePath(for: pid) == serverURL.standardizedFileURL.path
        {
            Darwin.kill(pid, SIGTERM)
        }

        if let runtimeRecordURL {
            _ = unlink(runtimeRecordURL.path)
        }
    }

    private func installApplicationMenu() {
        let mainMenu = NSMenu()
        let applicationItem = NSMenuItem()
        let applicationMenu = NSMenu()
        let quitItem = NSMenuItem(
            title: NSLocalizedString("Quit Papyrus", comment: "Application menu: quit item (keep the product name Papyrus)"),
            action: #selector(NSApplication.terminate(_:)),
            keyEquivalent: "q"
        )
        quitItem.target = NSApplication.shared
        // REQ-PAP-061 / DET-PAP-035 (issue #1427): Sparkle's own check and result.
        let checkItem = NSMenuItem(
            title: NSLocalizedString("Check for Updates…", comment: "Application menu: check for a signed update"),
            action: #selector(SPUStandardUpdaterController.checkForUpdates(_:)),
            keyEquivalent: ""
        )
        checkItem.target = updaterController
        applicationMenu.addItem(checkItem)
        applicationMenu.addItem(.separator())
        applicationMenu.addItem(quitItem)
        applicationItem.submenu = applicationMenu
        mainMenu.addItem(applicationItem)

        let fileItem = NSMenuItem()
        let fileMenu = NSMenu(title: NSLocalizedString("File", comment: "File menu"))
        let printItem = NSMenuItem(
            title: NSLocalizedString("Print…", comment: "File menu: print the open document"),
            action: #selector(printOpenDocument(_:)),
            keyEquivalent: "p"
        )
        printItem.target = self
        fileMenu.addItem(printItem)
        fileItem.submenu = fileMenu
        mainMenu.addItem(fileItem)

        let editItem = NSMenuItem()
        let editMenu = NSMenu(title: NSLocalizedString("Edit", comment: "Edit menu"))
        let cutItem = NSMenuItem(
            title: NSLocalizedString("Cut", comment: "Edit menu: cut the selection"),
            action: #selector(NSText.cut(_:)),
            keyEquivalent: "x"
        )
        cutItem.target = nil
        editMenu.addItem(cutItem)
        let copyItem = NSMenuItem(
            title: NSLocalizedString("Copy", comment: "Edit menu: copy the selection"),
            action: #selector(NSText.copy(_:)),
            keyEquivalent: "c"
        )
        copyItem.target = nil
        editMenu.addItem(copyItem)
        let pasteItem = NSMenuItem(
            title: NSLocalizedString("Paste", comment: "Edit menu: paste from the clipboard"),
            action: #selector(NSText.paste(_:)),
            keyEquivalent: "v"
        )
        pasteItem.target = nil
        editMenu.addItem(pasteItem)
        editMenu.addItem(.separator())
        let selectAllItem = NSMenuItem(
            title: NSLocalizedString("Select All", comment: "Edit menu: select all content"),
            action: #selector(NSText.selectAll(_:)),
            keyEquivalent: "a"
        )
        selectAllItem.target = nil
        editMenu.addItem(selectAllItem)
        editItem.submenu = editMenu
        mainMenu.addItem(editItem)

        NSApplication.shared.mainMenu = mainMenu
    }

    @objc private func printOpenDocument(_ sender: Any?) {
        editorWindow.printOpenDocument()
    }

    private func launch(_ executableURL: URL, required: Bool) throws -> Process? {
        guard access(executableURL.path, X_OK) == 0 else {
            if required {
                throw NSError(
                    domain: "ch.manfredm.papyrus",
                    code: 1,
                    userInfo: [NSLocalizedDescriptionKey: String(
                        format: NSLocalizedString("Missing %@.", comment: "Error when a bundled executable is absent"),
                        executableURL.lastPathComponent
                    )]
                )
            }
            return nil
        }

        let process = Process()
        process.executableURL = executableURL
        // REQ-PAP-064 / DET-PAP-038: explicit automation is available in both
        // build profiles. Production Finder launches carry neither opt-in.
        if developmentEnvironmentSecretsEnabled
            || ProcessInfo.processInfo.arguments.contains("--test-provider-environment") {
            process.arguments = ["--test-provider-environment"]
        }
        // The server resolves its Application Support root from this variable
        // (default "Papyrus"); parent-to-child environment survives every
        // launch path, unlike the host's own environment across a Sparkle
        // relaunch. Never carries secrets — it is one bundle-declared folder
        // name.
        var environment = PapyrusServerEnvironment.sanitized(
            baseEnvironment: ProcessInfo.processInfo.environment,
            supportDirectoryName: supportDirectoryName,
            startupID: startupID,
            chooserEndpointPath: chooserEndpointURL?.path,
            deviceName: Host.current().localizedName ?? "This Mac",
            developmentEnvironmentSecretsEnabled: developmentEnvironmentSecretsEnabled,
            candidateAutomationEnabled: candidateAutomationEnabled
        )
        if let protectedLibraryPackageURL {
            environment["PAPYRUS_PROTECTED_LIBRARY_PACKAGE"] = protectedLibraryPackageURL.path
            environment["PAPYRUS_STORAGE_COORDINATOR"] = bundleMacOSURL
                .appendingPathComponent("PapyrusStorageCoordinator", isDirectory: false).path
        } else {
            environment.removeValue(forKey: "PAPYRUS_PROTECTED_LIBRARY_PACKAGE")
            environment.removeValue(forKey: "PAPYRUS_STORAGE_COORDINATOR")
        }
        if developmentDiagnosticsEnabled {
            guard let supportDirectoryURL else {
                throw CocoaError(.fileNoSuchFile)
            }
            try FileManager.default.createDirectory(
                at: supportDirectoryURL,
                withIntermediateDirectories: true
            )
            let logURL = supportDirectoryURL.appendingPathComponent("Papyrus.log", isDirectory: false)
            let fd = open(logURL.path, O_WRONLY | O_CREAT | O_APPEND | O_NOFOLLOW, mode_t(0o600))
            guard fd >= 0 else {
                throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EACCES)
            }
            var logStat = stat()
            guard fstat(fd, &logStat) == 0,
                  (logStat.st_mode & S_IFMT) == S_IFREG,
                  logStat.st_uid == getuid(),
                  fchmod(fd, mode_t(0o600)) == 0
            else {
                close(fd)
                throw CocoaError(.fileWriteNoPermission)
            }
            try serverLogHandle?.close()
            let logHandle = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
            try logHandle.seekToEnd()
            let separator = "\n=== Papyrus Dev server launch \(Date().formatted(.iso8601)) ===\n"
            try logHandle.write(contentsOf: Data(separator.utf8))
            serverLogHandle = logHandle
            process.standardOutput = logHandle
            process.standardError = logHandle
            environment["PAPYRUS_DEBUG"] = "1"
        } else {
            process.standardOutput = FileHandle.nullDevice
            process.standardError = FileHandle.nullDevice
        }
        process.environment = environment
        if ProcessInfo.processInfo.arguments.contains("--test-provider-environment"),
           environment["PAPYRUS_TEST_SUPPORT_ROOT"] != nil {
            guard let supportDirectoryURL else { throw CocoaError(.fileReadInvalidFileName) }
            try FileManager.default.createDirectory(
                at: supportDirectoryURL,
                withIntermediateDirectories: true
            )
            process.currentDirectoryURL = supportDirectoryURL
        }
        process.standardInput = FileHandle.nullDevice
        try process.run()
        return process
    }

    private func terminate(_ process: Process?) {
        guard let process, process.isRunning else { return }
        process.terminate()
    }

    /// DET-PAP-041 (issue #2459): on macOS wake, verify the loopback server,
    /// notify the editor window to refresh/reconnect, or relaunch if the
    /// managed server died during sleep.
    private func handleSystemDidWake() {
        guard !isTerminating, recoveryWindow == nil else { return }
        if let record = validatedRuntimeRecord() {
            authenticate(record) { [weak self] authenticated in
                guard let self, !self.isTerminating, self.recoveryWindow == nil else { return }
                if authenticated {
                    self.editorWindow.notifySystemDidWake()
                } else if self.serverProcess?.isRunning != true {
                    self.launchManagedProcesses()
                }
            }
        } else if serverProcess?.isRunning != true {
            launchManagedProcesses()
        }
    }

    private func reopenEditor() {
        guard let record = validatedRuntimeRecord() else { return }
        authenticate(record) { [weak self] authenticated in
            guard authenticated else { return }
            self?.openEditor(record)
        }
    }

    private func authenticate(
        _ record: RuntimeRecord,
        completion: @escaping (Bool) -> Void
    ) {
        guard let url = URL(string: "http://127.0.0.1:\(record.port)/api/node") else {
            completion(false)
            return
        }
        var request = URLRequest(url: url)
        request.timeoutInterval = 2
        request.setValue("Bearer \(record.token)", forHTTPHeaderField: "Authorization")
        URLSession.shared.dataTask(with: request) { data, response, _ in
            let value = data.flatMap {
                try? JSONSerialization.jsonObject(with: $0) as? [String: Any]
            }
            let authenticated = (response as? HTTPURLResponse).map {
                (200 ..< 300).contains($0.statusCode)
            } == true && value?["algorithm"] as? String == "ed25519"
                && value?["fingerprint"] is String
            DispatchQueue.main.async {
                completion(authenticated)
            }
        }.resume()
    }

    /// DET-PAP-041: wait for the managed server to write the runtime record
    /// and answer `GET /api/node` before loading the fragment-token URL.
    private func presentEditorWhenReady() {
        // A library-change relaunch can start while an earlier wait is still
        // polling; only the newest wait may act.
        editorPollGeneration += 1
        pollForEditor(editorPollGeneration)
    }

    private func pollForEditor(_ generation: Int) {
        guard !isTerminating, recoveryWindow == nil, generation == editorPollGeneration else { return }
        if let record = validatedRuntimeRecord() {
            authenticate(record) { [weak self] authenticated in
                guard let self, !self.isTerminating, self.recoveryWindow == nil,
                      generation == self.editorPollGeneration else { return }
                if authenticated {
                    self.openEditor(record)
                    return
                }
                self.scheduleEditorPoll(generation)
            }
            return
        }
        scheduleEditorPoll(generation)
    }

    private func scheduleEditorPoll(_ generation: Int) {
        guard !isTerminating, recoveryWindow == nil, generation == editorPollGeneration else { return }
        let converting = updateStartup()
        guard recoveryWindow == nil else { return }
        guard startupWaitBudget.continuePolling(converting: converting, serverRunning: serverProcess?.isRunning == true) else {
            showRecoveryWindow()
            return
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { [weak self] in
            self?.pollForEditor(generation)
        }
    }

    /// DET-PAP-285 / DET-PAP-364 (issue #1309): the server exited with the
    /// library-change status after recording a switch request. Start it again
    /// with the unchanged environment (same startup id, package and
    /// coordinator) and show the startup surface while it prepares the
    /// library. A second library-change exit before it reported ready opens
    /// recovery instead of relaunching in a loop.
    private func relaunchForLibraryChange() {
        guard libraryChangeRelaunch.libraryChangeExit() == .relaunch else {
            showRecoveryWindow()
            return
        }
        if let url = startupProgressURL { try? FileManager.default.removeItem(at: url) }
        startupWaitBudget = PapyrusStartupWaitBudget()
        editorWindow.presentStartup(
            message: NSLocalizedString("Opening Papyrus…", comment: "Startup waiting stage"),
            detail: NSLocalizedString("Starting the editor…", comment: "Startup step while the local editor starts")
        )
        launchManagedProcesses()
    }

    private func openEditor(_ record: RuntimeRecord) {
        guard let launchURL = URL(
            string: "http://127.0.0.1:\(record.port)/#token=\(record.token)"
        ) else { return }
        libraryChangeRelaunch.serverReady()
        editorWindow.present(url: launchURL)
        if let url = startupProgressURL { try? FileManager.default.removeItem(at: url) }
    }

    private func validatedRuntimeRecord() -> RuntimeRecord? {
        guard let runtimeRecordURL else { return nil }
        var metadata = stat()
        guard lstat(runtimeRecordURL.path, &metadata) == 0,
              metadata.st_mode & S_IFMT == S_IFREG,
              metadata.st_mode & 0o777 == 0o600,
              metadata.st_uid == getuid(),
              let data = try? Data(contentsOf: runtimeRecordURL),
              let record = try? JSONDecoder().decode(RuntimeRecord.self, from: data),
              record.pid > 0,
              validToken(record.token)
        else { return nil }
        // proc_pidpath is canonical (`/private/tmp/...`); Bundle.main may
        // still be the symlink (`/tmp/...`). Compare the same file.
        let actual = executablePath(for: record.pid).map {
            URL(fileURLWithPath: $0).resolvingSymlinksInPath().path
        }
        guard actual == serverURL.resolvingSymlinksInPath().path else { return nil }
        return record
    }

    private func validToken(_ token: String) -> Bool {
        let bytes = token.utf8
        return bytes.count == 64 && bytes.allSatisfy {
            (48 ... 57).contains($0) || (97 ... 102).contains($0)
        }
    }

    private func executablePath(for pid: Int32) -> String? {
        var buffer = [CChar](repeating: 0, count: 4096)
        let length = proc_pidpath(pid, &buffer, UInt32(buffer.count))
        guard length > 0 else { return nil }
        return String(cString: buffer)
    }

    /// REQ-PAP-061 / DET-PAP-041: this recovery surface belongs to the native
    /// host, not the local server, so Sparkle remains usable after server
    /// startup failures. Server diagnostics and secrets are never rendered.
    private func showRecoveryWindow() {
        editorWindow.hideStartup()
        // REQ-PAP-059 / DET-PAP-034: the release harness owns automated
        // failure reporting. Never interrupt the user's desktop with candidate
        // recovery UI; termination remains observable by the launch probe.
        if candidateAutomationEnabled {
            NSApplication.shared.terminate(nil)
            return
        }
        if let recoveryWindow {
            recoveryWindow.makeKeyAndOrderFront(nil)
            NSApplication.shared.activate(ignoringOtherApps: true)
            return
        }

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 460, height: 230),
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        window.title = NSLocalizedString("Papyrus Recovery", comment: "Recovery window title (keep the product name)")
        window.isReleasedWhenClosed = false
        window.center()

        let title = NSTextField(labelWithString:
            NSLocalizedString("Papyrus could not start", comment: "Recovery window heading"))
        title.font = NSFont.systemFont(ofSize: 22, weight: .semibold)
        title.alignment = .center

        let explanation = NSTextField(wrappingLabelWithString:
            NSLocalizedString(
                "The local editor service stopped before Papyrus was ready. You can still check for and install a signed update.",
                comment: "Recovery window explanation"
            )
        )
        explanation.font = NSFont.systemFont(ofSize: 14)
        explanation.alignment = .center
        explanation.textColor = .secondaryLabelColor

        let updateButton = NSButton(
            title: NSLocalizedString("Check for Updates", comment: "Recovery window: check for a signed update"),
            target: self,
            action: #selector(checkForUpdates(_:))
        )
        updateButton.bezelStyle = .rounded
        updateButton.keyEquivalent = "\r"

        let quitButton = NSButton(
            title: NSLocalizedString("Quit Papyrus", comment: "Application menu: quit item (keep the product name Papyrus)"),
            target: NSApplication.shared,
            action: #selector(NSApplication.terminate(_:))
        )
        quitButton.bezelStyle = .rounded

        let buttons = NSStackView(views: [quitButton, updateButton])
        buttons.orientation = .horizontal
        buttons.spacing = 12
        buttons.alignment = .centerY

        let content = NSStackView(views: [title, explanation, buttons])
        content.orientation = .vertical
        content.alignment = .centerX
        content.spacing = 22
        content.edgeInsets = NSEdgeInsets(top: 28, left: 32, bottom: 28, right: 32)
        window.contentView = content
        NSLayoutConstraint.activate([
            explanation.widthAnchor.constraint(lessThanOrEqualToConstant: 390),
        ])

        recoveryWindow = window
        window.makeKeyAndOrderFront(nil)
        NSApplication.shared.activate(ignoringOtherApps: true)
    }

    @objc private func checkForUpdates(_ sender: Any?) {
        updaterController?.checkForUpdates(sender)
    }
}

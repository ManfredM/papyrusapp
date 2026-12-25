import Foundation
import Darwin
import CryptoKit

/// DET-PAP-285: the server cannot safely treat an iCloud container as an
/// ordinary directory. This tiny, separately invoked helper makes every
/// protected-package file transfer through NSFileCoordinator.
@main
struct PapyrusStorageCoordinator {
    static func main() {
        do {
            let arguments = CommandLine.arguments
            // DET-PAP-285 (issue #1309): single-path discovery and delivery
            // operations. Only `status` writes to stdout: one JSON object.
            if arguments.count == 3, ["status", "download", "remove", "conflicts"].contains(arguments[1]) {
                guard arguments[2].hasPrefix("/") else { throw CoordinatorError.usage }
                let item = URL(fileURLWithPath: arguments[2])
                switch arguments[1] {
                case "status": print(try coordinatedStatus(item))
                case "download": try startDownload(item)
                case "conflicts": print(try coordinatedConflicts(item))
                default: try coordinatedRemove(item)
                }
                return
            }
            // DET-PAP-285 (issue #1592): remove the conflict versions of HEAD
            // that a plan names by library and generation.
            if arguments.count == 4, arguments[1] == "resolve" {
                guard arguments[2].hasPrefix("/"), arguments[3].hasPrefix("/") else { throw CoordinatorError.usage }
                print(try coordinatedResolve(URL(fileURLWithPath: arguments[2]), plan: URL(fileURLWithPath: arguments[3])))
                return
            }
            // DET-PAP-341 (issue #1733): remove the index nodes and objects a
            // plan names by digest from one Papyrus package.
            if arguments.count == 4, arguments[1] == "prune" {
                guard arguments[2].hasPrefix("/"), arguments[3].hasPrefix("/") else { throw CoordinatorError.usage }
                try coordinatedPrune(plan: URL(fileURLWithPath: arguments[2]), receipt: URL(fileURLWithPath: arguments[3]))
                return
            }
            guard arguments.count == 4,
                  ["read", "write", "create", "batch", "verify"].contains(arguments[1])
            else { throw CoordinatorError.usage }
            let source = URL(fileURLWithPath: arguments[2], isDirectory: false)
            let destination = URL(fileURLWithPath: arguments[3], isDirectory: false)
            if arguments[1] == "verify" {
                try coordinatedVerify(plan: source, receipt: destination)
            } else if arguments[1] == "batch" {
                try coordinatedBatch(plan: source, receipt: destination)
            } else if arguments[1] == "read" {
                try coordinatedRead(source: source, destination: destination)
                progressMark()
            } else if arguments[1] == "create" {
                try coordinatedCreate(source: source, destination: destination)
            } else {
                try coordinatedWrite(source: source, destination: destination)
                progressMark()
            }
        } catch CoordinatorError.destinationExists {
            // DET-PAP-285 / DET-PAP-287: a HEAD that appeared first (another
            // Mac's first publication) is a distinct outcome, status 3.
            FileHandle.standardError.write(Data("Papyrus storage coordination: destination already exists\n".utf8))
            Darwin.exit(3)
        } catch {
            FileHandle.standardError.write(Data("Papyrus storage coordination failed: \(error)\n".utf8))
            Darwin.exit(1)
        }
    }

    // DET-PAP-285 (issue #1309): only Foundation knows whether a downloaded
    // file is still the version iCloud holds. Metadata-only coordination never
    // starts a download of a dataless HEAD.
    private static func coordinatedStatus(_ item: URL) throws -> String {
        var coordinationError: NSError?
        var result = ""
        var didRun = false
        NSFileCoordinator(filePresenter: nil).coordinate(
            readingItemAt: item, options: [.immediatelyAvailableMetadataOnly], error: &coordinationError
        ) { url in
            didRun = true
            var metadata = stat()
            let exists = lstat(url.path, &metadata) == 0
            var ubiquitous = false
            var downloadingStatus = "null"
            var downloading = false
            var conflicts = false
            if exists {
                // A fresh URL, so no cached resource value can answer.
                let fresh = URL(fileURLWithPath: url.path)
                let values = try? fresh.resourceValues(forKeys: [
                    .isUbiquitousItemKey, .ubiquitousItemDownloadingStatusKey,
                    .ubiquitousItemIsDownloadingKey, .ubiquitousItemHasUnresolvedConflictsKey,
                ])
                ubiquitous = values?.isUbiquitousItem == true
                if ubiquitous {
                    switch values?.ubiquitousItemDownloadingStatus {
                    case URLUbiquitousItemDownloadingStatus.current?: downloadingStatus = "\"current\""
                    case URLUbiquitousItemDownloadingStatus.downloaded?: downloadingStatus = "\"downloaded\""
                    // An unknown or absent state is never reported as current.
                    default: downloadingStatus = "\"not-downloaded\""
                    }
                    downloading = values?.ubiquitousItemIsDownloading == true
                    let versions = NSFileVersion.unresolvedConflictVersionsOfItem(at: fresh) ?? []
                    conflicts = values?.ubiquitousItemHasUnresolvedConflicts == true || !versions.isEmpty
                }
            }
            result = "{\"schema\":1,\"exists\":\(exists),\"ubiquitous\":\(ubiquitous),"
                + "\"downloading_status\":\(downloadingStatus),\"downloading\":\(downloading),"
                + "\"conflicts\":\(conflicts)}"
        }
        if let coordinationError { throw coordinationError }
        guard didRun else { throw CoordinatorError.notExecuted }
        return result
    }

    // DET-PAP-285 (issue #1592): the content of every unresolved conflict
    // version of HEAD, so Rust can decide which ones are stale.
    private static func conflictVersions(_ url: URL) -> [NSFileVersion] {
        let fresh = URL(fileURLWithPath: url.path)
        guard (try? fresh.resourceValues(forKeys: [.isUbiquitousItemKey]))?.isUbiquitousItem == true else { return [] }
        return NSFileVersion.unresolvedConflictVersionsOfItem(at: fresh) ?? []
    }

    private static func versionText(_ version: NSFileVersion) -> String? {
        guard let data = try? Data(contentsOf: version.url), data.count <= 4096 else { return nil }
        return String(data: data, encoding: .utf8)
    }

    private static func jsonLine(_ object: Any) throws -> String {
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys, .withoutEscapingSlashes])
        return String(decoding: data, as: UTF8.self)
    }

    private static func coordinatedConflicts(_ item: URL) throws -> String {
        var coordinationError: NSError?
        var versions: [Any] = []
        var metadata = stat()
        if lstat(item.path, &metadata) == 0 {
            NSFileCoordinator(filePresenter: nil).coordinate(
                readingItemAt: item, options: [], error: &coordinationError
            ) { url in
                versions = conflictVersions(url).map { version in
                    ["head": versionText(version) as Any? ?? NSNull()]
                }
            }
        }
        if let coordinationError { throw coordinationError }
        return "{\"schema\":1,\"versions\":\(try jsonLine(versions))}"
    }

    private struct ResolvePlan: Decodable {
        let schema: Int
        let library_id: String
        let generations: [String]
    }

    private struct HeadIdentity: Decodable {
        let library_id: String
        let generation: String
    }

    // Content is re-read inside the coordinated write, so a version that
    // changed since `conflicts` is never removed by a stale plan.
    private static func coordinatedResolve(_ item: URL, plan: URL) throws -> String {
        let decoded = try JSONDecoder().decode(ResolvePlan.self, from: Data(contentsOf: plan))
        guard decoded.schema == 1 else { throw CoordinatorError.usage }
        let allowed = Set(decoded.generations)
        var coordinationError: NSError?
        var removed = 0
        var remaining = 0
        var metadata = stat()
        if lstat(item.path, &metadata) == 0 {
            NSFileCoordinator(filePresenter: nil).coordinate(
                writingItemAt: item, options: [], error: &coordinationError
            ) { url in
                for version in conflictVersions(url) {
                    guard let text = versionText(version),
                          let head = try? JSONDecoder().decode(HeadIdentity.self, from: Data(text.utf8)),
                          head.library_id == decoded.library_id,
                          allowed.contains(head.generation)
                    else { remaining += 1; continue }
                    do { try version.remove() } catch { version.isResolved = true }
                    removed += 1
                }
            }
        }
        if let coordinationError { throw coordinationError }
        return "{\"schema\":1,\"removed\":\(removed),\"remaining\":\(remaining)}"
    }

    // DET-PAP-285: ask iCloud to fetch the item and return at once. An item
    // outside iCloud is already local; a missing item is a failure.
    private static func startDownload(_ item: URL) throws {
        var metadata = stat()
        guard lstat(item.path, &metadata) == 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(ENOENT))
        }
        let values = try URL(fileURLWithPath: item.path).resourceValues(forKeys: [.isUbiquitousItemKey])
        guard values.isUbiquitousItem == true else { return }
        try FileManager.default.startDownloadingUbiquitousItem(at: item)
    }

    // DET-PAP-285 / DET-PAP-287: the first HEAD is created, never replaced.
    // Existence is checked inside the coordinated write, and the final rename
    // is exclusive, so a HEAD that arrives meanwhile is never overwritten.
    private static func coordinatedCreate(source: URL, destination: URL) throws {
        try FileManager.default.createDirectory(
            at: destination.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        var coordinationError: NSError?
        var operationError: Error?
        NSFileCoordinator(filePresenter: nil).coordinate(
            writingItemAt: destination, options: [], error: &coordinationError
        ) { url in
            do {
                var metadata = stat()
                guard lstat(url.path, &metadata) != 0 else { throw CoordinatorError.destinationExists }
                try copyAtomically(source: source, destination: url, exclusive: true)
            } catch { operationError = error }
        }
        if let coordinationError { throw coordinationError }
        if let operationError { throw operationError }
    }

    // DET-PAP-287: Replace deletes the destination package only after Rust
    // kept it as a verified library copy. Only a Papyrus package directory is
    // accepted; an already absent package is the outcome of an earlier retry.
    private static func coordinatedRemove(_ item: URL) throws {
        guard item.lastPathComponent.hasSuffix(".papyruslibrary") else { throw CoordinatorError.usage }
        var metadata = stat()
        guard lstat(item.path, &metadata) == 0 else { return }
        guard metadata.st_mode & S_IFMT == S_IFDIR else { throw CoordinatorError.usage }
        var coordinationError: NSError?
        var operationError: Error?
        NSFileCoordinator(filePresenter: nil).coordinate(
            writingItemAt: item, options: .forDeleting, error: &coordinationError
        ) { url in
            do { try FileManager.default.removeItem(at: url) }
            catch { operationError = error }
        }
        if let coordinationError { throw coordinationError }
        if let operationError { throw operationError }
        let parent = open(item.deletingLastPathComponent().path, O_RDONLY)
        guard parent >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        defer { close(parent) }
        guard fsync(parent) == 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
    }

    // DET-PAP-341 (issue #1733): the cleanup of a package. The plan names one
    // Papyrus package and at most 128 SHA-256 digests; only `index/<digest>`
    // and `objects/<digest>` inside that package can be removed, each under
    // its own delete coordination. A file that is already gone is counted as
    // absent. Package and names are checked before the first file is removed.
    private struct PrunePlan: Decodable {
        let schema: Int
        let package: String
        let index: [String]
        let objects: [String]
    }
    private static func coordinatedPrune(plan: URL, receipt: URL) throws {
        let request = try JSONDecoder().decode(PrunePlan.self, from: Data(contentsOf: plan))
        let package = URL(fileURLWithPath: request.package, isDirectory: true)
        let hex = Set("0123456789abcdef")
        guard request.schema == 1, request.package.hasPrefix("/"),
              package.lastPathComponent.hasSuffix(".papyruslibrary"),
              request.index.count + request.objects.count <= 128,
              (request.index + request.objects).allSatisfy({ $0.count == 64 && $0.allSatisfy(hex.contains) })
        else { throw CoordinatorError.usage }
        var metadata = stat()
        guard lstat(package.path, &metadata) == 0, metadata.st_mode & S_IFMT == S_IFDIR else { throw CoordinatorError.usage }
        var removed = 0
        var absent = 0
        for (folder, digests) in [("index", request.index), ("objects", request.objects)] where !digests.isEmpty {
            let directory = package.appendingPathComponent(folder, isDirectory: true)
            for digest in digests {
                let item = directory.appendingPathComponent(digest, isDirectory: false)
                var entry = stat()
                guard lstat(item.path, &entry) == 0 else { absent += 1; progressMark(); continue }
                guard entry.st_mode & S_IFMT == S_IFREG else { throw CoordinatorError.usage }
                var coordinationError: NSError?
                var operationError: Error?
                NSFileCoordinator(filePresenter: nil).coordinate(
                    writingItemAt: item, options: .forDeleting, error: &coordinationError
                ) { url in
                    do { try FileManager.default.removeItem(at: url) }
                    catch { operationError = error }
                }
                if let coordinationError { throw coordinationError }
                if let operationError { throw operationError }
                removed += 1
                progressMark()
            }
            let handle = open(directory.path, O_RDONLY)
            guard handle >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
            defer { close(handle) }
            guard fsync(handle) == 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        }
        let data = try JSONSerialization.data(withJSONObject: ["removed": removed, "absent": absent])
        try data.write(to: receipt, options: .atomic)
    }

    // DET-PAP-341: one process coordinates only the changed immutable objects
    // and index nodes. Every receipt counts a verified destination, not a
    // queued copy; failure leaves HEAD selection to the Rust transaction.
    private struct Transfer: Decodable {
        let source: String
        let destination: String
        let sha256: String
        let length: UInt64
    }

    private static func digest(_ url: URL) throws -> (String, UInt64) {
        let file = try FileHandle(forReadingFrom: url)
        defer { try? file.close() }
        var hash = SHA256()
        var length: UInt64 = 0
        while let data = try file.read(upToCount: 1_048_576), !data.isEmpty {
            hash.update(data: data)
            length += UInt64(data.count)
        }
        return (hash.finalize().map { String(format: "%02x", $0) }.joined(), length)
    }

    private static func coordinatedBatch(plan: URL, receipt: URL) throws {
        let transfers = try JSONDecoder().decode([Transfer].self, from: Data(contentsOf: plan))
        guard transfers.count <= 128 else { throw CoordinatorError.usage }
        for transfer in transfers {
            let source = URL(fileURLWithPath: transfer.source)
            let destination = URL(fileURLWithPath: transfer.destination)
            guard transfer.source.hasPrefix("/"), transfer.destination.hasPrefix("/"),
                  transfer.sha256.count == 64 else { throw CoordinatorError.usage }
            try coordinatedWrite(source: source, destination: destination, expected: transfer)
            progressMark()
        }
        let data = try JSONSerialization.data(withJSONObject: ["completed": transfers.count, "total": transfers.count])
        try data.write(to: receipt, options: .atomic)
    }

    private struct Verification: Decodable {
        let source: String
        let sha256: String
        let length: UInt64
    }
    // REQ-PAP-346: authenticate a bounded group without spawning per object
    // or copying unchanged payloads into temporary files.
    private static func coordinatedVerify(plan: URL, receipt: URL) throws {
        let objects = try JSONDecoder().decode([Verification].self, from: Data(contentsOf: plan))
        guard objects.count <= 128 else { throw CoordinatorError.usage }
        for object in objects {
            guard object.source.hasPrefix("/"), object.sha256.count == 64 else { throw CoordinatorError.usage }
            var coordinationError: NSError?
            var operationError: Error?
            var didRun = false
            let item = URL(fileURLWithPath: object.source)
            whileDownloading(item) {
                NSFileCoordinator(filePresenter: nil).coordinate(
                    readingItemAt: item, options: [], error: &coordinationError
                ) { url in
                    didRun = true
                    do {
                        let actual = try digest(url)
                        guard actual.0 == object.sha256, actual.1 == object.length else { throw CoordinatorError.integrity }
                    } catch { operationError = error }
                }
            }
            if let coordinationError { throw coordinationError }
            if let operationError { throw operationError }
            guard didRun else { throw CoordinatorError.notExecuted }
            progressMark()
        }
        let data = try JSONSerialization.data(withJSONObject: ["completed": objects.count, "total": objects.count])
        try data.write(to: receipt, options: .atomic)
    }

    private static func coordinatedRead(source: URL, destination: URL) throws {
        let coordinator = NSFileCoordinator(filePresenter: nil)
        var coordinationError: NSError?
        var operationError: Error?
        var didRun = false
        whileDownloading(source) {
            coordinator.coordinate(readingItemAt: source, options: [], error: &coordinationError) { url in
                didRun = true
                do { try copyAtomically(source: url, destination: destination) }
                catch { operationError = error }
            }
        }
        if let coordinationError { throw coordinationError }
        if let operationError { throw operationError }
        guard didRun else { throw CoordinatorError.notExecuted }
    }

    private static func coordinatedWrite(source: URL, destination: URL, expected: Transfer? = nil) throws {
        // REQ-PAP-346: addressed objects are immutable. Verify and reuse them
        // under read coordination instead of replacing a protected 0400 file.
        if let expected, FileManager.default.fileExists(atPath: destination.path) {
            var coordinationError: NSError?
            var operationError: Error?
            whileDownloading(destination) {
                NSFileCoordinator(filePresenter: nil).coordinate(readingItemAt: destination, options: [], error: &coordinationError) { url in
                    do {
                        let actual = try digest(url)
                        guard actual.0 == expected.sha256, actual.1 == expected.length else { throw CoordinatorError.integrity }
                    } catch { operationError = error }
                }
            }
            if let coordinationError { throw coordinationError }
            if let operationError { throw operationError }
            return
        }
        try FileManager.default.createDirectory(
            at: destination.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        let coordinator = NSFileCoordinator(filePresenter: nil)
        var coordinationError: NSError?
        var operationError: Error?
        coordinator.coordinate(writingItemAt: destination, options: .forReplacing, error: &coordinationError) { url in
            do {
                try copyAtomically(source: source, destination: url)
                if let expected {
                    let verified = try digest(url)
                    guard verified.0 == expected.sha256, verified.1 == expected.length else {
                        throw CoordinatorError.integrity
                    }
                    try FileManager.default.setAttributes([.posixPermissions: 0o400], ofItemAtPath: url.path)
                }
            }
            catch { operationError = error }
        }
        if let coordinationError { throw coordinationError }
        if let operationError { throw operationError }
    }

    private static func copyAtomically(source: URL, destination: URL, exclusive: Bool = false) throws {
        let manager = FileManager.default
        let parent = destination.deletingLastPathComponent()
        try manager.createDirectory(at: parent, withIntermediateDirectories: true)
        let temporary = parent.appendingPathComponent(".papyrus-coordinated-\(UUID().uuidString)")
        defer { try? manager.removeItem(at: temporary) }
        try manager.copyItem(at: source, to: temporary)
        // Issue #1733: a copy keeps its source's modification date. In the
        // package the date must say when the file was put there; the cleanup
        // never removes a file younger than its grace period.
        try manager.setAttributes([.modificationDate: Date()], ofItemAtPath: temporary.path)
        let staged = try FileHandle(forReadingFrom: temporary)
        defer { try? staged.close() }
        try staged.synchronize()
        if exclusive {
            // DET-PAP-285 `create`: never replace a destination that exists.
            guard renamex_np(temporary.path, destination.path, UInt32(RENAME_EXCL)) == 0 else {
                if errno == EEXIST { throw CoordinatorError.destinationExists }
                throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
            }
        } else if manager.fileExists(atPath: destination.path) {
            _ = try manager.replaceItemAt(destination, withItemAt: temporary)
        } else {
            try manager.moveItem(at: temporary, to: destination)
        }
        try manager.setAttributes([.posixPermissions: 0o600], ofItemAtPath: destination.path)
        let directory = open(parent.path, O_RDONLY)
        guard directory >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        defer { close(directory) }
        guard fsync(directory) == 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
    }

    // REQ-PAP-346 / DET-PAP-341 (issue #1316): the server stops this helper
    // after a stall window without a mark, never after a fixed total time.
    // stdout carries only marks for transfer operations.
    private static func progressMark() {
        FileHandle.standardOutput.write(Data("\n".utf8))
    }

    // DET-PAP-341 (issue #1316): a coordinated read of an iCloud item that is
    // not on this Mac blocks until iCloud has downloaded it. Neither the file's
    // allocated size nor its published Progress changes before the download
    // completes (measured on macOS 26), so iCloud's own downloading state,
    // without a download error, is the only liveness signal. A download iCloud
    // does not report as running makes no marks and meets the stall window.
    private static func whileDownloading(_ item: URL, _ body: () -> Void) {
        let keys: Set<URLResourceKey> = [.isUbiquitousItemKey, .ubiquitousItemDownloadingStatusKey]
        guard let values = try? URL(fileURLWithPath: item.path).resourceValues(forKeys: keys),
              values.isUbiquitousItem == true,
              values.ubiquitousItemDownloadingStatus != .current
        else { return body() }
        let finished = DispatchSemaphore(value: 0)
        let watcher = Thread {
            while finished.wait(timeout: .now() + .milliseconds(250)) == .timedOut {
                let fresh = URL(fileURLWithPath: item.path)
                let state = try? fresh.resourceValues(forKeys: [
                    .ubiquitousItemIsDownloadingKey, .ubiquitousItemDownloadingErrorKey,
                ])
                if state?.ubiquitousItemIsDownloading == true, state?.ubiquitousItemDownloadingError == nil {
                    progressMark()
                }
            }
        }
        watcher.start()
        body()
        finished.signal()
    }

    private enum CoordinatorError: Error { case usage, integrity, destinationExists, notExecuted }
}

import Foundation
import os
import Sparkle

/// DET-PAP-035: turn Sparkle's install-on-next-quit automatic state into an
/// immediate authenticated install and relaunch for the long-running P2P host.
///
/// DET-PAP-110 / REQ-PAP-137 (issue #217): this immediate install is the
/// unattended fallback for a node that is never quit — it must always land on
/// its own. The install/relaunch itself is now graceful for the always-on node:
/// the host terminates the server with SIGTERM (DET-PAP-041), which the server
/// drains on (DET-PAP-107), carrying the session token forward and suppressing a
/// duplicate browser tab (DET-PAP-108) so the one open editor window reloads in
/// place. The scheduled check cadence is one hour (packaged Info.plist,
/// DET-PAP-110). In-app update *awareness* and bounded *deferral* while the user
/// is actively writing are staged on top of this fallback and require an
/// installed, signed, attended run to exercise (ST-PAP-106 / AT-PAP-073); until
/// then the silent immediate install below remains the behaviour.
///
/// REQ-PAP-061 / DET-PAP-035 (issue #1427): every updater decision is written
/// to the unified log (category `updater`), so a check that finds nothing, a
/// slow download or a refused update shows its reason instead of silence.
final class ImmediateUpdaterDelegate: NSObject, SPUUpdaterDelegate {
    typealias Record = (OSLogType, String) -> Void

    private let record: Record
    private var launchCheckPending = false
    private var origin = "scheduled"
    private var downloadStarted: Date?

    init(record: Record? = nil) {
        if let record {
            self.record = record
        } else {
            let logger = Logger(subsystem: Bundle.main.bundleIdentifier ?? "ch.manfredm.papyrus", category: "updater")
            self.record = { level, message in logger.log(level: level, "\(message, privacy: .public)") }
        }
    }

    /// The host calls this right before `checkForUpdatesInBackground()`, so
    /// the next background check is reported as the launch-time check.
    func noteLaunchCheck() {
        launchCheckPending = true
    }

    private func note(_ message: String) { record(.default, message) }
    private func fail(_ message: String) { record(.error, message) }

    private static func isNoUpdate(_ error: NSError) -> Bool {
        error.domain == SUSparkleErrorDomain && error.code == Int(SUError.noUpdateError.rawValue)
    }

    private static func describe(_ error: Error) -> String {
        let error = error as NSError
        return "\(error.domain) \(error.code): \(error.localizedDescription)"
    }

    private static func version(_ item: SUAppcastItem) -> String {
        item.displayVersionString
    }

    private func elapsed() -> String {
        guard let downloadStarted else { return "unknown time" }
        return String(format: "%.1f s", Date().timeIntervalSince(downloadStarted))
    }

    static func reason(_ reason: SPUNoUpdateFoundReason?) -> String {
        switch reason {
        case .onLatestVersion: return "on the latest version"
        case .onNewerThanLatestVersion: return "newer than the latest version in the feed"
        case .systemIsTooOld: return "this macOS is too old for the update"
        case .systemIsTooNew: return "this macOS is too new for the update"
        case .hardwareDoesNotSupportARM64: return "this Mac does not support the update's architecture"
        default: return "unknown"
        }
    }

    func updater(_ updater: SPUUpdater, mayPerform updateCheck: SPUUpdateCheck) throws {
        switch updateCheck {
        case .updates:
            origin = "Check for Updates"
        case .updatesInBackground:
            origin = launchCheckPending ? "launch" : "scheduled"
            launchCheckPending = false
        default:
            origin = "information"
        }
        note("check started (\(origin))")
    }

    func updater(_ updater: SPUUpdater, didFinishLoading appcast: SUAppcast) {
        feedLoaded(itemCount: appcast.items.count)
    }

    func feedLoaded(itemCount: Int) {
        note("feed loaded: \(itemCount) items")
    }

    func updater(_ updater: SPUUpdater, didFindValidUpdate item: SUAppcastItem) {
        note("update found: \(Self.version(item)) (\(item.versionString)) from the \(origin) check")
    }

    func updaterDidNotFindUpdate(_ updater: SPUUpdater, error: Error) {
        let info = (error as NSError).userInfo
        let raw = (info[SPUNoUpdateFoundReasonKey] as? NSNumber)?.int32Value
        let latest = (info[SPULatestAppcastItemFoundKey] as? SUAppcastItem).map(Self.version) ?? "none"
        note("no update from the \(origin) check: \(Self.reason(raw.flatMap(SPUNoUpdateFoundReason.init(rawValue:)))); latest in the feed: \(latest)")
    }

    func updater(_ updater: SPUUpdater, willDownloadUpdate item: SUAppcastItem, with request: NSMutableURLRequest) {
        downloadStarted = Date()
        note("download started: \(Self.version(item)), \(item.contentLength) bytes expected")
    }

    func updater(_ updater: SPUUpdater, didDownloadUpdate item: SUAppcastItem) {
        note("download finished: \(Self.version(item)) after \(elapsed())")
    }

    func updater(_ updater: SPUUpdater, failedToDownloadUpdate item: SUAppcastItem, error: Error) {
        fail("download failed: \(Self.version(item)) after \(elapsed()): \(Self.describe(error))")
    }

    func userDidCancelDownload(_ updater: SPUUpdater) {
        note("download cancelled")
    }

    func updater(_ updater: SPUUpdater, willExtractUpdate item: SUAppcastItem) {
        note("extracting \(Self.version(item))")
    }

    func updater(_ updater: SPUUpdater, didExtractUpdate item: SUAppcastItem) {
        note("extracted \(Self.version(item))")
    }

    func updater(_ updater: SPUUpdater, userDidMake choice: SPUUserUpdateChoice, forUpdate updateItem: SUAppcastItem, state: SPUUserUpdateState) {
        userChose(choice, for: updateItem)
    }

    func userChose(_ choice: SPUUserUpdateChoice, for updateItem: SUAppcastItem) {
        let name: String
        switch choice {
        case .install: name = "install"
        case .skip: name = "skip"
        default: name = "dismiss"
        }
        note("user chose \(name) for \(Self.version(updateItem))")
    }

    func updater(
        _ updater: SPUUpdater,
        willInstallUpdateOnQuit item: SUAppcastItem,
        immediateInstallationBlock immediateInstallHandler: @escaping () -> Void
    ) -> Bool {
        note("ready to install \(Self.version(item)); installing now")
        DispatchQueue.main.async(execute: immediateInstallHandler)
        return true
    }

    func updater(_ updater: SPUUpdater, willInstallUpdate item: SUAppcastItem) {
        note("install started: \(Self.version(item))")
    }

    func updaterWillRelaunchApplication(_ updater: SPUUpdater) {
        note("relaunching")
    }

    func updater(_ updater: SPUUpdater, didAbortWithError error: Error) {
        let error = error as NSError
        // SUNoUpdateError is the not-found outcome, already logged with its reason.
        if Self.isNoUpdate(error) { return }
        fail("update aborted: \(Self.describe(error))")
    }

    func updater(_ updater: SPUUpdater, didFinishUpdateCycleFor updateCheck: SPUUpdateCheck, error: Error?) {
        if let error, !Self.isNoUpdate(error as NSError) {
            fail("\(origin) check finished with error: \(Self.describe(error))")
        } else {
            note("\(origin) check finished")
        }
    }

    func updater(_ updater: SPUUpdater, willScheduleUpdateCheckAfterDelay delay: TimeInterval) {
        note("next scheduled check in \(Int(delay.rounded())) s")
    }

    func updaterWillNotScheduleUpdateCheck(_ updater: SPUUpdater) {
        note("no scheduled check")
    }
}

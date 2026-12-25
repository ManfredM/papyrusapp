import AppKit
import WebKit

/// REQ-PAP-346 / DET-PAP-341: conversion and workspace readiness have
/// separate waiting budgets; repeated ready signals cannot extend startup.
struct PapyrusStartupWaitBudget {
    private var remaining = 150
    mutating func continuePolling(converting: Bool, serverRunning: Bool) -> Bool {
        if converting && serverRunning { remaining = 150; return true }
        guard remaining > 0 else { return false }
        remaining -= 1
        return true
    }
}

/// DET-PAP-341: the startup stages the server reports, and what the window
/// says for each. Every stage but `ready` is preparation, so the wait budget
/// keeps resetting while it is reported (issue #1325).
enum PapyrusStartupStage {
    static let known = ["checking", "catching-up", "repairing", "converting", "verifying", "indexing", "selecting", "joining", "ready", "failed"]

    static func isPreparing(_ stage: String) -> Bool { stage != "ready" }

    static func message(_ stage: String) -> String {
        switch stage {
        case "checking": return NSLocalizedString("Checking your library…", comment: "Startup waiting stage")
        case "catching-up": return NSLocalizedString("Catching up with recent changes…", comment: "Startup waiting stage")
        case "repairing": return NSLocalizedString("Repairing your library…", comment: "Startup waiting stage")
        case "joining": return NSLocalizedString("Getting your iCloud library…", comment: "Startup waiting stage")
        case "ready": return NSLocalizedString("Opening Papyrus…", comment: "Startup waiting stage")
        default: return NSLocalizedString("Converting your library…", comment: "Startup waiting stage")
        }
    }

    static func detail(_ stage: String) -> String {
        let key: String
        switch stage {
        case "joining": key = "Bringing your documents to this Mac…"
        case "repairing": key = "Papyrus is restoring the last verified state and preserving unexpected changes."
        case "catching-up": key = "Papyrus is reading what changed in your library while it was closed. This can take a few minutes."
        case "checking": key = "Comparing this library with its last verified copy…"
        case "ready": key = "Waiting for the editor to answer…"
        default: key = "This happens once. Please wait until conversion finishes."
        }
        return NSLocalizedString(key, comment: "Startup waiting explanation")
    }
}

/// DET-PAP-285 / DET-PAP-364 (issue #1309): the server ends itself with
/// status 75 to switch the working library before stores open. The host
/// relaunches it once; a second library-change exit before the relaunched
/// server reported ready is a failure and opens recovery.
struct PapyrusLibraryChangeRelaunch {
    static let exitStatus: Int32 = 75
    enum Decision: Equatable { case relaunch, recovery }
    private(set) var awaitingReady = false

    static func isLibraryChange(reason: Process.TerminationReason, status: Int32) -> Bool {
        reason == .exit && status == exitStatus
    }

    mutating func libraryChangeExit() -> Decision {
        if awaitingReady { return .recovery }
        awaitingReady = true
        return .relaunch
    }

    mutating func serverReady() { awaitingReady = false }

    /// The startup line naming the computer and last change of a library
    /// being joined; nil unless the progress file carries both values.
    static func startupSourceLine(device: String?, changedUnixMs: UInt64?, locale: Locale = .current) -> String? {
        guard let device = device?.trimmingCharacters(in: .whitespacesAndNewlines), !device.isEmpty,
              device.count <= 256, let changedUnixMs, changedUnixMs > 0
        else { return nil }
        let changed = Date(timeIntervalSince1970: TimeInterval(changedUnixMs) / 1000)
            .formatted(Date.FormatStyle(date: .abbreviated, time: .shortened).locale(locale))
        return String(
            format: NSLocalizedString("Your library from “%@”, last changed %@", comment: "Startup: source computer and last change of a joined iCloud library"),
            device, changed
        )
    }
}

/// REQ-PAP-059 / DET-PAP-041 (issue #1372): the titlebar takes the colour of
/// the page's chrome, the header bar when there is one and the page
/// background otherwise, so the window frame and the app read as one surface
/// in the app's own light or dark mode and library palette.
enum PapyrusTitlebarColour {
    static let messageName = "papyrusTitlebarColour"

    /// Posts the resolved chrome colour once at load and again whenever mode,
    /// palette or header change; unchanged values are not posted twice.
    static let script = """
        (() => {
          const handler = window.webkit?.messageHandlers?.\(messageName);
          if (!handler) return;
          let last = '', queued = false;
          const opaque = (value) => value && value !== 'transparent' && !/^rgba\\(.*,\\s*0\\)$/.test(value);
          const chrome = () => {
            // Issue #1409: the frame shows the chrome surface; the title row is transparent.
            const frame = document.querySelector('.app-frame');
            const candidates = [frame, document.body, document.documentElement];
            for (const element of candidates) {
              if (!element) continue;
              const value = getComputedStyle(element).backgroundColor;
              if (opaque(value)) return value;
            }
            return '';
          };
          const post = () => {
            queued = false;
            const value = chrome();
            if (!value || value === last) return;
            last = value;
            handler.postMessage(value);
          };
          const schedule = () => { if (!queued) { queued = true; requestAnimationFrame(post); } };
          new MutationObserver(schedule).observe(document.documentElement, {
            attributes: true, childList: true, subtree: true,
            attributeFilter: ['class', 'data-mode', 'data-library-palette', 'data-theme'],
          });
          matchMedia('(prefers-color-scheme: dark)').addEventListener('change', schedule);
          schedule();
        })();
        """

    /// Parses WebKit's computed `rgb()`/`rgba()` or `color(srgb …)` value;
    /// nil for anything else, which leaves the titlebar unchanged.
    static func parse(_ css: String) -> NSColor? {
        let value = css.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let numbers: (String) -> [Double] = { body in
            body.split(whereSeparator: { $0 == "," || $0 == " " || $0 == "/" })
                .compactMap { Double($0) }
        }
        var channels: [Double]
        if value.hasPrefix("rgb"), let open = value.firstIndex(of: "("), value.hasSuffix(")") {
            channels = numbers(String(value[value.index(after: open)..<value.index(before: value.endIndex)]))
            guard channels.count == 3 || channels.count == 4 else { return nil }
            channels[0] /= 255; channels[1] /= 255; channels[2] /= 255
        } else if value.hasPrefix("color(srgb "), value.hasSuffix(")") {
            channels = numbers(String(value.dropFirst("color(srgb ".count).dropLast()))
            guard channels.count == 3 || channels.count == 4 else { return nil }
        } else {
            return nil
        }
        guard channels.allSatisfy({ (0...1).contains($0) }) else { return nil }
        if channels.count == 4, channels[3] < 1 { return nil }
        return NSColor(srgbRed: channels[0], green: channels[1], blue: channels[2], alpha: 1)
    }

    /// Dark chrome gets the dark window appearance so the title text and
    /// window buttons stay legible on it.
    static func isDark(_ color: NSColor) -> Bool {
        guard let rgb = color.usingColorSpace(.sRGB) else { return false }
        let linear = { (c: CGFloat) -> CGFloat in c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4) }
        let luminance = 0.2126 * linear(rgb.redComponent) + 0.7152 * linear(rgb.greenComponent) + 0.0722 * linear(rgb.blueComponent)
        return luminance < 0.18
    }
}

/// REQ-PAP-059 / DET-PAP-034 (issue #1409): the page draws the title row under
/// the transparent titlebar. The host tells it where the window buttons are,
/// learns where the row's controls are, and moves the window from the row's
/// empty part, as a native titlebar would.
enum PapyrusWindowChrome {
    static let messageName = "papyrusWindowChrome"
    static let maximumControls = 256

    /// The window buttons' reserved block, in points from the top-left corner.
    struct Extent: Equatable {
        let inline: Int
        let block: Int
    }

    /// The title row's height and its interactive rectangles, in CSS pixels.
    struct TitleRow: Equatable {
        var height: CGFloat
        var controls: [CGRect]
        static let empty = TitleRow(height: 0, controls: [])
    }

    enum TitleBarAction: Equatable { case drag, zoom, miniaturize, none }

    /// Nil in full screen, where AppKit hides the buttons with the titlebar.
    static func reservedExtent(window: NSWindow) -> Extent? {
        guard !window.styleMask.contains(.fullScreen),
              let zoom = window.standardWindowButton(.zoomButton) else { return nil }
        let frame = zoom.convert(zoom.bounds, to: nil)
        let block = window.frame.height - window.contentLayoutRect.height
        return Extent(inline: Int((frame.maxX + 12).rounded(.up)), block: Int(block.rounded(.up)))
    }

    /// The page call that sets, or with nil removes, the reserved block.
    static func configuration(_ extent: Extent?) -> String {
        guard let extent else { return "window.papyrusWindowChrome && window.papyrusWindowChrome.apply(null)" }
        return "window.papyrusWindowChrome && window.papyrusWindowChrome.apply({\"inline\":\(extent.inline),\"block\":\(extent.block)})"
    }

    /// The system's titlebar double-click preference (System Settings ›
    /// Desktop & Dock); an absent or unknown value zooms, the macOS default.
    static func doubleClickAction(_ preference: String?) -> TitleBarAction {
        switch preference {
        case "Minimize": return .miniaturize
        case "None": return .none
        default: return .zoom
        }
    }

    static func titleBarAction(clickCount: Int, preference: String?) -> TitleBarAction {
        clickCount >= 2 ? doubleClickAction(preference) : .drag
    }

    /// Accepts only `{rowHeight, controls: [[x, y, width, height], …]}` with
    /// finite non-negative numbers and at most `maximumControls` rectangles.
    static func parseTitleRow(_ body: Any) -> TitleRow? {
        guard let message = body as? [String: Any],
              let height = (message["rowHeight"] as? NSNumber)?.doubleValue,
              height.isFinite, height >= 0,
              let list = message["controls"] as? [Any], list.count <= maximumControls else { return nil }
        var controls: [CGRect] = []
        for entry in list {
            guard let values = entry as? [NSNumber], values.count == 4 else { return nil }
            let numbers = values.map(\.doubleValue)
            guard numbers.allSatisfy({ $0.isFinite && $0 >= 0 }) else { return nil }
            controls.append(CGRect(x: numbers[0], y: numbers[1], width: numbers[2], height: numbers[3]))
        }
        return TitleRow(height: height, controls: controls)
    }

    /// A press moves the window only in the row's empty part.
    static func isDragPoint(_ point: CGPoint, in row: TitleRow) -> Bool {
        point.y >= 0 && point.y < row.height && !row.controls.contains { $0.contains(point) }
    }

    /// Issue #1419: in full screen the toolbar band hides with the menu bar,
    /// so it never covers the title row the page draws beneath it.
    static func fullScreenOptions(_ proposed: NSApplication.PresentationOptions) -> NSApplication.PresentationOptions {
        var options = proposed
        if !options.contains(.hideMenuBar) { options.insert(.autoHideMenuBar) }
        options.insert(.autoHideToolbar)
        return options
    }

    static func windowTitle(_ title: String?) -> String {
        let trimmed = title?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return trimmed.isEmpty ? "Papyrus" : trimmed
    }

    /// Installed at document start in the main frame; `initial` is the extent
    /// known when the window was built, re-applied by the host after changes.
    static func script(initial: Extent?) -> String {
        let start = initial.map { "{\"inline\":\($0.inline),\"block\":\($0.block)}" } ?? "null"
        return """
        (() => {
          const root = document.documentElement;
          const handler = window.webkit?.messageHandlers?.\(messageName);
          const INTERACTIVE = 'button, a[href], input, select, textarea, [contenteditable], [role="button"], [tabindex]';
          let extent = null, queued = false, last = '';
          const report = () => {
            queued = false;
            if (!handler) return;
            const header = document.querySelector('.headerbar');
            const rowHeight = header ? Math.max(0, header.getBoundingClientRect().bottom) : (extent ? extent.block : 0);
            const controls = [];
            for (const area of document.querySelectorAll('.headerbar, .nav-rail')) {
              for (const element of area.querySelectorAll(INTERACTIVE)) {
                if (element.checkVisibility && !element.checkVisibility({ visibilityProperty: true })) continue;
                for (const r of element.getClientRects()) {
                  if (r.width <= 0 || r.height <= 0 || r.top >= rowHeight || r.right <= 0 || r.left >= innerWidth) continue;
                  const x = Math.max(0, r.left), y = Math.max(0, r.top);
                  if (controls.length < \(maximumControls)) controls.push([x, y, r.right - x, r.bottom - y]);
                }
              }
            }
            const body = { rowHeight, controls };
            const text = JSON.stringify(body);
            if (text === last) return;
            last = text;
            handler.postMessage(body);
          };
          const schedule = () => { if (!queued) { queued = true; requestAnimationFrame(report); } };
          const apply = (next) => {
            extent = next;
            if (next) {
              root.dataset.windowControls = 'leading';
              root.style.setProperty('--window-controls-inline', next.inline + 'px');
              root.style.setProperty('--window-controls-block', next.block + 'px');
            } else {
              delete root.dataset.windowControls;
              root.style.removeProperty('--window-controls-inline');
              root.style.removeProperty('--window-controls-block');
            }
            schedule();
          };
          window.papyrusWindowChrome = Object.freeze({ apply });
          apply(\(start));
          const observe = () => {
            new MutationObserver(schedule).observe(root, { childList: true, subtree: true, attributes: true, attributeFilter: ['hidden', 'class', 'style', 'role', 'tabindex'] });
            new ResizeObserver(schedule).observe(root);
            addEventListener('resize', schedule);
            schedule();
          };
          if (document.readyState === 'loading') addEventListener('DOMContentLoaded', observe, { once: true });
          else observe();
        })();
        """
    }
}

/// REQ-PAP-059 / DET-PAP-034 (issue #1409): the editor's web view lies under
/// the titlebar; a press in the title row's empty part moves the window or
/// performs the titlebar double-click action, every other press is WebKit's.
final class PapyrusEditorWebView: WKWebView {
    var titleRow = PapyrusWindowChrome.TitleRow.empty

    override func mouseDown(with event: NSEvent) {
        let local = convert(event.locationInWindow, from: nil)
        let scale = max(pageZoom * magnification, 0.01)
        let top = isFlipped ? local.y : bounds.height - local.y
        let point = CGPoint(x: local.x / scale, y: top / scale)
        guard let window, PapyrusWindowChrome.isDragPoint(point, in: titleRow) else {
            super.mouseDown(with: event)
            return
        }
        switch PapyrusWindowChrome.titleBarAction(
            clickCount: event.clickCount,
            preference: UserDefaults.standard.string(forKey: "AppleActionOnDoubleClick")
        ) {
        case .drag: window.performDrag(with: event)
        case .zoom: window.zoom(nil)
        case .miniaturize: window.miniaturize(nil)
        case .none: break
        }
    }
}

/// DET-PAP-041 / REQ-PAP-059: one Papyrus window whose content is the
/// authenticated loopback editor. Dock click raises this window.
private final class WeakScriptMessageHandler: NSObject, WKScriptMessageHandler {
    weak var target: WKScriptMessageHandler?
    init(_ target: WKScriptMessageHandler) { self.target = target }
    func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage
    ) {
        target?.userContentController(userContentController, didReceive: message)
    }
}

/// DET-PAP-041 (issue #2459): rate-limited reload guard for
/// `webViewWebContentProcessDidTerminate(_:)` so a terminated `WKWebView`
/// recovers automatically after hibernation without spinning in a tight crash loop.
struct PapyrusWebContentRecovery {
    let maxReloads: Int
    let windowSeconds: TimeInterval
    private var recentCrashDates: [Date] = []

    init(maxReloads: Int = 3, windowSeconds: TimeInterval = 60) {
        self.maxReloads = maxReloads
        self.windowSeconds = windowSeconds
    }

    mutating func shouldReload(now: Date = Date()) -> Bool {
        let cutoff = now.addingTimeInterval(-windowSeconds)
        recentCrashDates.removeAll { $0 < cutoff }
        guard recentCrashDates.count < maxReloads else { return false }
        recentCrashDates.append(now)
        return true
    }

    mutating func noteLoaded() {
        recentCrashDates.removeAll()
    }
}

final class PapyrusEditorWindow: NSObject, NSWindowDelegate, NSToolbarDelegate, WKUIDelegate, WKNavigationDelegate, WKDownloadDelegate, WKScriptMessageHandler {
    private var window: NSWindow?
    var chooserWindow: NSWindow? { window }
    private var webView: WKWebView?
    private var currentURL: URL?
    private var webContentRecovery = PapyrusWebContentRecovery()
    private var startupModel: [String: Any]?
    private var startupURL: URL? {
        Bundle.main.resourceURL?.appendingPathComponent("startup/startup.html").resolvingSymlinksInPath()
    }
    static func matchesStartupPage(_ requested: URL, _ bundled: URL?) -> Bool {
        guard requested.isFileURL, let bundled, bundled.isFileURL else { return false }
        return requested.standardizedFileURL.resolvingSymlinksInPath()
            == bundled.standardizedFileURL.resolvingSymlinksInPath()
    }

    /// REQ-PAP-030 / REQ-PAP-048 / REQ-PAP-272 / DET-PAP-041 (issue #1844):
    /// editor-only WKScriptMessageHandler bridges (`papyrusPrint`,
    /// `papyrusWebsiteBrowser`) accept messages exclusively from the main frame
    /// at the exact bound loopback `http://127.0.0.1:<port>` origin.
    static func acceptsEditorScriptMessage(
        isMainFrame: Bool,
        originProtocol: String,
        originHost: String,
        originPort: Int,
        editorURL: URL?
    ) -> Bool {
        guard isMainFrame,
              let editorURL,
              !editorURL.isFileURL,
              let parts = URLComponents(url: editorURL, resolvingAgainstBaseURL: false),
              parts.scheme?.lowercased() == "http",
              parts.host == "127.0.0.1",
              let expectedPort = parts.port,
              expectedPort > 0 else {
            return false
        }
        return originProtocol.lowercased() == "http"
            && originHost == "127.0.0.1"
            && originPort == expectedPort
    }

    /// REQ-PAP-030 / REQ-PAP-256 / DET-PAP-041: microphone access is granted
    /// exclusively to the main frame at the exact bound loopback editor origin.
    static func shouldGrantMediaCapturePermission(
        isMainFrame: Bool,
        originProtocol: String,
        originHost: String,
        originPort: Int,
        isMicrophone: Bool,
        editorURL: URL?
    ) -> Bool {
        return isMicrophone && acceptsEditorScriptMessage(
            isMainFrame: isMainFrame,
            originProtocol: originProtocol,
            originHost: originHost,
            originPort: originPort,
            editorURL: editorURL
        )
    }

    /// Chrome/titlebar bridges accept either the exact loopback editor main
    /// frame or the bundled `file://` startup page while startup is active.
    static func acceptsChromeScriptMessage(
        isMainFrame: Bool,
        originProtocol: String,
        originHost: String,
        originPort: Int,
        currentURL: URL?,
        startupURL: URL?
    ) -> Bool {
        guard isMainFrame else { return false }
        if acceptsEditorScriptMessage(
            isMainFrame: true,
            originProtocol: originProtocol,
            originHost: originHost,
            originPort: originPort,
            editorURL: currentURL
        ) {
            return true
        }
        guard let currentURL, matchesStartupPage(currentURL, startupURL) else {
            return false
        }
        return originProtocol.lowercased() == "file" && originHost.isEmpty
    }

    private static func validatedLoopbackEditorPort(_ editorURL: URL?) -> Int? {
        guard let editorURL,
              !editorURL.isFileURL,
              let parts = URLComponents(url: editorURL, resolvingAgainstBaseURL: false),
              parts.scheme?.lowercased() == "http",
              parts.host == "127.0.0.1",
              let port = parts.port,
              port > 0 else {
            return nil
        }
        return port
    }

    static func printContentSecurityPolicy(editorURL: URL?) -> String {
        if let port = validatedLoopbackEditorPort(editorURL) {
            let origin = "http://127.0.0.1:\(port)"
            return "default-src 'none'; script-src 'unsafe-inline' \(origin); style-src 'unsafe-inline' \(origin); img-src data: blob: \(origin); font-src data: \(origin); media-src data: blob: \(origin); connect-src 'none'; frame-src 'none'; object-src 'none'; form-action 'none'"
        }
        return "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; frame-src 'none'; object-src 'none'; form-action 'none'"
    }

    static func printContentRuleListJSON(editorURL: URL?) -> String {
        var rules: [[String: Any]] = [
            [
                "trigger": ["url-filter": ".*"],
                "action": ["type": "block"],
            ]
        ]
        if let port = validatedLoopbackEditorPort(editorURL) {
            rules.append([
                "trigger": ["url-filter": "^http://127\\.0\\.0\\.1:\(port)/"],
                "action": ["type": "ignore-previous-rules"],
            ])
        }
        guard let data = try? JSONSerialization.data(withJSONObject: rules, options: [.sortedKeys]),
              let encoded = String(data: data, encoding: .utf8) else {
            return "[{\"trigger\":{\"url-filter\":\".*\"},\"action\":{\"type\":\"block\"}}]"
        }
        return encoded
    }

    /// REQ-PAP-048 / DET-PAP-041 (issues #1844, #1998): always inject strict
    /// local-only CSP outside HTML comments (alongside `<base>` when bound) so
    /// `printWebView` can load with `baseURL: nil` (opaque origin).
    static func isolatedPrintHTML(_ html: String, editorURL: URL?) -> String {
        let metaTag = "<meta http-equiv=\"Content-Security-Policy\" content=\"\(printContentSecurityPolicy(editorURL: editorURL))\">"
        if let port = validatedLoopbackEditorPort(editorURL) {
            return insertIntoHeadOutsideComments(html, tag: "<base href=\"http://127.0.0.1:\(port)/\">\(metaTag)")
        }
        return insertIntoHeadOutsideComments(html, tag: metaTag)
    }

    private static func insertIntoHeadOutsideComments(_ html: String, tag: String) -> String {
        var index = html.startIndex
        while index < html.endIndex {
            let ch = html[index]
            if ch == " " || ch == "\t" || ch == "\n" || ch == "\r" || ch == "\u{000C}" {
                index = html.index(after: index)
                continue
            }
            if html[index...].hasPrefix("<!--") {
                let afterOpen = html.index(index, offsetBy: 4)
                guard let close = html.range(of: "-->", range: afterOpen..<html.endIndex) else {
                    break
                }
                index = close.upperBound
                continue
            }
            if hasCaseInsensitivePrefix(html, at: index, prefix: "<!doctype") {
                guard let end = html[index...].firstIndex(of: ">") else { break }
                index = html.index(after: end)
                continue
            }
            if let afterHtml = skipOpeningTag(html, at: index, name: "html") {
                index = afterHtml
                continue
            }
            break
        }
        if let afterHead = skipOpeningTag(html, at: index, name: "head") {
            return String(html[..<afterHead]) + tag + String(html[afterHead...])
        }
        return String(html[..<index]) + "<head>\(tag)</head>" + String(html[index...])
    }

    private static func hasCaseInsensitivePrefix(_ text: String, at start: String.Index, prefix: String) -> Bool {
        var cursor = start
        for expected in prefix {
            guard cursor < text.endIndex,
                  String(text[cursor]).lowercased() == String(expected).lowercased() else {
                return false
            }
            cursor = text.index(after: cursor)
        }
        return true
    }

    private static func skipOpeningTag(_ html: String, at start: String.Index, name: String) -> String.Index? {
        let open = "<" + name
        guard hasCaseInsensitivePrefix(html, at: start, prefix: open) else { return nil }
        let afterName = html.index(start, offsetBy: open.count)
        guard afterName < html.endIndex else { return nil }
        let boundary = html[afterName]
        guard boundary == ">" || boundary == "/" || boundary == " " || boundary == "\t" || boundary == "\n" || boundary == "\r" || boundary == "\u{000C}" else {
            return nil
        }
        var cursor = afterName
        var quote: Character?
        while cursor < html.endIndex {
            let ch = html[cursor]
            if let active = quote {
                if ch == active { quote = nil }
            } else if ch == "\"" || ch == "'" {
                quote = ch
            } else if ch == ">" {
                return html.index(after: cursor)
            }
            cursor = html.index(after: cursor)
        }
        return nil
    }

    // REQ-PAP-346 / DET-PAP-341: the same window is visible before account lookup.
    func presentStartup(message: String, detail: String = "", completed: UInt64? = nil, total: UInt64? = nil, source: String? = nil) {
        if window == nil { buildWindow() }
        // `source` (issue #1309) is the line naming the computer and last
        // change of a library being joined, shown above the stage.
        let next: [String: Any] = ["title": "Papyrus", "message": message, "detail": detail,
                        "source": source ?? NSNull(),
                        "completed": completed.map { NSNumber(value: $0) } ?? NSNull(),
                        "total": total.map { NSNumber(value: $0) } ?? NSNull()]
        let changed = startupModel.map { !NSDictionary(dictionary: $0).isEqual(to: next) } ?? true
        startupModel = next
        if let url = startupURL, currentURL != url {
            currentURL = url
            webView?.loadFileURL(url, allowingReadAccessTo: url.deletingLastPathComponent())
            window?.makeKeyAndOrderFront(nil)
        }
        if changed { renderStartup() }
    }

    private func renderStartup() {
        guard currentURL == startupURL, let model = startupModel else { return }
        let measure = Bundle.main.object(forInfoDictionaryKey: "PapyrusDevelopmentDiagnostics") as? Bool == true
        webView?.callAsyncJavaScript("""
            if (!window.PapyrusStartup) return null;
            window.PapyrusStartup(model);
            if (!measure) return null;
            const selectors = ['.card', '.card__title', '.card__supporting', '.turn-progress'];
            return { viewport: [innerWidth, innerHeight], model, elements: selectors.map(selector => {
                const element = document.querySelector(selector), rect = element.getBoundingClientRect(), style = getComputedStyle(element);
                return { selector, width: rect.width, height: rect.height,
                    padding: style.padding, font: style.font, color: style.color,
                    background: style.backgroundColor, border: style.border, radius: style.borderRadius };
            }) };
            """, arguments: ["model": model, "measure": measure], in: nil, in: .page) { result in
                // Existing Dev diagnostics only: fixed startup geometry and copy,
                // never document content, paths, runtime tokens or server errors.
                if measure, case .success(let value) = result,
                   JSONSerialization.isValidJSONObject(value),
                   let data = try? JSONSerialization.data(withJSONObject: value, options: [.sortedKeys]),
                   let text = String(data: data, encoding: .utf8) {
                    print("Papyrus startup layout: \(text)")
                }
            }
    }

    func hideStartup() {
        if currentURL == startupURL { window?.orderOut(nil) }
    }

    private var downloads: [WKDownload] = []
    private var printCompletion: (() -> Void)?
    private var printWebView: WKWebView?
    private var printRuleStoreURL: URL?
    private var printPreparing = false
    private var printReady = false
    private let printUIDelegate = PapyrusPrintUIDelegate()
    private let websiteBrowser = PapyrusWebsiteBrowser()
    private let documentScreenshot = PapyrusDocumentScreenshot()
    /// WKUserContentController does not keep the handler alive; we must.
    private lazy var printMessageHandler = WeakScriptMessageHandler(self)
    private lazy var websiteMessageHandler = WeakScriptMessageHandler(self)
    private lazy var documentScreenshotMessageHandler = WeakScriptMessageHandler(self)
    private lazy var titlebarMessageHandler = WeakScriptMessageHandler(self)
    private lazy var windowChromeMessageHandler = WeakScriptMessageHandler(self)
    private var titleObservation: NSKeyValueObservation?

    /// DET-PAP-034 / REQ-PAP-059: the native toolbar deliberately carries no
    /// application commands. AppKit owns its flexible space, title and window
    /// controls; Papyrus actions remain in the Signal header below it.
    func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [.flexibleSpace]
    }

    func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [.flexibleSpace]
    }

    func window(
        _ window: NSWindow,
        willUseFullScreenPresentationOptions proposedOptions: NSApplication.PresentationOptions = []
    ) -> NSApplication.PresentationOptions {
        PapyrusWindowChrome.fullScreenOptions(proposedOptions)
    }

    func present(url: URL) {
        startupModel = nil
        websiteBrowser.configure(editorURL: url)
        documentScreenshot.configure(editorURL: url)
        if window == nil {
            buildWindow()
        }
        guard let window, let webView else { return }
        if currentURL != url {
            currentURL = url
            webView.load(URLRequest(url: url))
        }
        window.makeKeyAndOrderFront(nil)
        NSApplication.shared.activate(ignoringOtherApps: true)
    }

    /// File → Print / ⌘P: same path as the header Print control.
    func printOpenDocument() {
        webView?.evaluateJavaScript(
            "document.getElementById('print-btn') && document.getElementById('print-btn').click()"
        )
    }

    /// Returns true when the editor window already exists and was ordered front.
    func raiseIfPresent() -> Bool {
        guard let window else { return false }
        window.makeKeyAndOrderFront(nil)
        NSApplication.shared.activate(ignoringOtherApps: true)
        return true
    }

    private func buildWindow() {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1280, height: 840),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        window.title = "Papyrus"
        window.isReleasedWhenClosed = false
        window.minSize = NSSize(width: 720, height: 480)
        let toolbar = NSToolbar(identifier: "PapyrusEditorToolbar")
        toolbar.delegate = self
        toolbar.allowsUserCustomization = false
        toolbar.autosavesConfiguration = false
        toolbar.displayMode = .iconOnly
        window.toolbar = toolbar
        window.toolbarStyle = .unified
        // Issue #1419: the delegate auto-hides the toolbar band in full screen.
        window.delegate = self
        // Issue #1409: the page draws the title row under the titlebar, so the
        // native title is not drawn twice; it still names the window.
        window.titleVisibility = .hidden
        // Issue #1372: the titlebar shows the window background, which
        // follows the page chrome.
        window.titlebarAppearsTransparent = true
        window.titlebarSeparatorStyle = .none
        window.standardWindowButton(.closeButton)?.isHidden = false
        window.standardWindowButton(.miniaturizeButton)?.isHidden = false
        window.standardWindowButton(.zoomButton)?.isHidden = false
        window.center()
        window.setFrameAutosaveName("PapyrusEditor")

        let config = Self.makeEditorWebViewConfiguration()
        config.userContentController.add(printMessageHandler, contentWorld: .page, name: "papyrusPrint")
        config.userContentController.add(websiteMessageHandler, contentWorld: .page, name: "papyrusWebsiteBrowser")
        config.userContentController.addUserScript(WKUserScript(
            source: websiteBrowser.capabilityScript,
            injectionTime: .atDocumentStart,
            forMainFrameOnly: true
        ))
        config.userContentController.add(documentScreenshotMessageHandler, contentWorld: .page, name: "papyrusDocumentScreenshot")
        config.userContentController.addUserScript(WKUserScript(
            source: documentScreenshot.capabilityScript,
            injectionTime: .atDocumentStart,
            forMainFrameOnly: true
        ))
        config.userContentController.add(titlebarMessageHandler, contentWorld: .page, name: PapyrusTitlebarColour.messageName)
        config.userContentController.addUserScript(WKUserScript(
            source: PapyrusTitlebarColour.script,
            injectionTime: .atDocumentEnd,
            forMainFrameOnly: true
        ))
        config.userContentController.add(windowChromeMessageHandler, contentWorld: .page, name: PapyrusWindowChrome.messageName)
        config.userContentController.addUserScript(WKUserScript(
            source: PapyrusWindowChrome.script(initial: PapyrusWindowChrome.reservedExtent(window: window)),
            injectionTime: .atDocumentStart,
            forMainFrameOnly: true
        ))
        let webView = PapyrusEditorWebView(frame: .zero, configuration: config)
        webView.uiDelegate = self
        webView.navigationDelegate = self
        webView.allowsBackForwardNavigationGestures = false
        webView.translatesAutoresizingMaskIntoConstraints = false

        let content = NSView()
        content.addSubview(webView)
        NSLayoutConstraint.activate([
            webView.topAnchor.constraint(equalTo: content.topAnchor),
            webView.bottomAnchor.constraint(equalTo: content.bottomAnchor),
            webView.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            webView.trailingAnchor.constraint(equalTo: content.trailingAnchor),
        ])
        window.contentView = content
        self.window = window
        self.webView = webView
        // Issue #1409: the window title follows the page title (Window menu,
        // Mission Control); the reserved block follows size and full screen.
        titleObservation = webView.observe(\.title, options: [.initial, .new]) { [weak window] view, _ in
            window?.title = PapyrusWindowChrome.windowTitle(view.title)
        }
        for name in [NSWindow.didResizeNotification, NSWindow.didEnterFullScreenNotification, NSWindow.didExitFullScreenNotification] {
            NotificationCenter.default.addObserver(self, selector: #selector(applyWindowChrome), name: name, object: window)
        }
    }

    @objc private func applyWindowChrome() {
        guard let window, let webView else { return }
        webView.evaluateJavaScript(PapyrusWindowChrome.configuration(PapyrusWindowChrome.reservedExtent(window: window)))
    }

    static func makeEditorWebViewConfiguration() -> WKWebViewConfiguration {
        let config = WKWebViewConfiguration()
        config.defaultWebpagePreferences.allowsContentJavaScript = true
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        config.websiteDataStore = .default()
        return config
    }

    static func isLoopbackURL(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              var host = url.host?.lowercased() else {
            return false
        }
        if host.hasPrefix("[") && host.hasSuffix("]") && host.count >= 2 {
            host = String(host.dropFirst().dropLast())
        }
        while host.hasSuffix(".") {
            host.removeLast()
        }
        if host.isEmpty { return false }
        return host == "localhost"
            || host.hasSuffix(".localhost")
            || host == "::1"
            || host == "::"
            || host == "0.0.0.0"
            || host.hasPrefix("127.")
    }

    static func isExternalLaunchURL(_ url: URL) -> Bool {
        let scheme = url.scheme?.lowercased() ?? ""
        if scheme == "mailto" || scheme == "tel" {
            return true
        }
        if scheme == "http" || scheme == "https" {
            return !isLoopbackURL(url)
        }
        return false
    }

    static func shouldOpenExternalNavigation(_ url: URL, navigationType: WKNavigationType) -> Bool {
        navigationType == .linkActivated && isExternalLaunchURL(url)
    }

    static func matchesEditorOrigin(_ url: URL, editorURL: URL?) -> Bool {
        guard let editorURL,
              !editorURL.isFileURL,
              let expectedParts = URLComponents(url: editorURL, resolvingAgainstBaseURL: false),
              expectedParts.scheme?.lowercased() == "http",
              expectedParts.host == "127.0.0.1",
              let expectedPort = expectedParts.port,
              expectedPort > 0,
              let parts = URLComponents(url: url, resolvingAgainstBaseURL: false) else {
            return false
        }
        return parts.scheme?.lowercased() == "http"
            && parts.host == "127.0.0.1"
            && parts.port == expectedPort
    }

    static func allowsEditorNavigation(
        url: URL,
        isMainFrame: Bool,
        shouldPerformDownload: Bool,
        currentURL: URL?,
        startupURL: URL?
    ) -> WKNavigationActionPolicy {
        if let currentURL, matchesStartupPage(currentURL, startupURL), matchesStartupPage(url, startupURL) {
            return .allow
        }
        let scheme = url.scheme?.lowercased() ?? ""
        if !isMainFrame,
           (scheme == "http" || scheme == "https" || scheme == "blob" || scheme == "data" || scheme == "about") {
            return .allow
        }
        if isExternalLaunchURL(url) {
            return .cancel
        }
        if shouldPerformDownload {
            return .download
        }
        if matchesEditorOrigin(url, editorURL: currentURL) {
            return .allow
        }
        return .cancel
    }

    private func handleExternal(_ url: URL) -> Bool {
        guard Self.isExternalLaunchURL(url) else { return false }
        NSWorkspace.shared.open(url)
        return true
    }

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        guard let url = navigationAction.request.url else {
            decisionHandler(.cancel)
            return
        }
        if webView === printWebView {
            decisionHandler(navigationAction.targetFrame?.isMainFrame == true && url.absoluteString == "about:blank" ? .allow : .cancel)
            return
        }
        if currentURL == startupURL, Self.matchesStartupPage(url, startupURL) {
            decisionHandler(.allow)
            return
        }
        let scheme = url.scheme?.lowercased() ?? ""
        // DET-PAP-041 / REQ-PAP-030: an existing non-main target is document
        // content, including redirects within an embedded map or other iframe.
        // Keep it in WebKit; only main-frame and new-window external requests
        // cross the operating-system browser boundary below.
        if let targetFrame = navigationAction.targetFrame,
           !targetFrame.isMainFrame,
           (scheme == "http" || scheme == "https" || scheme == "blob" || scheme == "data" || scheme == "about") {
            decisionHandler(.allow)
            return
        }
        if Self.isExternalLaunchURL(url) {
            if Self.shouldOpenExternalNavigation(url, navigationType: navigationAction.navigationType) {
                _ = handleExternal(url)
            }
            decisionHandler(.cancel)
            return
        }
        let isMainFrame = navigationAction.targetFrame?.isMainFrame ?? true
        decisionHandler(Self.allowsEditorNavigation(
            url: url,
            isMainFrame: isMainFrame,
            shouldPerformDownload: navigationAction.shouldPerformDownload,
            currentURL: currentURL,
            startupURL: startupURL
        ))
    }

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationResponse: WKNavigationResponse,
        decisionHandler: @escaping (WKNavigationResponsePolicy) -> Void
    ) {
        if navigationResponse.canShowMIMEType {
            decisionHandler(.allow)
        } else {
            decisionHandler(.download)
        }
    }

    func webView(
        _ webView: WKWebView,
        navigationAction: WKNavigationAction,
        didBecome download: WKDownload
    ) {
        download.delegate = self
        downloads.append(download)
    }

    func webView(
        _ webView: WKWebView,
        navigationResponse: WKNavigationResponse,
        didBecome download: WKDownload
    ) {
        download.delegate = self
        downloads.append(download)
    }

    func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        guard webView === self.webView else { return nil }
        if let url = navigationAction.request.url {
            // REQ-PAP-030 / UT-PAP-202: document popups never replace the
            // editor, even when an invalid SVG URL resolves against loopback.
            _ = handleExternal(url)
        }
        return nil
    }

    func webView(
        _ webView: WKWebView,
        runOpenPanelWith parameters: WKOpenPanelParameters,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping ([URL]?) -> Void
    ) {
        guard webView === self.webView else {
            completionHandler(nil)
            return
        }
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = parameters.allowsDirectories
        panel.allowsMultipleSelection = parameters.allowsMultipleSelection
        present(panel) { result in
            completionHandler(result == .OK ? panel.urls : nil)
        }
    }

    func webView(_ webView: WKWebView, printFrame frameProxy: WKFrameInfo) {
        runPrint(webView, completion: nil)
    }

    func webView(
        _ webView: WKWebView,
        printFrame frameProxy: WKFrameInfo,
        pdfFirstPageSize: CGSize,
        completionHandler: @escaping () -> Void
    ) {
        runPrint(webView, completion: completionHandler)
    }

    func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage
    ) {
        guard message.webView === self.webView else { return }
        let origin = message.frameInfo.securityOrigin
        if message.name == "papyrusWebsiteBrowser" {
            guard Self.acceptsEditorScriptMessage(
                isMainFrame: message.frameInfo.isMainFrame,
                originProtocol: origin.protocol,
                originHost: origin.host,
                originPort: origin.port,
                editorURL: currentURL
            ) else { return }
            websiteBrowser.handle(message.body)
            return
        }
        if message.name == "papyrusDocumentScreenshot" {
            guard Self.acceptsEditorScriptMessage(
                isMainFrame: message.frameInfo.isMainFrame,
                originProtocol: origin.protocol,
                originHost: origin.host,
                originPort: origin.port,
                editorURL: currentURL
            ) else { return }
            documentScreenshot.handle(message.body, webView: webView)
            return
        }
        if message.name == PapyrusWindowChrome.messageName {
            guard message.frameInfo.isMainFrame, let row = PapyrusWindowChrome.parseTitleRow(message.body),
                  Self.acceptsChromeScriptMessage(
                      isMainFrame: message.frameInfo.isMainFrame,
                      originProtocol: origin.protocol,
                      originHost: origin.host,
                      originPort: origin.port,
                      currentURL: currentURL,
                      startupURL: startupURL
                  ) else { return }
            (webView as? PapyrusEditorWebView)?.titleRow = row
            return
        }
        if message.name == PapyrusTitlebarColour.messageName {
            guard message.frameInfo.isMainFrame, let css = message.body as? String,
                  Self.acceptsChromeScriptMessage(
                      isMainFrame: message.frameInfo.isMainFrame,
                      originProtocol: origin.protocol,
                      originHost: origin.host,
                      originPort: origin.port,
                      currentURL: currentURL,
                      startupURL: startupURL
                  ),
                  let color = PapyrusTitlebarColour.parse(css), let window else { return }
            window.backgroundColor = color
            window.appearance = NSAppearance(named: PapyrusTitlebarColour.isDark(color) ? .darkAqua : .aqua)
            return
        }
        guard message.name == "papyrusPrint",
              Self.acceptsEditorScriptMessage(
                  isMainFrame: message.frameInfo.isMainFrame,
                  originProtocol: origin.protocol,
                  originHost: origin.host,
                  originPort: origin.port,
                  editorURL: currentURL
              ),
              let html = message.body as? String, !html.isEmpty else {
            return
        }
        DispatchQueue.main.async { [weak self] in
            self?.printStandaloneHTML(html)
        }
    }

    /// Issue #1409: a new page starts without the old page's title row and
    /// with the window buttons' current extent.
    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
        guard webView === self.webView else { return }
        (webView as? PapyrusEditorWebView)?.titleRow = .empty
        applyWindowChrome()
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        if webView === self.webView {
            webContentRecovery.noteLoaded()
            renderStartup()
        }
        guard webView === printWebView, !printReady else { return }
        printReady = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) { [weak self] in
            guard let self, let printer = self.printWebView else { return }
            self.runPrint(printer) { [weak self] in
                self?.finishStandalonePrint()
            }
        }
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        if webView === printWebView { finishStandalonePrint() }
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        if webView === printWebView { finishStandalonePrint() }
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        if webView === printWebView {
            finishStandalonePrint()
            return
        }
        guard webView === self.webView else { return }
        guard webContentRecovery.shouldReload() else { return }
        if let currentURL {
            webView.load(URLRequest(url: currentURL))
        } else {
            webView.reload()
        }
    }

    /// DET-PAP-041 (issue #2459): notify the loaded editor page after macOS
    /// wakes from sleep/hibernation so it can reconnect streams and refresh
    /// stale views, or reload `currentURL` if the web view became blank.
    func notifySystemDidWake() {
        guard let webView,
              let currentURL,
              !Self.matchesStartupPage(currentURL, startupURL)
        else { return }
        if webView.url == nil {
            webView.load(URLRequest(url: currentURL))
        } else {
            webView.evaluateJavaScript(
                "window.dispatchEvent(new CustomEvent('papyrus-system-wake'))",
                completionHandler: nil
            )
        }
    }

    /// DET-PAP-041 / REQ-PAP-048 (issue #1998): print the standalone document HTML
    /// with offline CSP, a fail-closed non-loopback content rule list, and a
    /// restricted UI delegate.
    private func printStandaloneHTML(_ html: String) {
        guard window != nil, printWebView == nil, !printPreparing else { return }
        printPreparing = true
        let storeURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("papyrus-print-rules-\(ProcessInfo.processInfo.processIdentifier)-\(UUID().uuidString)", isDirectory: true)
        guard (try? FileManager.default.createDirectory(
            at: storeURL,
            withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700]
        )) != nil,
              let store = WKContentRuleListStore(url: storeURL) else {
            try? FileManager.default.removeItem(at: storeURL)
            printPreparing = false
            return
        }
        printRuleStoreURL = storeURL
        let capturedURL = currentURL
        let encodedRules = Self.printContentRuleListJSON(editorURL: capturedURL)
        store.compileContentRuleList(
            forIdentifier: "papyrus-print-offline-v1",
            encodedContentRuleList: encodedRules
        ) { [weak self] rules, error in
            DispatchQueue.main.async {
                guard let self,
                      let window = self.window,
                      self.printWebView == nil,
                      self.printPreparing,
                      let rules,
                      error == nil else {
                    if let self, self.printRuleStoreURL == storeURL {
                        self.printRuleStoreURL = nil
                        self.printPreparing = false
                    }
                    try? FileManager.default.removeItem(at: storeURL)
                    return
                }
                self.printPreparing = false
                let paper = NSPrintInfo.shared.paperSize
                let config = WKWebViewConfiguration()
                config.websiteDataStore = .nonPersistent()
                config.defaultWebpagePreferences.allowsContentJavaScript = true
                config.preferences.javaScriptCanOpenWindowsAutomatically = false
                config.userContentController.add(rules)
                let printer = WKWebView(
                    frame: NSRect(x: -10000, y: 0, width: max(paper.width, 1), height: max(paper.height, 1)),
                    configuration: config
                )
                printer.navigationDelegate = self
                printer.uiDelegate = self.printUIDelegate
                window.contentView?.addSubview(printer)
                self.printWebView = printer
                self.printReady = false
                let isolated = Self.isolatedPrintHTML(html, editorURL: capturedURL)
                printer.loadHTMLString(isolated, baseURL: nil)
                // If didFinish never arrives, still try to print rather than stay silent.
                DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak self] in
                    guard let self, let printer = self.printWebView, !self.printReady else { return }
                    self.printReady = true
                    self.runPrint(printer) { [weak self] in
                        self?.finishStandalonePrint()
                    }
                }
            }
        }
    }

    private func finishStandalonePrint() {
        printPreparing = false
        printWebView?.navigationDelegate = nil
        printWebView?.uiDelegate = nil
        printWebView?.removeFromSuperview()
        printWebView = nil
        printReady = false
        if let storeURL = printRuleStoreURL {
            try? FileManager.default.removeItem(at: storeURL)
            printRuleStoreURL = nil
        }
    }

    /// DET-PAP-041 / REQ-PAP-048 (issue #2358): WKWebView's WKPrintingView
    /// must run printing on a secondary thread so it can wait for WebContent IPC
    /// while the main thread services replies; disabling `canSpawnSeparateThread`
    /// yields blank PDF pages (even when the print-panel preview renders).
    static func makePrintOperation(
        for webView: WKWebView,
        printInfo: NSPrintInfo,
        showsPrintPanel: Bool = true,
        showsProgressPanel: Bool = true
    ) -> NSPrintOperation {
        let operation = webView.printOperation(with: printInfo)
        operation.showsPrintPanel = showsPrintPanel
        operation.showsProgressPanel = showsProgressPanel
        operation.canSpawnSeparateThread = true
        let paper = printInfo.paperSize
        let bounds = webView.bounds
        operation.view?.frame = (bounds.width > 1 && bounds.height > 1)
            ? bounds
            : NSRect(origin: .zero, size: paper)
        return operation
    }

    /// AppKit invokes `printOperationDidRun` on the spawned print thread when
    /// `canSpawnSeparateThread` is true; AppKit view teardown and WebKit
    /// completion callbacks must run on the main thread.
    static func dispatchToMain(_ work: @escaping () -> Void) {
        if Thread.isMainThread {
            work()
        } else {
            DispatchQueue.main.async(execute: work)
        }
    }

    /// DET-PAP-041 / REQ-PAP-048: WebKit paginates only on the
    /// modal-for-window path, and the print iframe stays alive until
    /// `printOperationDidRun` invokes the completion handler.
    private func runPrint(_ webView: WKWebView, completion: (() -> Void)?) {
        guard let window = self.window ?? webView.window else {
            completion?()
            return
        }
        let printInfo = NSPrintInfo.shared.copy() as! NSPrintInfo
        let operation = Self.makePrintOperation(for: webView, printInfo: printInfo)
        printCompletion?()
        printCompletion = completion
        operation.runModal(
            for: window,
            delegate: self,
            didRun: #selector(printOperationDidRun(_:success:contextInfo:)),
            contextInfo: nil
        )
    }

    @objc private func printOperationDidRun(
        _ printOperation: NSPrintOperation,
        success: Bool,
        contextInfo: UnsafeMutableRawPointer?
    ) {
        Self.dispatchToMain { [weak self] in
            guard let self else { return }
            let done = self.printCompletion
            self.printCompletion = nil
            done?()
        }
    }

    func webView(
        _ webView: WKWebView,
        requestMediaCapturePermissionFor origin: WKSecurityOrigin,
        initiatedByFrame frame: WKFrameInfo,
        type: WKMediaCaptureType,
        decisionHandler: @escaping (WKPermissionDecision) -> Void
    ) {
        if Self.shouldGrantMediaCapturePermission(
            isMainFrame: frame.isMainFrame,
            originProtocol: origin.protocol,
            originHost: origin.host,
            originPort: origin.port,
            isMicrophone: type == .microphone,
            editorURL: currentURL
        ) {
            decisionHandler(.grant)
            return
        }
        decisionHandler(.deny)
    }

    func webView(
        _ webView: WKWebView,
        runJavaScriptAlertPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping () -> Void
    ) {
        let alert = NSAlert()
        alert.messageText = "Papyrus"
        alert.informativeText = message
        alert.addButton(withTitle: "OK")
        present(alert) { _ in
            completionHandler()
        }
    }

    func webView(
        _ webView: WKWebView,
        runJavaScriptConfirmPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping (Bool) -> Void
    ) {
        let alert = NSAlert()
        alert.messageText = "Papyrus"
        alert.informativeText = message
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Cancel")
        present(alert) { response in
            completionHandler(response == .alertFirstButtonReturn)
        }
    }

    func download(
        _ download: WKDownload,
        decideDestinationUsing response: URLResponse,
        suggestedFilename: String,
        completionHandler: @escaping (URL?) -> Void
    ) {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = suggestedFilename.isEmpty ? "download" : suggestedFilename
        present(panel) { result in
            completionHandler(result == .OK ? panel.url : nil)
        }
    }

    func downloadDidFinish(_ download: WKDownload) {
        downloads.removeAll { $0 === download }
    }

    func download(_ download: WKDownload, didFailWithError error: Error, resumeData: Data?) {
        downloads.removeAll { $0 === download }
    }

    private func present(_ panel: NSSavePanel, completion: @escaping (NSApplication.ModalResponse) -> Void) {
        if let window {
            panel.beginSheetModal(for: window, completionHandler: completion)
        } else {
            panel.begin(completionHandler: completion)
        }
    }

    private func present(_ alert: NSAlert, completion: @escaping (NSApplication.ModalResponse) -> Void) {
        if let window {
            alert.beginSheetModal(for: window, completionHandler: completion)
        } else {
            completion(alert.runModal())
        }
    }
}

/// REQ-PAP-048 / DET-PAP-041 (issue #1998): dedicated UI delegate for
/// `printWebView` denying JavaScript panels, popups, file panels, and media
/// capture requests so untrusted document scripts cannot block or escape.
final class PapyrusPrintUIDelegate: NSObject, WKUIDelegate {
    func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        nil
    }

    func webView(
        _ webView: WKWebView,
        runJavaScriptAlertPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping () -> Void
    ) {
        completionHandler()
    }

    func webView(
        _ webView: WKWebView,
        runJavaScriptConfirmPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping (Bool) -> Void
    ) {
        completionHandler(false)
    }

    func webView(
        _ webView: WKWebView,
        runJavaScriptTextInputPanelWithPrompt prompt: String,
        defaultText: String?,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping (String?) -> Void
    ) {
        completionHandler(nil)
    }

    func webView(
        _ webView: WKWebView,
        runOpenPanelWith parameters: WKOpenPanelParameters,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping ([URL]?) -> Void
    ) {
        completionHandler(nil)
    }

    func webView(
        _ webView: WKWebView,
        requestMediaCapturePermissionFor origin: WKSecurityOrigin,
        initiatedByFrame frame: WKFrameInfo,
        type: WKMediaCaptureType,
        decisionHandler: @escaping (WKPermissionDecision) -> Void
    ) {
        decisionHandler(.deny)
    }
}

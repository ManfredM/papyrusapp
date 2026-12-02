// REQ-PAP-360 / DET-PAP-353: offline first-page pixels in a disposable helper.
import AppKit
import WebKit

enum ThumbnailHTMLPolicy {
    static let metaTag = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'\">"

    /// REQ-PAP-360 / DET-PAP-353 (issue #1844): insert the offline CSP `<meta>`
    /// outside HTML comments while preserving any `<!doctype html>` prolog.
    static func inject(_ html: String) -> String {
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
            return String(html[..<afterHead]) + metaTag + String(html[afterHead...])
        }
        return String(html[..<index]) + "<head>\(metaTag)</head>" + String(html[index...])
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
}

private final class ThumbnailRenderer: NSObject, WKNavigationDelegate {
    private var webView: WKWebView?
    private var completed = false
    private var navigation: WKNavigation?
    // Issue #1028: a private rule-list store per process. Helpers rendering at
    // the same time compiled into WebKit's one shared default store and could
    // fail with "Cannot disable resource loading".
    private var ruleStoreURL: URL?

    func finish(_ image: Data? = nil, error: String? = nil) {
        guard !completed else { return }; completed = true
        var result: [String: Any] = ["protocol_version": 1]
        if let image {
            result["width"] = 424; result["height"] = 600
            result["data_base64"] = image.base64EncodedString(); result["error"] = NSNull()
        } else { result["error"] = error ?? "Thumbnail rendering failed" }
        if let bytes = try? JSONSerialization.data(withJSONObject: result, options: [.sortedKeys]) {
            FileHandle.standardOutput.write(bytes)
        }
        webView?.stopLoading(); webView?.navigationDelegate = nil; webView = nil
        if let ruleStoreURL { try? FileManager.default.removeItem(at: ruleStoreURL) }
        exit(image == nil ? 1 : 0)
    }
    func start(html: String) {
        let storeURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("papyrus-thumbnail-rules-\(ProcessInfo.processInfo.processIdentifier)-\(UUID().uuidString)", isDirectory: true)
        guard (try? FileManager.default.createDirectory(at: storeURL, withIntermediateDirectories: true)) != nil,
              let store = WKContentRuleListStore(url: storeURL) else { finish(error: "Cannot disable resource loading"); return }
        ruleStoreURL = storeURL
        store.compileContentRuleList(forIdentifier: "papyrus-thumbnail-offline-v1", encodedContentRuleList: "[{\"trigger\":{\"url-filter\":\".*\"},\"action\":{\"type\":\"block\"}}]") { [self] rules, error in
            guard let rules, error == nil else { finish(error: "Cannot disable resource loading"); return }
            let config = WKWebViewConfiguration()
            config.websiteDataStore = .nonPersistent()
            config.defaultWebpagePreferences.allowsContentJavaScript = false
            config.userContentController.add(rules)
            let view = WKWebView(frame: NSRect(x: 0, y: 0, width: 794, height: 1123), configuration: config)
            // REQ-PAP-360 / DET-PAP-353: saved-page pixels have one canonical
            // appearance, independent of the host's chrome and system theme.
            view.appearance = NSAppearance(named: .aqua)
            view.navigationDelegate = self; webView = view
            let source = ThumbnailHTMLPolicy.inject(html)
            navigation = view.loadHTMLString(source, baseURL: nil)
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 25) { [self] in finish(error: "Thumbnail renderer timed out") }
    }
    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        decisionHandler(action.targetFrame?.isMainFrame == true && action.request.url?.absoluteString == "about:blank" ? .allow : .cancel)
    }
    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard navigation === self.navigation else { return }
        // Only application-owned layout inspection executes in the isolated client world.
        webView.callAsyncJavaScript("await document.fonts.ready;", arguments: [:], in: nil, in: .defaultClient) { [self] result in
            if case .failure(let error) = result { finish(error: "Cannot settle page layout: \(error.localizedDescription)"); return }
            let snapshot = WKSnapshotConfiguration()
            snapshot.rect = NSRect(x: 0, y: 0, width: 794, height: 1123)
            snapshot.snapshotWidth = 424
            snapshot.afterScreenUpdates = false
            webView.takeSnapshot(with: snapshot) { [self] image, error in
                guard let image, error == nil,
                      let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 424, pixelsHigh: 600, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0),
                      let context = NSGraphicsContext(bitmapImageRep: bitmap) else { finish(error: "Cannot capture saved page"); return }
                NSGraphicsContext.saveGraphicsState(); NSGraphicsContext.current = context
                NSColor.white.setFill(); NSRect(x: 0, y: 0, width: 424, height: 600).fill()
                image.draw(in: NSRect(x: 0, y: 0, width: 424, height: 600), from: .zero, operation: .sourceOver, fraction: 1)
                NSGraphicsContext.restoreGraphicsState()
                guard let data = bitmap.representation(using: .png, properties: [:]) else { finish(error: "Cannot encode page pixels"); return }
                finish(data)
            }
        }
    }
    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) { finish(error: error.localizedDescription) }
    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) { finish(error: error.localizedDescription) }
    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) { finish(error: "Thumbnail content process ended") }
}

#if !THUMBNAIL_TEST_HARNESS
@main
#endif
struct PapyrusThumbnailRenderer {
    static func main() {
        let app = NSApplication.shared; app.setActivationPolicy(.prohibited)
        app.appearance = NSAppearance(named: .aqua)
        let renderer = ThumbnailRenderer()
        guard let value = try? JSONSerialization.jsonObject(with: FileHandle.standardInput.readDataToEndOfFile()) as? [String: Any],
              value["protocol_version"] as? Int == 1, let html = value["html"] as? String else {
            renderer.finish(error: "Invalid thumbnail protocol"); return
        }
        renderer.start(html: html)
        app.run()
    }
}

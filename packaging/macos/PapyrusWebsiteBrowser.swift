import AppKit
import Darwin
import WebKit

/// REQ-PAP-272 / DET-PAP-262: an ephemeral WebKit renderer that is never
/// attached to the visible editor window. It accepts only correlated requests
/// from the loopback editor and returns captures directly to the bearer-
/// authenticated Rust endpoint.
final class PapyrusWebsiteBrowser: NSObject, WKNavigationDelegate, WKUIDelegate {
    static let protocolVersion = 1
    private let hostID = UUID().uuidString
    private var serverOrigin: URL?
    private var bearerToken: String?
    private var webView: WKWebView?
    private var offscreenWindow: NSWindow?
    private var pendingRequest: [String: Any]?
    private var pendingRequestID: String?

    var capabilityScript: String {
        "window.__PAPYRUS_NATIVE_CAPABILITIES__=Object.assign(window.__PAPYRUS_NATIVE_CAPABILITIES__||{},{websiteBrowser:{version:\(Self.protocolVersion),host:'\(hostID)'}});window.webkit.messageHandlers.papyrusWebsiteBrowser.postMessage({type:'register'});"
    }

    func configure(editorURL: URL) {
        guard let components = URLComponents(url: editorURL, resolvingAgainstBaseURL: false),
              let scheme = components.scheme,
              let host = components.host,
              let port = components.port else { return }
        serverOrigin = URL(string: "\(scheme)://\(host):\(port)")
        bearerToken = components.fragment?
            .split(separator: "&")
            .compactMap { item -> String? in
                let pair = item.split(separator: "=", maxSplits: 1).map(String.init)
                return pair.count == 2 && pair[0] == "token"
                    ? pair[1].removingPercentEncoding : nil
            }
            .first
        registerHost()
    }

    private func registerHost() {
        guard let origin = serverOrigin, let bearerToken,
              let endpoint = URL(string: "/api/website-browser-hosts/\(hostID)", relativeTo: origin) else { return }
        var request = URLRequest(url: endpoint)
        request.httpMethod = "POST"
        request.setValue("Bearer \(bearerToken)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = "{\"protocol_version\":\(Self.protocolVersion)}".data(using: .utf8)
        URLSession.shared.dataTask(with: request).resume()
    }

    func handle(_ body: Any) {
        guard let message = body as? [String: Any],
              let type = message["type"] as? String else { return }
        if type == "register" {
            registerHost()
            return
        }
        if type == "teardown" {
            teardown()
            return
        }
        guard type == "request", let request = message["request"] as? [String: Any],
              (request["protocol_version"] as? NSNumber)?.intValue == Self.protocolVersion,
              let requestID = request["request_id"] as? String,
              let action = request["action"] as? [String: Any],
              let actionName = action["action"] as? String else { return }
        pendingRequest = request
        pendingRequestID = requestID
        if actionName == "open", let rawURL = action["url"] as? String,
           let url = URL(string: rawURL) {
            open(url)
        } else if actionName == "inspect", let position = action["position"] {
            inspect(position)
        } else {
            fail("invalid native website-browser request")
        }
    }

    func teardown() {
        destroyWebView()
        pendingRequest = nil
        pendingRequestID = nil
    }

    private func destroyWebView() {
        webView?.stopLoading()
        webView?.navigationDelegate = nil
        webView?.uiDelegate = nil
        offscreenWindow?.contentView = nil
        offscreenWindow?.close()
        webView = nil
        offscreenWindow = nil
    }

    private func makeWebView(ruleList: WKContentRuleList) -> WKWebView {
        destroyWebView()
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        configuration.defaultWebpagePreferences.allowsContentJavaScript = true
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        configuration.userContentController.add(ruleList)
        let view = WKWebView(
            frame: NSRect(x: 0, y: 0, width: 1280, height: 900),
            configuration: configuration
        )
        view.navigationDelegate = self
        view.uiDelegate = self
        let window = NSWindow(
            contentRect: NSRect(x: -20000, y: -20000, width: 1280, height: 900),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        // Swift ARC owns `offscreenWindow`. AppKit's default release-on-close
        // would release the same object again when teardown later nils it.
        window.isReleasedWhenClosed = false
        window.contentView = view
        window.orderOut(nil)
        webView = view
        offscreenWindow = window
        return view
    }

    private func open(_ url: URL) {
        validatePublicHTTPS(url) { [weak self] allowed in
            guard let self else { return }
            guard allowed else { self.fail("website destination is not public HTTPS"); return }
            let filters = [
                "^http://", "^https://localhost", "^https://0\\.", "^https://10\\.",
                "^https://127\\.", "^https://169\\.254\\.", "^https://192\\.168\\.",
                "^https://172\\.1[6-9]\\.", "^https://172\\.2[0-9]\\.",
                "^https://172\\.3[01]\\.", "^https://100\\.6[4-9]\\.",
                "^https://100\\.[7-9][0-9]\\.", "^https://100\\.1[01][0-9]\\.",
                "^https://100\\.12[0-7]\\.", "^https://\\[::1\\]", "^https://\\[f[cd]",
                "^https://\\[fe[89ab]",
            ]
            let encodedRules = filters.map {
                [
                    "trigger": [
                        "url-filter": $0,
                        // All subresource channels; main/subframe documents
                        // are checked by the navigation delegate with DNS.
                        "resource-type": [
                            "image", "style-sheet", "script", "font", "media", "raw",
                            "svg-document", "popup", "websocket", "other",
                        ],
                    ],
                    "action": ["type": "block"],
                ] as [String: Any]
            }
            guard let data = try? JSONSerialization.data(withJSONObject: encodedRules),
                  let rules = String(data: data, encoding: .utf8) else {
                self.fail("website isolation policy could not be encoded")
                return
            }
            WKContentRuleListStore.default().compileContentRuleList(
                forIdentifier: "PapyrusHiddenBrowserPrivateNetworkV2",
                encodedContentRuleList: rules
            ) { [weak self] ruleList, _ in
                DispatchQueue.main.async {
                    guard let self, let ruleList else {
                        self?.fail("website isolation policy could not be installed")
                        return
                    }
                    self.makeWebView(ruleList: ruleList).load(URLRequest(
                        url: url,
                        cachePolicy: .reloadIgnoringLocalAndRemoteCacheData,
                        timeoutInterval: 20
                    ))
                }
            }
        }
    }

    private func inspect(_ position: Any) {
        guard let webView else { fail("open_website must succeed before inspect_website"); return }
        let expression: String
        if let named = position as? String, named == "start" {
            expression = "0"
        } else if let named = position as? String, named == "end" {
            expression = "Math.max(0,document.documentElement.scrollHeight-innerHeight)"
        } else if let fraction = position as? NSNumber, fraction.doubleValue >= 0,
                  fraction.doubleValue <= 1 {
            expression = "Math.max(0,document.documentElement.scrollHeight-innerHeight)*\(fraction.doubleValue)"
        } else {
            fail("invalid website position")
            return
        }
        webView.evaluateJavaScript("scrollTo(0,\(expression)); true") { [weak self] _, error in
            guard let self else { return }
            if let error { self.fail(error.localizedDescription); return }
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { self.capture() }
        }
    }

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        guard navigationAction.targetFrame != nil,
              let url = navigationAction.request.url else {
            decisionHandler(.cancel)
            return
        }
        validatePublicHTTPS(url) { allowed in decisionHandler(allowed ? .allow : .cancel) }
    }

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationResponse: WKNavigationResponse,
        decisionHandler: @escaping (WKNavigationResponsePolicy) -> Void
    ) {
        guard let url = navigationResponse.response.url else {
            decisionHandler(.cancel)
            return
        }
        validatePublicHTTPS(url) { allowed in decisionHandler(allowed ? .allow : .cancel) }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        capture()
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        let value = error as NSError
        fail("navigation failed at \(webView.url?.absoluteString ?? "unknown"): \(value.domain) \(value.code) \(value.localizedDescription)")
    }

    func webView(
        _ webView: WKWebView,
        didFailProvisionalNavigation navigation: WKNavigation!,
        withError error: Error
    ) {
        let value = error as NSError
        fail("provisional navigation failed at \(webView.url?.absoluteString ?? "unknown"): \(value.domain) \(value.code) \(value.localizedDescription)")
    }

    func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? { nil }

    func webView(
        _ webView: WKWebView,
        runOpenPanelWith parameters: WKOpenPanelParameters,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping ([URL]?) -> Void
    ) { completionHandler(nil) }

    func webView(
        _ webView: WKWebView,
        runJavaScriptAlertPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping () -> Void
    ) { completionHandler() }

    func webView(
        _ webView: WKWebView,
        runJavaScriptConfirmPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping (Bool) -> Void
    ) { completionHandler(false) }

    func webView(
        _ webView: WKWebView,
        runJavaScriptTextInputPanelWithPrompt prompt: String,
        defaultText: String?,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping (String?) -> Void
    ) { completionHandler(nil) }

    func webView(
        _ webView: WKWebView,
        requestMediaCapturePermissionFor origin: WKSecurityOrigin,
        initiatedByFrame frame: WKFrameInfo,
        type: WKMediaCaptureType,
        decisionHandler: @escaping (WKPermissionDecision) -> Void
    ) { decisionHandler(.deny) }

    func webView(
        _ webView: WKWebView,
        didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        if challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust {
            completionHandler(.performDefaultHandling, nil)
        } else {
            completionHandler(.cancelAuthenticationChallenge, nil)
        }
    }

    private func capture() {
        guard let webView, let requestID = pendingRequestID else { return }
        let script = "({title:String(document.title||''),height:Math.max(innerHeight,document.documentElement.scrollHeight),y:Math.max(0,Math.round(scrollY))})"
        webView.evaluateJavaScript(script) { [weak self, weak webView] value, error in
            guard let self, let webView else { return }
            guard error == nil, let metrics = value as? [String: Any],
                  let height = metrics["height"] as? NSNumber,
                  let y = metrics["y"] as? NSNumber else {
                self.fail("website geometry could not be measured")
                return
            }
            let snapshot = WKSnapshotConfiguration()
            snapshot.rect = CGRect(x: 0, y: 0, width: 1280, height: 900)
            webView.takeSnapshot(with: snapshot) { image, error in
                guard let image,
                      let png = self.protocolPNG(from: image),
                      png.count <= 4 * 1024 * 1024 else {
                    self.fail(error?.localizedDescription ?? "website screenshot failed")
                    return
                }
                self.postResult(
                    requestID: requestID,
                    fields: [
                        "final_url": webView.url?.absoluteString ?? "",
                        "title": String((metrics["title"] as? String ?? "").prefix(512)),
                        "viewport_width": "1280",
                        "viewport_height": "900",
                        "document_height": String(max(900, height.intValue)),
                        "scroll_y": String(max(0, y.intValue)),
                    ],
                    capture: png
                )
                self.pendingRequest = nil
                self.pendingRequestID = nil
            }
        }
    }

    private func protocolPNG(from image: NSImage) -> Data? {
        // `WKSnapshotConfiguration.rect` is measured in logical points, and
        // WKWebView returns a backing-scale image on Retina displays. Draw into
        // an explicit pixel bitmap so the encoded IHDR matches the protocol
        // viewport instead of silently becoming 2560x1800.
        guard let bitmap = NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: 1280,
            pixelsHigh: 900,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        ), let context = NSGraphicsContext(bitmapImageRep: bitmap) else { return nil }
        bitmap.size = NSSize(width: 1280, height: 900)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        context.imageInterpolation = .high
        image.draw(
            in: NSRect(x: 0, y: 0, width: 1280, height: 900),
            from: NSRect(origin: .zero, size: image.size),
            operation: .copy,
            fraction: 1,
            respectFlipped: false,
            hints: nil
        )
        context.flushGraphics()
        NSGraphicsContext.restoreGraphicsState()
        return bitmap.representation(using: .png, properties: [:])
    }

    private func fail(_ message: String) {
        guard let requestID = pendingRequestID else { return }
        postResult(requestID: requestID, fields: ["error": String(message.prefix(1024))], capture: nil)
        pendingRequest = nil
        pendingRequestID = nil
    }

    private func postResult(requestID: String, fields: [String: String], capture: Data?) {
        guard let origin = serverOrigin, let bearerToken,
              let documentID = pendingRequest?["document_id"] as? String,
              let endpoint = URL(string: "/api/documents/\(documentID)/website-browser-results/\(requestID)", relativeTo: origin) else { return }
        let boundary = "Papyrus-\(UUID().uuidString)"
        var body = Data()
        body.append("--\(boundary)\r\nContent-Disposition: form-data; name=\"request_id\"\r\n\r\n\(requestID)\r\n".data(using: .utf8)!)
        for (name, value) in fields {
            body.append("--\(boundary)\r\nContent-Disposition: form-data; name=\"\(name)\"\r\n\r\n\(value)\r\n".data(using: .utf8)!)
        }
        if let capture {
            body.append("--\(boundary)\r\nContent-Disposition: form-data; name=\"capture\"; filename=\"capture.png\"\r\nContent-Type: image/png\r\n\r\n".data(using: .utf8)!)
            body.append(capture)
            body.append("\r\n".data(using: .utf8)!)
        }
        body.append("--\(boundary)--\r\n".data(using: .utf8)!)
        var request = URLRequest(url: endpoint)
        request.httpMethod = "POST"
        request.setValue("Bearer \(bearerToken)", forHTTPHeaderField: "Authorization")
        request.setValue("multipart/form-data; boundary=\(boundary)", forHTTPHeaderField: "Content-Type")
        request.httpBody = body
        URLSession.shared.dataTask(with: request).resume()
    }

    private func validatePublicHTTPS(_ url: URL, completion: @escaping (Bool) -> Void) {
        guard url.scheme?.lowercased() == "https", url.port == nil || url.port == 443,
              url.user == nil, url.password == nil, let host = url.host else {
            completion(false)
            return
        }
        DispatchQueue.global(qos: .userInitiated).async {
            var hints = addrinfo(ai_flags: AI_ADDRCONFIG, ai_family: AF_UNSPEC,
                                 ai_socktype: SOCK_STREAM, ai_protocol: IPPROTO_TCP,
                                 ai_addrlen: 0, ai_canonname: nil, ai_addr: nil, ai_next: nil)
            var result: UnsafeMutablePointer<addrinfo>?
            let status = getaddrinfo(host, "443", &hints, &result)
            var allowed = status == 0 && result != nil
            var cursor = result
            while allowed, let info = cursor?.pointee {
                if info.ai_family == AF_INET, let address = info.ai_addr {
                    let value = address.withMemoryRebound(to: sockaddr_in.self, capacity: 1) {
                        UInt32(bigEndian: $0.pointee.sin_addr.s_addr)
                    }
                    allowed = Self.publicIPv4(value)
                } else if info.ai_family == AF_INET6, let address = info.ai_addr {
                    let bytes = address.withMemoryRebound(to: sockaddr_in6.self, capacity: 1) {
                        withUnsafeBytes(of: $0.pointee.sin6_addr) { Array($0) }
                    }
                    allowed = Self.publicIPv6(bytes)
                } else { allowed = false }
                cursor = info.ai_next
            }
            if let result { freeaddrinfo(result) }
            DispatchQueue.main.async { completion(allowed) }
        }
    }

    private static func publicIPv4(_ value: UInt32) -> Bool {
        let a = UInt8((value >> 24) & 255), b = UInt8((value >> 16) & 255), c = UInt8((value >> 8) & 255)
        return !(a == 0 || a == 10 || a == 127 || a >= 224
            || (a == 100 && b >= 64 && b <= 127) || (a == 169 && b == 254)
            || (a == 172 && b >= 16 && b <= 31) || (a == 192 && b == 168)
            || (a == 192 && b == 0 && (c == 0 || c == 2))
            || (a == 198 && (b == 18 || b == 19)) || (a == 198 && b == 51 && c == 100)
            || (a == 203 && b == 0 && c == 113))
    }

    private static func publicIPv6(_ bytes: [UInt8]) -> Bool {
        guard bytes.count == 16 else { return false }
        let allZero = bytes.allSatisfy { $0 == 0 }
        let loopback = bytes.dropLast().allSatisfy { $0 == 0 } && bytes.last == 1
        let uniqueLocal = (bytes[0] & 0xfe) == 0xfc
        let linkLocal = bytes[0] == 0xfe && (bytes[1] & 0xc0) == 0x80
        let multicast = bytes[0] == 0xff
        let documentation = bytes[0...3].elementsEqual([0x20, 0x01, 0x0d, 0xb8])
        return !(allZero || loopback || uniqueLocal || linkLocal || multicast || documentation)
    }
}

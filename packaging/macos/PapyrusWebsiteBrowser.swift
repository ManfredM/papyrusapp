import AppKit
import Darwin
import Network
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
    private var proxyServer: PapyrusPublicHTTPSProxy?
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

    static func isValidPathIdentifier(_ value: String) -> Bool {
        guard (1...128).contains(value.count) else { return false }
        return value.unicodeScalars.allSatisfy { scalar in
            (scalar.value >= 0x30 && scalar.value <= 0x39)
                || (scalar.value >= 0x41 && scalar.value <= 0x5A)
                || (scalar.value >= 0x61 && scalar.value <= 0x7A)
                || scalar.value == 0x5F
                || scalar.value == 0x2D
        }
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
              let documentID = request["document_id"] as? String,
              Self.isValidPathIdentifier(requestID),
              Self.isValidPathIdentifier(documentID),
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
        proxyServer?.stop()
        proxyServer = nil
    }

    private func makeWebView(ruleList: WKContentRuleList) -> WKWebView? {
        destroyWebView()
        let configuration = WKWebViewConfiguration()
        let dataStore = WKWebsiteDataStore.nonPersistent()
        if #available(macOS 14.0, *) {
            guard let proxy = PapyrusPublicHTTPSProxy() else {
                return nil
            }
            let proxyConfig = ProxyConfiguration(
                httpCONNECTProxy: .hostPort(
                    host: .ipv4(.loopback),
                    port: NWEndpoint.Port(rawValue: proxy.port)!
                )
            )
            proxyConfig.applyCredential(username: proxy.username, password: proxy.password)
            dataStore.proxyConfigurations = [proxyConfig]
            proxyServer = proxy
        }
        configuration.websiteDataStore = dataStore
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

    static func contentRuleFilters() -> [String] {
        [
            "^http://", "^ws://", "^wss://",
            "^https://localhost", "^https://0\\.", "^https://10\\.",
            "^https://127\\.", "^https://169\\.254\\.", "^https://192\\.168\\.",
            "^https://172\\.1[6-9]\\.", "^https://172\\.2[0-9]\\.",
            "^https://172\\.3[01]\\.", "^https://100\\.6[4-9]\\.",
            "^https://100\\.[7-9][0-9]\\.", "^https://100\\.1[01][0-9]\\.",
            "^https://100\\.12[0-7]\\.", "^https://[0-9]+$", "^https://[0-9]+/", "^https://[0-9]+:",
            "^https://\\[::1\\]", "^https://\\[::ffff:", "^https://\\[::",
            "^https://\\[64:ff9b:", "^https://\\[100::", "^https://\\[2001:0?0?0?0?:",
            "^https://\\[2002:", "^https://\\[f[cd]", "^https://\\[fe[89abcdef]",
        ]
    }

    static func encodedContentRuleList() -> String? {
        let encodedRules = contentRuleFilters().map {
            [
                "trigger": [
                    "url-filter": $0,
                    // All subresource channels; main/subframe documents
                    // are checked by the navigation delegate and CONNECT proxy.
                    "resource-type": [
                        "image", "style-sheet", "script", "font", "media", "raw",
                        "svg-document", "popup", "websocket", "other",
                    ],
                ],
                "action": ["type": "block"],
            ] as [String: Any]
        }
        guard let data = try? JSONSerialization.data(withJSONObject: encodedRules, options: [.sortedKeys]),
              let rules = String(data: data, encoding: .utf8) else {
            return nil
        }
        return rules
    }

    private func open(_ url: URL) {
        validatePublicHTTPS(url) { [weak self] allowed in
            guard let self else { return }
            guard allowed else { self.fail("website destination is not public HTTPS"); return }
            guard let rules = Self.encodedContentRuleList() else {
                self.fail("website isolation policy could not be encoded")
                return
            }
            WKContentRuleListStore.default().compileContentRuleList(
                forIdentifier: "PapyrusHiddenBrowserPrivateNetworkV3",
                encodedContentRuleList: rules
            ) { [weak self] ruleList, _ in
                DispatchQueue.main.async {
                    guard let self, let ruleList else {
                        self?.fail("website isolation policy could not be installed")
                        return
                    }
                    guard let view = self.makeWebView(ruleList: ruleList) else {
                        self.fail("website isolation proxy could not start")
                        return
                    }
                    view.load(URLRequest(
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
              Self.isValidPathIdentifier(requestID),
              let documentID = pendingRequest?["document_id"] as? String,
              Self.isValidPathIdentifier(documentID),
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

    static func publicIPv4(_ value: UInt32) -> Bool {
        let a = UInt8((value >> 24) & 255), b = UInt8((value >> 16) & 255), c = UInt8((value >> 8) & 255)
        return !(a == 0 || a == 10 || a == 127 || a >= 224
            || (a == 100 && b >= 64 && b <= 127) || (a == 169 && b == 254)
            || (a == 172 && b >= 16 && b <= 31) || (a == 192 && b == 168)
            || (a == 192 && b == 0 && (c == 0 || c == 2))
            || (a == 198 && (b == 18 || b == 19)) || (a == 198 && b == 51 && c == 100)
            || (a == 203 && b == 0 && c == 113))
    }

    static func publicIPv6(_ bytes: [UInt8]) -> Bool {
        guard bytes.count == 16 else { return false }
        // ::ffff:0:0/96 (IPv4-mapped IPv6)
        if bytes[0..<10].allSatisfy({ $0 == 0 }) && bytes[10] == 0xff && bytes[11] == 0xff {
            let v4 = (UInt32(bytes[12]) << 24)
                | (UInt32(bytes[13]) << 16)
                | (UInt32(bytes[14]) << 8)
                | UInt32(bytes[15])
            return publicIPv4(v4)
        }
        // ::/96 (unspecified, loopback ::1, and deprecated IPv4-compatible)
        if bytes[0..<12].allSatisfy({ $0 == 0 }) {
            return false
        }
        // ::ffff:0:0:0/96 (IPv4-translated SIIT)
        if bytes[0..<8].allSatisfy({ $0 == 0 })
            && bytes[8] == 0xff && bytes[9] == 0xff
            && bytes[10] == 0 && bytes[11] == 0 {
            return false
        }
        // 64:ff9b::/96 (NAT64 well-known)
        if bytes[0] == 0x00 && bytes[1] == 0x64 && bytes[2] == 0xff && bytes[3] == 0x9b
            && bytes[4..<12].allSatisfy({ $0 == 0 }) {
            return false
        }
        // 64:ff9b:1::/48 (NAT64 local-use)
        if bytes[0] == 0x00 && bytes[1] == 0x64 && bytes[2] == 0xff && bytes[3] == 0x9b
            && bytes[4] == 0x00 && bytes[5] == 0x01 {
            return false
        }
        // 100::/64 (discard-only)
        if bytes[0] == 0x01 && bytes[1] == 0x00 && bytes[2..<8].allSatisfy({ $0 == 0 }) {
            return false
        }
        // 2001::/32 (Teredo)
        if bytes[0] == 0x20 && bytes[1] == 0x01 && bytes[2] == 0x00 && bytes[3] == 0x00 {
            return false
        }
        // 2001:2::/48 (benchmarking)
        if bytes[0] == 0x20 && bytes[1] == 0x01 && bytes[2] == 0x00 && bytes[3] == 0x02
            && bytes[4] == 0x00 && bytes[5] == 0x00 {
            return false
        }
        // 2001:db8::/32 (documentation)
        if bytes[0] == 0x20 && bytes[1] == 0x01 && bytes[2] == 0x0d && bytes[3] == 0xb8 {
            return false
        }
        // 2002::/16 (6to4)
        if bytes[0] == 0x20 && bytes[1] == 0x02 {
            return false
        }
        let uniqueLocal = (bytes[0] & 0xfe) == 0xfc
        let linkLocal = bytes[0] == 0xfe && (bytes[1] & 0xc0) == 0x80
        let siteLocal = bytes[0] == 0xfe && (bytes[1] & 0xc0) == 0xc0
        let multicast = bytes[0] == 0xff
        return !(uniqueLocal || linkLocal || siteLocal || multicast)
    }
}

/// REQ-PAP-272 / DET-PAP-262 (issue #2001): ephemeral loopback HTTP CONNECT
/// proxy for macOS `WKWebsiteDataStore.proxyConfigurations`. Resolves DNS once
/// per CONNECT request, requires all returned addresses to be public Internet
/// addresses, and dials the validated IP address directly (preventing DNS
/// rebinding TOCTOU and subresource SSRF).
final class PapyrusPublicHTTPSProxy {
    let port: UInt16
    let username = "papyrus"
    let password = UUID().uuidString
    private let expectedAuthHeader: String
    private var listenFD: Int32 = -1
    private let lock = NSLock()
    private var stopped = false

    init?() {
        let token = Data("papyrus:\(password)".utf8).base64EncodedString()
        expectedAuthHeader = "Basic \(token)"

        let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return nil }
        var yes: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout<Int32>.size))
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, socklen_t(MemoryLayout<Int32>.size))

        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = 0
        addr.sin_addr = in_addr(s_addr: UInt32(0x7f000001).bigEndian)

        let bound = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.bind(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bound == 0, Darwin.listen(fd, 64) == 0 else {
            Darwin.close(fd)
            return nil
        }

        var assigned = sockaddr_in()
        var assignedLen = socklen_t(MemoryLayout<sockaddr_in>.size)
        let gotName = withUnsafeMutablePointer(to: &assigned) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.getsockname(fd, $0, &assignedLen)
            }
        }
        guard gotName == 0 else {
            Darwin.close(fd)
            return nil
        }
        let assignedPort = UInt16(bigEndian: assigned.sin_port)
        guard assignedPort > 0 else {
            Darwin.close(fd)
            return nil
        }
        port = assignedPort
        listenFD = fd

        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            self?.acceptLoop(listenFD: fd)
        }
    }

    deinit {
        stop()
    }

    func stop() {
        lock.lock()
        stopped = true
        let fd = listenFD
        listenFD = -1
        lock.unlock()
        if fd >= 0 {
            Darwin.close(fd)
        }
    }

    private func isStopped() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return stopped
    }

    private func acceptLoop(listenFD: Int32) {
        while !isStopped() {
            let clientFD = Darwin.accept(listenFD, nil, nil)
            if clientFD < 0 {
                if errno == EINTR { continue }
                break
            }
            DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                self?.handleClient(clientFD)
            }
        }
    }

    private func handleClient(_ clientFD: Int32) {
        var yes: Int32 = 1
        setsockopt(clientFD, SOL_SOCKET, SO_NOSIGPIPE, &yes, socklen_t(MemoryLayout<Int32>.size))
        var timeout = timeval(tv_sec: 10, tv_usec: 0)
        setsockopt(clientFD, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))

        var closed = false
        func closeClient() {
            if !closed {
                closed = true
                Darwin.close(clientFD)
            }
        }
        defer { closeClient() }

        guard let (headerText, leftover) = readHTTPHeaders(clientFD) else { return }
        let lines = headerText.split(separator: "\r\n", omittingEmptySubsequences: false).map(String.init)
        guard let requestLine = lines.first else { return }
        let parts = requestLine.split(separator: " ", omittingEmptySubsequences: true).map(String.init)
        guard parts.count >= 3, parts[0] == "CONNECT" else {
            _ = writeAll(clientFD, Array("HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n".utf8))
            return
        }

        var proxyAuth: String?
        for line in lines.dropFirst() {
            if let colon = line.firstIndex(of: ":") {
                let name = line[..<colon].trimmingCharacters(in: .whitespaces).lowercased()
                if name == "proxy-authorization" {
                    proxyAuth = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
                    break
                }
            }
        }
        guard proxyAuth == expectedAuthHeader else {
            _ = writeAll(
                clientFD,
                Array("HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"Papyrus\"\r\nConnection: close\r\n\r\n".utf8)
            )
            return
        }

        guard let (host, targetPort) = parseConnectAuthority(parts[1]), targetPort == 443 else {
            _ = writeAll(clientFD, Array("HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n".utf8))
            return
        }

        guard let target = resolveValidatedPublicTarget(host: host) else {
            _ = writeAll(clientFD, Array("HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n".utf8))
            return
        }

        let upstreamFD = Darwin.socket(target.family, target.socktype, target.protocolNumber)
        guard upstreamFD >= 0 else {
            _ = writeAll(clientFD, Array("HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n".utf8))
            return
        }
        defer { Darwin.close(upstreamFD) }
        setsockopt(upstreamFD, SOL_SOCKET, SO_NOSIGPIPE, &yes, socklen_t(MemoryLayout<Int32>.size))
        var ioTimeout = timeval(tv_sec: 20, tv_usec: 0)
        setsockopt(upstreamFD, SOL_SOCKET, SO_RCVTIMEO, &ioTimeout, socklen_t(MemoryLayout<timeval>.size))
        setsockopt(upstreamFD, SOL_SOCKET, SO_SNDTIMEO, &ioTimeout, socklen_t(MemoryLayout<timeval>.size))

        var storage = target.storage
        let connected = withUnsafePointer(to: &storage) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(upstreamFD, $0, target.length)
            }
        }
        guard connected == 0 else {
            _ = writeAll(clientFD, Array("HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n".utf8))
            return
        }

        guard writeAll(clientFD, Array("HTTP/1.1 200 Connection Established\r\n\r\n".utf8)) else {
            return
        }
        if !leftover.isEmpty && !writeAll(upstreamFD, leftover) {
            return
        }

        relay(clientFD: clientFD, upstreamFD: upstreamFD)
    }

    private func readHTTPHeaders(_ fd: Int32) -> (String, [UInt8])? {
        var buffer: [UInt8] = []
        var chunk = [UInt8](repeating: 0, count: 4096)
        let terminator: [UInt8] = [13, 10, 13, 10]
        while buffer.count < 16384 {
            let n = Darwin.recv(fd, &chunk, chunk.count, 0)
            if n <= 0 { return nil }
            buffer.append(contentsOf: chunk[0..<n])
            if let range = buffer.firstRange(of: terminator) {
                let headerBytes = Array(buffer[..<range.lowerBound])
                let leftover = Array(buffer[range.upperBound...])
                guard let text = String(bytes: headerBytes, encoding: .utf8) else { return nil }
                return (text, leftover)
            }
        }
        return nil
    }

    private func parseConnectAuthority(_ authority: String) -> (String, UInt16)? {
        if authority.hasPrefix("[") {
            guard let close = authority.firstIndex(of: "]") else { return nil }
            let host = String(authority[authority.index(after: authority.startIndex)..<close])
            let rest = authority[authority.index(after: close)...]
            guard rest.hasPrefix(":"), let p = UInt16(rest.dropFirst()), !host.isEmpty else { return nil }
            return (host, p)
        }
        guard let colon = authority.lastIndex(of: ":"),
              let p = UInt16(authority[authority.index(after: colon)...]) else { return nil }
        let host = String(authority[..<colon])
        guard !host.isEmpty, !host.contains(":") else { return nil }
        return (host, p)
    }

    private struct ValidatedTarget {
        let storage: sockaddr_storage
        let length: socklen_t
        let family: Int32
        let socktype: Int32
        let protocolNumber: Int32
    }

    private func resolveValidatedPublicTarget(host: String) -> ValidatedTarget? {
        var hints = addrinfo(
            ai_flags: AI_ADDRCONFIG,
            ai_family: AF_UNSPEC,
            ai_socktype: SOCK_STREAM,
            ai_protocol: IPPROTO_TCP,
            ai_addrlen: 0,
            ai_canonname: nil,
            ai_addr: nil,
            ai_next: nil
        )
        var result: UnsafeMutablePointer<addrinfo>?
        let status = getaddrinfo(host, "443", &hints, &result)
        defer { if let result { freeaddrinfo(result) } }
        guard status == 0, let first = result else { return nil }

        var chosen: ValidatedTarget?
        var cursor: UnsafeMutablePointer<addrinfo>? = first
        while let info = cursor?.pointee {
            guard let addr = info.ai_addr else { return nil }
            if info.ai_family == AF_INET {
                let value = addr.withMemoryRebound(to: sockaddr_in.self, capacity: 1) {
                    UInt32(bigEndian: $0.pointee.sin_addr.s_addr)
                }
                guard PapyrusWebsiteBrowser.publicIPv4(value) else { return nil }
            } else if info.ai_family == AF_INET6 {
                let bytes = addr.withMemoryRebound(to: sockaddr_in6.self, capacity: 1) {
                    withUnsafeBytes(of: $0.pointee.sin6_addr) { Array($0) }
                }
                guard PapyrusWebsiteBrowser.publicIPv6(bytes) else { return nil }
            } else {
                return nil
            }
            if chosen == nil, Int(info.ai_addrlen) <= MemoryLayout<sockaddr_storage>.size {
                var storage = sockaddr_storage()
                memcpy(&storage, addr, Int(info.ai_addrlen))
                chosen = ValidatedTarget(
                    storage: storage,
                    length: info.ai_addrlen,
                    family: info.ai_family,
                    socktype: info.ai_socktype,
                    protocolNumber: info.ai_protocol
                )
            }
            cursor = info.ai_next
        }
        return chosen
    }

    private func writeAll(_ fd: Int32, _ bytes: [UInt8]) -> Bool {
        var offset = 0
        while offset < bytes.count {
            let sent = bytes.withUnsafeBytes { ptr in
                Darwin.send(fd, ptr.baseAddress!.advanced(by: offset), bytes.count - offset, 0)
            }
            if sent < 0 {
                if errno == EINTR { continue }
                return false
            }
            if sent == 0 { return false }
            offset += sent
        }
        return true
    }

    private func relay(clientFD: Int32, upstreamFD: Int32) {
        var buffer = [UInt8](repeating: 0, count: 16384)
        var fds = [
            pollfd(fd: clientFD, events: Int16(POLLIN), revents: 0),
            pollfd(fd: upstreamFD, events: Int16(POLLIN), revents: 0),
        ]
        while !isStopped() {
            fds[0].revents = 0
            fds[1].revents = 0
            let ready = Darwin.poll(&fds, nfds_t(fds.count), 25_000)
            if ready <= 0 {
                if ready < 0 && errno == EINTR { continue }
                break
            }
            for (srcIndex, dstFD) in [(0, upstreamFD), (1, clientFD)] {
                let revents = fds[srcIndex].revents
                if (revents & Int16(POLLERR | POLLNVAL)) != 0 { return }
                if (revents & Int16(POLLIN | POLLHUP)) != 0 {
                    let srcFD = fds[srcIndex].fd
                    let n = Darwin.recv(srcFD, &buffer, buffer.count, 0)
                    if n <= 0 { return }
                    if !writeAll(dstFD, Array(buffer[0..<n])) { return }
                }
            }
        }
    }
}

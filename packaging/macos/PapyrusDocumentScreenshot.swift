import AppKit
import WebKit

/// REQ-PAP-438 / DET-PAP-453: live `#canvas` screenshot capture from the editor
/// `WKWebView`. Captures only the requested canvas rectangle, clamps pixel
/// dimensions proportionally to <= 1600 px on both edges (so Retina 2x displays
/// never emit >2048 px PNGs), and POSTs the PNG directly to the bearer-
/// authenticated per-document route.
final class PapyrusDocumentScreenshot {
    static let protocolVersion = 1
    static let maxSnapshotEdge: CGFloat = 1600
    private let hostID = UUID().uuidString
    private var serverOrigin: URL?
    private var bearerToken: String?

    var capabilityScript: String {
        "window.__PAPYRUS_NATIVE_CAPABILITIES__=Object.assign(window.__PAPYRUS_NATIVE_CAPABILITIES__||{},{documentScreenshot:{version:\(Self.protocolVersion),host:'\(hostID)'}});window.webkit.messageHandlers.papyrusDocumentScreenshot.postMessage({type:'register'});"
    }

    static func boundedPixelSize(pointSize: CGSize, backingScale: CGFloat) -> (width: Int, height: Int) {
        let scale = backingScale >= 1 && backingScale.isFinite ? Double(backingScale) : 1.0
        let rawWidth = max(1.0, Double(pointSize.width) * scale)
        let rawHeight = max(1.0, Double(pointSize.height) * scale)
        let longest = max(rawWidth, rawHeight)
        let ratio = longest > Double(maxSnapshotEdge) ? Double(maxSnapshotEdge) / longest : 1.0
        let width = min(Int(maxSnapshotEdge), max(1, Int((rawWidth * ratio).rounded())))
        let height = min(Int(maxSnapshotEdge), max(1, Int((rawHeight * ratio).rounded())))
        return (width, height)
    }

    static func renderBoundedPNG(image: NSImage, pointSize: CGSize, backingScale: CGFloat) -> Data? {
        let target = boundedPixelSize(pointSize: pointSize, backingScale: backingScale)
        guard let bitmap = NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: target.width,
            pixelsHigh: target.height,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        ), let context = NSGraphicsContext(bitmapImageRep: bitmap) else { return nil }
        bitmap.size = NSSize(width: target.width, height: target.height)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        context.imageInterpolation = .high
        NSColor.white.setFill()
        NSRect(x: 0, y: 0, width: target.width, height: target.height).fill()
        image.draw(
            in: NSRect(x: 0, y: 0, width: target.width, height: target.height),
            from: NSRect(origin: .zero, size: image.size),
            operation: .sourceOver,
            fraction: 1,
            respectFlipped: false,
            hints: nil
        )
        context.flushGraphics()
        NSGraphicsContext.restoreGraphicsState()
        return bitmap.representation(using: .png, properties: [:])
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
              let endpoint = URL(string: "/api/document-screenshot-hosts/\(hostID)", relativeTo: origin) else { return }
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

    func handle(_ body: Any, webView: WKWebView?, backingScaleOverride: CGFloat? = nil) {
        guard let message = body as? [String: Any],
              let type = message["type"] as? String else { return }
        if type == "register" {
            registerHost()
            return
        }
        guard type == "capture",
              let request = message["request"] as? [String: Any],
              (request["protocol_version"] as? NSNumber)?.intValue == Self.protocolVersion,
              let requestID = request["request_id"] as? String,
              let documentID = request["document_id"] as? String,
              Self.isValidPathIdentifier(requestID),
              Self.isValidPathIdentifier(documentID) else { return }
        guard let webView,
              let rectDict = request["rect"] as? [String: Any],
              let x = (rectDict["x"] as? NSNumber)?.doubleValue,
              let y = (rectDict["y"] as? NSNumber)?.doubleValue,
              let width = (rectDict["width"] as? NSNumber)?.doubleValue,
              let height = (rectDict["height"] as? NSNumber)?.doubleValue,
              x.isFinite, y.isFinite, width.isFinite, height.isFinite else {
            postResult(documentID: documentID, requestID: requestID, payload: ["error": "canvas_unavailable"])
            return
        }
        let requested = CGRect(x: x, y: y, width: width, height: height)
        let clipped = requested.intersection(webView.bounds)
        guard !clipped.isNull, clipped.width >= 1, clipped.height >= 1 else {
            postResult(documentID: documentID, requestID: requestID, payload: ["error": "canvas_unavailable"])
            return
        }
        let backingScale = backingScaleOverride
            ?? webView.window?.backingScaleFactor
            ?? NSScreen.main?.backingScaleFactor
            ?? 1.0
        let snapshotConfig = WKSnapshotConfiguration()
        snapshotConfig.rect = clipped
        snapshotConfig.afterScreenUpdates = true
        let viewport = request["viewport"]
        let documentHeight = request["document_height"]
        let clamped = (request["clamped"] as? Bool) ?? false
        let moved = (request["moved"] as? Bool) ?? false
        webView.takeSnapshot(with: snapshotConfig) { [weak self] image, error in
            guard let self else { return }
            guard let image, error == nil,
                  let png = Self.renderBoundedPNG(
                      image: image,
                      pointSize: clipped.size,
                      backingScale: backingScale
                  ) else {
                self.postResult(documentID: documentID, requestID: requestID, payload: ["error": "canvas_unavailable"])
                return
            }
            var payload: [String: Any] = [
                "protocol_version": Self.protocolVersion,
                "data_base64": png.base64EncodedString(),
                "clamped": clamped,
                "moved": moved,
            ]
            if let viewport, !(viewport is NSNull) {
                payload["viewport"] = viewport
            }
            if let documentHeight, !(documentHeight is NSNull) {
                payload["document_height"] = documentHeight
            }
            self.postResult(documentID: documentID, requestID: requestID, payload: payload)
        }
    }

    private func postResult(documentID: String, requestID: String, payload: [String: Any]) {
        guard let origin = serverOrigin, let bearerToken,
              Self.isValidPathIdentifier(documentID),
              Self.isValidPathIdentifier(requestID),
              let endpoint = URL(string: "/api/documents/\(documentID)/canvas-screenshots/\(requestID)", relativeTo: origin),
              let body = try? JSONSerialization.data(withJSONObject: payload) else { return }
        var request = URLRequest(url: endpoint)
        request.httpMethod = "POST"
        request.setValue("Bearer \(bearerToken)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = body
        URLSession.shared.dataTask(with: request).resume()
    }
}

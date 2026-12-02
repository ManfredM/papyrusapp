import AppKit
import Foundation
import PDFKit

private let protocolVersion = 1
private let maxSourceBytes = 32 * 1024 * 1024
private let maxPages = 8
private let maxEdge: CGFloat = 1800
private let maxScale: CGFloat = 2
private let maxAggregatePixels = 24_000_000
private let maxAggregatePNGBytes = 40 * 1024 * 1024

private struct RenderRequest: Decodable {
    let protocolVersion: Int
    let dataBase64: String

    enum CodingKeys: String, CodingKey {
        case protocolVersion = "protocol_version"
        case dataBase64 = "data_base64"
    }
}

private struct RenderedPage: Encodable {
    let number: Int
    let total: Int
    let width: Int
    let height: Int
    let dataBase64: String

    enum CodingKeys: String, CodingKey {
        case number, total, width, height
        case dataBase64 = "data_base64"
    }
}

private struct RenderResponse: Encodable {
    let protocolVersion: Int
    let pages: [RenderedPage]
    let error: String?

    enum CodingKeys: String, CodingKey {
        case protocolVersion = "protocol_version"
        case pages, error
    }
}

private enum RenderFailure: LocalizedError {
    case message(String)
    var errorDescription: String? {
        switch self { case .message(let message): return message }
    }
}

@main
private struct PapyrusPDFRenderer {
    static func main() {
        do {
            // The helper is a one-shot pipe transform. It has no page path or
            // cache: all source, bitmap and PNG data dies with this process.
            let requestData = FileHandle.standardInput.readDataToEndOfFile()
            let request = try JSONDecoder().decode(RenderRequest.self, from: requestData)
            guard request.protocolVersion == protocolVersion else {
                throw RenderFailure.message("unsupported renderer protocol")
            }
            guard let source = Data(base64Encoded: request.dataBase64),
                  !source.isEmpty, source.count <= maxSourceBytes else {
                throw RenderFailure.message("PDF must be nonempty and at most 32 MiB")
            }
            guard let document = PDFDocument(data: source) else {
                throw RenderFailure.message("PDFKit could not open this document")
            }
            guard !document.isLocked else {
                throw RenderFailure.message("the PDF is locked")
            }
            guard (1...maxPages).contains(document.pageCount) else {
                throw RenderFailure.message("PDF must contain between 1 and 8 pages")
            }

            var pages: [RenderedPage] = []
            var aggregatePixels = 0
            var aggregateBytes = 0
            for index in 0..<document.pageCount {
                guard let page = document.page(at: index) else {
                    throw RenderFailure.message("PDFKit could not load page \(index + 1)")
                }
                guard let pdfPage = page.pageRef else {
                    throw RenderFailure.message("PDFKit could not read page \(index + 1) graphics")
                }
                let bounds = pdfPage.getBoxRect(.cropBox)
                guard bounds.minX.isFinite, bounds.minY.isFinite,
                      bounds.width.isFinite, bounds.height.isFinite,
                      bounds.width > 0, bounds.height > 0 else {
                    throw RenderFailure.message("page \(index + 1) has an invalid crop box")
                }
                // REQ-PAP-127, REQ-PAP-353 / DET-PAP-099: size the displayed
                // crop box, then let Core Graphics apply its origin and rotation once.
                let rotation = ((pdfPage.rotationAngle % 360) + 360) % 360
                let quarterTurn = rotation == 90 || rotation == 270
                let displayWidth = quarterTurn ? bounds.height : bounds.width
                let displayHeight = quarterTurn ? bounds.width : bounds.height
                let scale = min(maxScale, maxEdge / max(displayWidth, displayHeight))
                let width = max(1, Int(ceil(displayWidth * scale)))
                let height = max(1, Int(ceil(displayHeight * scale)))
                aggregatePixels += width * height
                guard width <= Int(maxEdge), height <= Int(maxEdge),
                      aggregatePixels <= maxAggregatePixels else {
                    throw RenderFailure.message("rendered pages exceed the 24-megapixel limit")
                }
                guard let bitmap = NSBitmapImageRep(
                    bitmapDataPlanes: nil,
                    pixelsWide: width,
                    pixelsHigh: height,
                    bitsPerSample: 8,
                    samplesPerPixel: 4,
                    hasAlpha: true,
                    isPlanar: false,
                    colorSpaceName: .deviceRGB,
                    bitmapFormat: [],
                    bytesPerRow: 0,
                    bitsPerPixel: 0
                ), let graphics = NSGraphicsContext(bitmapImageRep: bitmap) else {
                    throw RenderFailure.message("cannot allocate page \(index + 1) bitmap")
                }
                NSGraphicsContext.saveGraphicsState()
                NSGraphicsContext.current = graphics
                let context = graphics.cgContext
                context.setFillColor(NSColor.white.cgColor)
                context.fill(CGRect(x: 0, y: 0, width: width, height: height))
                // AppKit bitmap contexts already have the PDF's upward Y axis.
                // A negative Y scale reflects both text and asymmetric shapes.
                context.scaleBy(x: scale, y: scale)
                context.concatenate(pdfPage.getDrawingTransform(
                    .cropBox,
                    rect: CGRect(x: 0, y: 0, width: displayWidth, height: displayHeight),
                    rotate: 0,
                    preserveAspectRatio: true
                ))
                context.drawPDFPage(pdfPage)
                NSGraphicsContext.restoreGraphicsState()
                guard let png = bitmap.representation(using: .png, properties: [:]) else {
                    throw RenderFailure.message("cannot encode page \(index + 1) as PNG")
                }
                aggregateBytes += png.count
                guard aggregateBytes <= maxAggregatePNGBytes else {
                    throw RenderFailure.message("rendered PNGs exceed the 40 MiB limit")
                }
                pages.append(RenderedPage(
                    number: index + 1,
                    total: document.pageCount,
                    width: width,
                    height: height,
                    dataBase64: png.base64EncodedString()
                ))
            }
            write(RenderResponse(protocolVersion: protocolVersion, pages: pages, error: nil))
        } catch {
            write(RenderResponse(
                protocolVersion: protocolVersion,
                pages: [],
                error: error.localizedDescription
            ))
        }
    }

    private static func write(_ response: RenderResponse) {
        if let data = try? JSONEncoder().encode(response) {
            FileHandle.standardOutput.write(data)
        }
    }
}

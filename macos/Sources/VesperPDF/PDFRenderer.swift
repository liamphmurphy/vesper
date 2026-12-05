import AppKit
import ImageIO
import PDFKit
import UniformTypeIdentifiers
import WebKit

/// Renders one request: the body, then any header and footer bands, then the page count
/// and preview PNGs from the finished file.
@MainActor
enum PDFRenderer {
    /// Previews are at most this wide, and never above 2x.
    static let previewMaxWidth = 900.0

    static func render(_ req: RenderRequest, now: Date = Date()) async throws(RenderError) -> RenderSummary {
        try req.validate()
        let outDir = URL(fileURLWithPath: req.outDir, isDirectory: true)
        let work = outDir.appending(path: "work", directoryHint: .isDirectory)
        do {
            try FileManager.default.createDirectory(at: work, withIntermediateDirectories: true)
        } catch {
            throw .failed("couldn't create \(work.path): \(error.localizedDescription)")
        }
        defer { try? FileManager.default.removeItem(at: work) }

        let rules = try await OfflinePrinter.compileRules(in: work.appending(path: "rules", directoryHint: .isDirectory))
        let fonts = BundledFontSchemeHandler(fontsDir: req.fontsDir.map { URL(fileURLWithPath: $0, isDirectory: true) })
        let geometry = req.geometry
        let printable = geometry.width - geometry.left - geometry.right

        let bodyURL = work.appending(path: "body.pdf")
        try await OfflinePrinter(rules: rules, fonts: fonts, printBackground: req.printBackground, viewportWidth: printable)
            .print(html: req.html, geometry: geometry, to: bodyURL)
        guard let body = PDFDocument(url: bodyURL), body.pageCount > 0 else {
            throw .failed("WebKit produced an unreadable PDF")
        }
        let pages = body.pageCount

        let finalURL = outDir.appending(path: "document.pdf")
        try? FileManager.default.removeItem(at: finalURL)
        let date = now.formatted(date: .numeric, time: .omitted)
        let header = try await band(req.headerHTML, height: geometry.top, pages: pages, req: req, date: date,
                                    rules: rules, fonts: fonts, to: work.appending(path: "header.pdf"))
        let footer = try await band(req.footerHTML, height: geometry.bottom, pages: pages, req: req, date: date,
                                    rules: rules, fonts: fonts, to: work.appending(path: "footer.pdf"))
        if header == nil && footer == nil {
            do {
                try FileManager.default.moveItem(at: bodyURL, to: finalURL)
            } catch {
                throw .failed("couldn't move the PDF into place: \(error.localizedDescription)")
            }
        } else {
            try RunningBands.composite(body: body, header: header, footer: footer, geometry: geometry, to: finalURL)
        }

        guard let doc = PDFDocument(url: finalURL) else { throw .failed("couldn't reopen the finished PDF") }
        var previews: [PreviewFile] = []
        for page in req.previewPages where page <= doc.pageCount {
            guard let pdfPage = doc.page(at: page - 1) else { continue }
            let name = "page-\(page).png"
            let (w, h) = try writePreview(pdfPage, to: outDir.appending(path: name))
            previews.append(PreviewFile(page: page, width: w, height: h, file: name))
        }
        return RenderSummary(pages: doc.pageCount, pdf: "document.pdf", previews: previews)
    }

    /// Prints a header or footer band document, or returns nil when there's no template or
    /// no margin to put it in.
    private static func band(
        _ template: String?, height: Double, pages: Int, req: RenderRequest, date: String,
        rules: WKContentRuleList, fonts: BundledFontSchemeHandler, to url: URL
    ) async throws(RenderError) -> PDFDocument? {
        guard let template, !template.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, height >= 1 else {
            return nil
        }
        let geometry = req.geometry
        let html = RunningBands.document(
            template: template, pages: pages, height: height, geometry: geometry,
            baseCSS: req.baseCSS, title: req.title, date: date
        )
        let bandGeometry = RunningBands.pageGeometry(width: geometry.width, bandHeight: height)
        try await OfflinePrinter(rules: rules, fonts: fonts, printBackground: req.printBackground, viewportWidth: geometry.width)
            .print(html: html, geometry: bandGeometry, to: url)
        guard let doc = PDFDocument(url: url) else { throw .failed("WebKit produced an unreadable header or footer") }
        guard doc.pageCount == pages else {
            throw .invalid("header_html or footer_html is too tall for its margin (it took \(doc.pageCount) pages for \(pages)); shorten it or raise the margin")
        }
        return doc
    }

    /// Rasterizes one page on white and writes it as a PNG; returns its pixel size.
    static func writePreview(_ page: PDFPage, to url: URL) throws(RenderError) -> (Int, Int) {
        let bounds = page.bounds(for: .mediaBox)
        let scale = min(2, previewMaxWidth / max(bounds.width, 1))
        let w = max(Int((bounds.width * scale).rounded()), 1)
        let h = max(Int((bounds.height * scale).rounded()), 1)
        guard let ctx = CGContext(
            data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
        ) else { throw .failed("couldn't allocate a preview bitmap") }
        ctx.setFillColor(CGColor(gray: 1, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
        ctx.scaleBy(x: scale, y: scale)
        ctx.translateBy(x: -bounds.minX, y: -bounds.minY)
        page.draw(with: .mediaBox, to: ctx)
        guard let image = ctx.makeImage(),
              let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil) else {
            throw .failed("couldn't encode a preview")
        }
        CGImageDestinationAddImage(dest, image, nil)
        guard CGImageDestinationFinalize(dest) else { throw .failed("couldn't write a preview") }
        return (w, h)
    }
}

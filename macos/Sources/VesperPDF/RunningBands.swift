import CoreGraphics
import Foundation
import PDFKit

/// Running headers and footers. WebKit has no print header/footer templates, so each one is
/// printed as its own document with one page per body page and drawn into that page's margin
/// afterwards. Template classes fill in the way Chromium's did: `pageNumber`, `totalPages`, `date`
/// and `title`. With page scripts off they're filled by per-page CSS `content`, not by rewriting
/// the markup.
///
/// A band sits at the top of a page `slack` points taller than itself and is clipped to the margin
/// when drawn: a page exactly the band's height leaves no room for the small offsets WebKit's
/// print path adds, and every band then spills onto a second page.
enum RunningBands {
    static let slack = 72.0
    /// Margin around a band's page, cropped away when drawing: with no margin the print system
    /// clamps to the default printer's imageable area, which shifts the band by a machine-dependent
    /// few points.
    static let inset = 36.0

    /// The page a band `width` by `height` points prints on: the band is its printable area.
    static func pageGeometry(width: Double, bandHeight height: Double) -> PageGeometry {
        PageGeometry(
            width: width + 2 * inset, height: height + slack + 2 * inset,
            top: inset, right: inset, bottom: inset, left: inset
        )
    }

    /// The document holding `template` once per page, for a band `height` points tall.
    static func document(
        template: String, pages: Int, height: Double, geometry: PageGeometry,
        baseCSS: String, title: String?, date: String
    ) -> String {
        var css = """
        \(baseCSS)
        html,body{margin:0;padding:0;}
        .vesper-band{box-sizing:border-box;width:100%;height:\(fmt(height))pt;overflow:hidden;display:flex;\
        align-items:center;padding:0 \(fmt(geometry.right))pt 0 \(fmt(geometry.left))pt;font-size:9pt;color:#555;\
        break-after:page;page-break-after:always;}
        .vesper-band:last-child{break-after:auto;page-break-after:auto;}
        .vesper-band>.vesper-band-content{width:100%;}
        .totalPages::after{content:\(cssString(String(pages)))}
        .date::after{content:\(cssString(date))}
        .title::after{content:\(cssString(title ?? ""))}

        """
        for page in 1...max(pages, 1) {
            css += "#vesper-band-\(page) .pageNumber::after{content:\"\(page)\"}\n"
        }
        var body = ""
        for page in 1...max(pages, 1) {
            body += "<div class=\"vesper-band\" id=\"vesper-band-\(page)\"><div class=\"vesper-band-content\">\(template)</div></div>\n"
        }
        return """
        <!doctype html>
        <html><head><meta charset="utf-8"><style>
        \(css)</style></head><body>
        \(body)</body></html>
        """
    }

    /// A CSS string literal for `s`: quotes and backslashes escaped, line breaks as `\A`, and
    /// `<` escaped so the text can't close the enclosing <style>.
    static func cssString(_ s: String) -> String {
        var out = "\""
        for ch in s.unicodeScalars {
            switch ch {
            case "\"": out += "\\\""
            case "\\": out += "\\\\"
            case "\n", "\r": out += "\\A "
            case "<": out += "\\3C "
            default: out.unicodeScalars.append(ch)
            }
        }
        return out + "\""
    }

    /// Draws each header band into the top margin and each footer band into the bottom
    /// margin of the matching body page, then carries the body's links over.
    static func composite(body: PDFDocument, header: PDFDocument?, footer: PDFDocument?, geometry: PageGeometry, to url: URL) throws(RenderError) {
        var mediaBox = CGRect(x: 0, y: 0, width: geometry.width, height: geometry.height)
        guard let ctx = CGContext(url as CFURL, mediaBox: &mediaBox, nil) else {
            throw .failed("couldn't create the output PDF")
        }
        for i in 0..<body.pageCount {
            guard let page = body.page(at: i)?.pageRef else { continue }
            var box = page.getBoxRect(.mediaBox)
            ctx.beginPage(mediaBox: &box)
            ctx.drawPDFPage(page)
            if let band = header?.page(at: i)?.pageRef {
                draw(band, into: CGRect(x: box.minX, y: box.maxY - geometry.top, width: box.width, height: geometry.top), in: ctx)
            }
            if let band = footer?.page(at: i)?.pageRef {
                draw(band, into: CGRect(x: box.minX, y: box.minY, width: box.width, height: geometry.bottom), in: ctx)
            }
            ctx.endPage()
        }
        ctx.closePDF()

        // Drawing a page keeps its content but not its annotations, so re-add the links.
        guard let out = PDFDocument(url: url) else { throw .failed("couldn't reopen the composed PDF") }
        var hasLinks = false
        for i in 0..<min(body.pageCount, out.pageCount) {
            guard let src = body.page(at: i), let dst = out.page(at: i) else { continue }
            for annotation in src.annotations where annotation.type == PDFAnnotationSubtype.link.rawValue.trimmingCharacters(in: ["/"]) {
                if let copy = annotation.copy() as? PDFAnnotation {
                    dst.addAnnotation(copy)
                    hasLinks = true
                }
            }
        }
        if hasLinks, !out.write(to: url) {
            throw .failed("couldn't write the composed PDF")
        }
    }

    /// Draws the band at the top of a band page's printable area into `rect`, clipped so the
    /// rest of the page (inset and slack) never covers the body.
    private static func draw(_ band: CGPDFPage, into rect: CGRect, in ctx: CGContext) {
        let page = band.getBoxRect(.mediaBox)
        ctx.saveGState()
        ctx.clip(to: rect)
        // Line the band page's printable top-left corner up with the margin's top-left corner.
        ctx.translateBy(x: rect.minX - (page.minX + inset), y: rect.maxY - (page.maxY - inset))
        ctx.drawPDFPage(band)
        ctx.restoreGState()
    }

    private static func fmt(_ v: Double) -> String {
        String(format: "%.2f", v)
    }
}

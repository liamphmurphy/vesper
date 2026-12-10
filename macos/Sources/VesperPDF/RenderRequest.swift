import Foundation

/// One render, as the Rust server sends it on stdin (rust/crates/vesper-comms/src/pdfrender). The server has
/// already validated the request, applied landscape, converted lengths to PDF points and wrapped
/// the HTML with the bundled-font CSS, so this side only renders.
struct RenderRequest: Decodable, Sendable {
    var html: String
    /// The bundled @font-face rules and print reset, reused for header and footer bands.
    var baseCSS: String
    var headerHTML: String?
    var footerHTML: String?
    /// Fills `.title` in header and footer templates.
    var title: String?
    var paperWidth: Double
    var paperHeight: Double
    var marginTop: Double
    var marginRight: Double
    var marginBottom: Double
    var marginLeft: Double
    var printBackground: Bool
    var previewPages: [Int]
    /// Root of the bundled TTFs (`designs/Inter-*.ttf`, `slides/Liberation*.ttf`).
    var fontsDir: String?
    var outDir: String

    enum CodingKeys: String, CodingKey {
        case html
        case baseCSS = "base_css"
        case headerHTML = "header_html"
        case footerHTML = "footer_html"
        case title
        case paperWidth = "paper_width_pt"
        case paperHeight = "paper_height_pt"
        case marginTop = "margin_top_pt"
        case marginRight = "margin_right_pt"
        case marginBottom = "margin_bottom_pt"
        case marginLeft = "margin_left_pt"
        case printBackground = "print_background"
        case previewPages = "preview_pages"
        case fontsDir = "fonts_dir"
        case outDir = "out_dir"
    }

    var geometry: PageGeometry {
        PageGeometry(
            width: paperWidth, height: paperHeight,
            top: marginTop, right: marginRight, bottom: marginBottom, left: marginLeft
        )
    }

    /// Rejects what the server should never send, so a bad caller fails loudly instead of
    /// printing a page WebKit silently clamps.
    func validate() throws(RenderError) {
        if html.isEmpty { throw .invalid("html is empty") }
        if outDir.isEmpty { throw .invalid("out_dir is required") }
        // 2in to 24in pages, as the server allows.
        for (name, v) in [("paper_width_pt", paperWidth), ("paper_height_pt", paperHeight)]
        where !(144...1728).contains(v) {
            throw .invalid("\(name) must be between 144 and 1728 points")
        }
        for (name, v) in [("margin_top_pt", marginTop), ("margin_right_pt", marginRight),
                          ("margin_bottom_pt", marginBottom), ("margin_left_pt", marginLeft)]
        where !(0...288).contains(v) {
            throw .invalid("\(name) must be between 0 and 288 points")
        }
        if marginLeft + marginRight >= paperWidth || marginTop + marginBottom >= paperHeight {
            throw .invalid("margins leave no printable area")
        }
        if previewPages.count > 4 || previewPages.contains(where: { $0 < 1 }) {
            throw .invalid("preview_pages takes up to 4 page numbers from 1")
        }
    }
}

/// Paper size and margins in PDF points.
struct PageGeometry: Equatable, Sendable {
    var width: Double
    var height: Double
    var top: Double
    var right: Double
    var bottom: Double
    var left: Double
}

/// What the helper writes to stdout when it succeeds. Files are relative to `out_dir`.
struct RenderSummary: Encodable, Equatable {
    var pages: Int
    var pdf: String
    var previews: [PreviewFile]
}

struct PreviewFile: Encodable, Equatable {
    var page: Int
    var width: Int
    var height: Int
    var file: String
}

/// Exit 2 is the request's fault and its message is shown to the persona; exit 1 is ours.
enum RenderError: Error, Equatable, CustomStringConvertible {
    case invalid(String)
    case failed(String)

    var description: String {
        switch self {
        case .invalid(let m), .failed(let m): m
        }
    }

    var exitCode: Int32 {
        switch self {
        case .invalid: 2
        case .failed: 1
        }
    }
}

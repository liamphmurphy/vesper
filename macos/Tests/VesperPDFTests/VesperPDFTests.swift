import AppKit
import Foundation
import Network
import PDFKit
import Testing
@testable import VesperPDF

// The font scheme handler is a WebKit main-actor type, so build it there.
@Suite("vesper-pdf request and template logic")
@MainActor
struct VesperPDFUnitTests {
    static func request(_ edit: (inout RenderRequest) -> Void = { _ in }) -> RenderRequest {
        var r = RenderRequest(
            html: "<p>hi</p>", baseCSS: "", headerHTML: nil, footerHTML: nil, title: nil,
            paperWidth: 612, paperHeight: 792, marginTop: 43.2, marginRight: 43.2, marginBottom: 43.2, marginLeft: 43.2,
            printBackground: true, previewPages: [1], fontsDir: nil, outDir: "/tmp/out"
        )
        edit(&r)
        return r
    }

    @Test("decodes the server's wire format")
    func decodesWire() throws {
        let json = """
        {"html":"<p>x</p>","base_css":"b","header_html":"<span class=\\"pageNumber\\"></span>","title":"T",
         "paper_width_pt":595.44,"paper_height_pt":841.68,"margin_top_pt":57.6,"margin_right_pt":43.2,
         "margin_bottom_pt":57.6,"margin_left_pt":43.2,"print_background":false,"preview_pages":[1,2],
         "fonts_dir":"/f","out_dir":"/o"}
        """
        let r = try JSONDecoder().decode(RenderRequest.self, from: Data(json.utf8))
        #expect(r.geometry == PageGeometry(width: 595.44, height: 841.68, top: 57.6, right: 43.2, bottom: 57.6, left: 43.2))
        #expect(r.headerHTML == "<span class=\"pageNumber\"></span>")
        #expect(r.footerHTML == nil)
        #expect(r.printBackground == false)
        #expect(r.previewPages == [1, 2])
        #expect(throws: Never.self) { try r.validate() }
    }

    @Test("rejects geometry and previews the server never sends")
    func validates() {
        #expect(throws: RenderError.self) { try Self.request { $0.paperWidth = 50 }.validate() }
        #expect(throws: RenderError.self) { try Self.request { $0.marginLeft = 300 }.validate() }
        #expect(throws: RenderError.self) { try Self.request { $0.marginTop = 288; $0.marginBottom = 288; $0.paperHeight = 576 }.validate() }
        #expect(throws: RenderError.self) { try Self.request { $0.previewPages = [1, 2, 3, 4, 5] }.validate() }
        #expect(throws: RenderError.self) { try Self.request { $0.previewPages = [0] }.validate() }
        #expect(throws: RenderError.self) { try Self.request { $0.html = "" }.validate() }
    }

    @Test("font scheme serves only dir/name.ttf inside the fonts directory")
    func fontPaths() {
        let h = BundledFontSchemeHandler(fontsDir: URL(fileURLWithPath: "/fonts", isDirectory: true))
        #expect(h.fontFile(for: URL(string: "vesper-pdf://fonts/designs/Inter-Regular.ttf")!)?.path == "/fonts/designs/Inter-Regular.ttf")
        #expect(h.fontFile(for: URL(string: "vesper-pdf://fonts/../etc/passwd.ttf")!) == nil)
        #expect(h.fontFile(for: URL(string: "vesper-pdf://fonts/designs/%2E%2E/x.ttf")!) == nil)
        #expect(h.fontFile(for: URL(string: "vesper-pdf://fonts/designs/notes.txt")!) == nil)
        #expect(h.fontFile(for: URL(string: "vesper-pdf://document/designs/Inter-Regular.ttf")!) == nil)
        #expect(h.fontFile(for: URL(string: "vesper-pdf://fonts/a/b/c.ttf")!) == nil)
        #expect(BundledFontSchemeHandler(fontsDir: nil).fontFile(for: URL(string: "vesper-pdf://fonts/designs/Inter-Regular.ttf")!) == nil)
    }

    @Test("only the document, about: and data: frames may navigate")
    func navigation() {
        #expect(OfflineScheme.allowsNavigation(to: OfflineScheme.documentBase))
        #expect(OfflineScheme.allowsNavigation(to: URL(string: "about:srcdoc")))
        #expect(OfflineScheme.allowsNavigation(to: URL(string: "data:text/html,hi")))
        #expect(!OfflineScheme.allowsNavigation(to: URL(string: "https://example.com/")))
        #expect(!OfflineScheme.allowsNavigation(to: URL(string: "file:///etc/hosts")))
        #expect(!OfflineScheme.allowsNavigation(to: URL(string: "vesper-pdf://fonts/designs/Inter-Regular.ttf")))
        #expect(!OfflineScheme.allowsNavigation(to: nil))
    }

    @Test("band document fills page numbers per page and escapes text")
    func bandDocument() {
        let geometry = PageGeometry(width: 612, height: 792, top: 57.6, right: 43.2, bottom: 57.6, left: 43.2)
        let html = RunningBands.document(
            template: "<span class=\"pageNumber\"></span>/<span class=\"totalPages\"></span>",
            pages: 3, height: 57.6, geometry: geometry, baseCSS: "/*base*/", title: "Q4 \"Review\"</style>", date: "12/5/2026"
        )
        #expect(html.contains("/*base*/"))
        #expect(html.contains("#vesper-band-1 .pageNumber::after{content:\"1\"}"))
        #expect(html.contains("#vesper-band-3 .pageNumber::after{content:\"3\"}"))
        #expect(!html.contains("#vesper-band-4"))
        #expect(html.contains(".totalPages::after{content:\"3\"}"))
        #expect(html.components(separatedBy: "class=\"vesper-band\"").count - 1 == 3)
        #expect(!html.contains("Review\"</style>"))
        #expect(RunningBands.cssString("a\"b\\c\nd<e") == "\"a\\\"b\\\\c\\A d\\3C e\"")
    }
}

/// Real renders through WebKit and PDFKit. WebKit needs a logged-in GUI session, which a
/// Mac desktop and CI's macOS runners have and a bare SSH shell doesn't.
@Suite("vesper-pdf renders", .serialized, .enabled(if: hasGUISession, "needs a logged-in GUI session"))
@MainActor
struct VesperPDFRenderTests {
    init() {
        _ = NSApplication.shared
    }

    private func outDir() throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appending(path: "vesper-pdf-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private static var fontsDir: String {
        // macos/Tests/VesperPDFTests/ -> repo root -> design-worker/fonts
        URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent().appending(path: "design-worker/fonts").path
    }

    @Test("paginates, draws running bands and writes previews")
    func paginates() async throws {
        let dir = try outDir()
        defer { try? FileManager.default.removeItem(at: dir) }
        let paragraphs = (1...12).map { "<p style=\"height:200px\">Section \($0)</p>" }.joined()
        let req = VesperPDFUnitTests.request {
            $0.html = "<!doctype html><html><head><meta charset=utf-8></head><body><h1>Report</h1>\(paragraphs)<a href=\"https://example.com\">link</a></body></html>"
            // The server always sends border-box sizing; without it the bands overflowed sideways
            // and WebKit shrank them to fit, which hid bands too tall for their page.
            $0.baseCSS = "*,*::before,*::after{box-sizing:border-box;}"
            $0.headerHTML = "<div>Running header</div>"
            $0.footerHTML = "<div>Page <span class=\"pageNumber\"></span> of <span class=\"totalPages\"></span></div>"
            $0.marginTop = 57.6
            $0.marginBottom = 57.6
            $0.previewPages = [1, 2]
            $0.outDir = dir.path
            $0.fontsDir = Self.fontsDir
        }
        let summary = try await PDFRenderer.render(req)
        #expect(summary.pages >= 3)
        #expect(summary.previews.map(\.page) == [1, 2])
        #expect(summary.previews.first?.width == 900)

        let doc = try #require(PDFDocument(url: dir.appending(path: summary.pdf)))
        #expect(doc.pageCount == summary.pages)
        let first = try #require(doc.page(at: 0))
        #expect(first.bounds(for: .mediaBox).size == CGSize(width: 612, height: 792))
        let text = try #require(first.string)
        #expect(text.contains("Report"))
        #expect(text.contains("Running header"))
        #expect(text.contains("Page 1 of \(summary.pages)"))
        // The header sits in the top margin, aligned with the body's left margin, unscaled.
        let headerRange = (text as NSString).range(of: "Running header")
        let headerBounds = try #require(first.selection(for: headerRange)).bounds(for: first)
        #expect(abs(headerBounds.minX - req.marginLeft) < 2, "header starts at x=\(headerBounds.minX)")
        #expect(headerBounds.minY > 792 - req.marginTop && headerBounds.maxY < 792, "header at y=\(headerBounds.minY)...\(headerBounds.maxY)")
        let last = try #require(doc.page(at: summary.pages - 1)?.string)
        #expect(last.contains("Page \(summary.pages) of \(summary.pages)"))
        #expect(FileManager.default.fileExists(atPath: dir.appending(path: "page-2.png").path))
        #expect(!FileManager.default.fileExists(atPath: dir.appending(path: "work").path))
    }

    @Test("renders bundled fonts by family name")
    func bundledFonts() async throws {
        let dir = try outDir()
        defer { try? FileManager.default.removeItem(at: dir) }
        let fontFace = "@font-face{font-family:\"Liberation Mono\";src:url(\"vesper-pdf://fonts/slides/LiberationMono-Regular.ttf\") format(\"truetype\");font-weight:400;font-style:normal;font-display:block;}"
        let req = VesperPDFUnitTests.request {
            $0.html = "<!doctype html><html><head><style>\(fontFace) body{font-family:\"Liberation Mono\"}</style></head><body>monospace</body></html>"
            $0.previewPages = []
            $0.outDir = dir.path
            $0.fontsDir = Self.fontsDir
        }
        let summary = try await PDFRenderer.render(req)
        let raw = try Data(contentsOf: dir.appending(path: summary.pdf))
        #expect(raw.range(of: Data("LiberationMono".utf8)) != nil, "the bundled font should be embedded in the PDF")
    }

    @Test("prints CSS lengths at their real size, like Chromium did")
    func cssScale() async throws {
        let dir = try outDir()
        defer { try? FileManager.default.removeItem(at: dir) }
        let req = VesperPDFUnitTests.request {
            $0.html = "<!doctype html><html><body style=\"margin:0\"><p style=\"margin:0 0 0 2in;font-size:12pt\">Indented</p></body></html>"
            $0.previewPages = []
            $0.outDir = dir.path
        }
        let summary = try await PDFRenderer.render(req)
        let page = try #require(PDFDocument(url: dir.appending(path: summary.pdf))?.page(at: 0))
        let text = try #require(page.string)
        let bounds = try #require(page.selection(for: (text as NSString).range(of: "Indented"))).bounds(for: page)
        // WebKit alone prints a CSS px at 0.8pt, which would put this at 43.2 + 153.6.
        #expect(abs(bounds.minX - (req.marginLeft + 144)) < 1.5, "2in indent printed at x=\(bounds.minX)")
    }

    @Test("makes no network requests, whatever the document asks for")
    func offline() async throws {
        let listener = try Tripwire()
        defer { listener.stop() }
        let port = try await listener.start()
        let origin = "http://127.0.0.1:\(port)"
        let dir = try outDir()
        defer { try? FileManager.default.removeItem(at: dir) }
        let req = VesperPDFUnitTests.request {
            $0.html = """
            <!doctype html><html><head>
            <link rel="stylesheet" href="\(origin)/style.css">
            <link rel="preload" as="image" href="\(origin)/preload.png">
            <link rel="prefetch" href="\(origin)/prefetch">
            <meta http-equiv="refresh" content="0; url=\(origin)/refresh">
            <style>@font-face{font-family:X;src:url(\(origin)/font.ttf)} body{font-family:X;background:url(\(origin)/bg.png)}</style>
            <script src="\(origin)/script.js"></script>
            </head><body>
            <img src="\(origin)/img.png"><img src="//127.0.0.1:\(port)/proto-relative.png">
            <iframe src="\(origin)/frame"></iframe>
            <object data="\(origin)/object"></object>
            <video src="\(origin)/video.mp4" autoplay></video>
            <script>fetch("\(origin)/fetch")</script>
            <img src="file:///etc/hosts"><img src="relative.png">
            <p>offline</p>
            </body></html>
            """
            $0.headerHTML = "<img src=\"\(origin)/header.png\">"
            $0.previewPages = []
            $0.outDir = dir.path
        }
        let summary = try await PDFRenderer.render(req)
        #expect(summary.pages >= 1)
        // Give any straggling request a moment to land before checking.
        try await Task.sleep(for: .milliseconds(500))
        #expect(listener.connections == 0, "the renderer reached the network")
    }
}

let hasGUISession = CGSessionCopyCurrentDictionary() != nil

/// A localhost listener that counts connections; any connection is a leak.
final class Tripwire: @unchecked Sendable {
    private let listener: NWListener
    private let lock = NSLock()
    private var count = 0

    var connections: Int {
        lock.withLock { count }
    }

    init() throws {
        let params = NWParameters.tcp
        params.requiredLocalEndpoint = NWEndpoint.hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: params)
    }

    func start() async throws -> UInt16 {
        listener.newConnectionHandler = { [weak self] conn in
            self?.lock.withLock { self?.count += 1 }
            conn.cancel()
        }
        return try await withCheckedThrowingContinuation { c in
            nonisolated(unsafe) var resumed = false
            listener.stateUpdateHandler = { [listener] state in
                guard !resumed else { return }
                switch state {
                case .ready:
                    resumed = true
                    c.resume(returning: listener.port?.rawValue ?? 0)
                case .failed(let e):
                    resumed = true
                    c.resume(throwing: e)
                default:
                    break
                }
            }
            listener.start(queue: .global())
        }
    }

    func stop() {
        listener.cancel()
    }
}

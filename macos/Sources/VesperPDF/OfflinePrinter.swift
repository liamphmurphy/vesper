import AppKit
import WebKit

/// The scheme every document loads under. Relative URLs resolve to it and are refused; the
/// only thing it serves is the bundled fonts under `vesper-pdf://fonts/`.
enum OfflineScheme {
    static let name = "vesper-pdf"
    static let documentBase = URL(string: "vesper-pdf://document/")!
    /// WebKit lays a printed page out 1.25x wider than its paper and shrinks it to fit, so a CSS
    /// px prints at 0.8pt. Zooming the root element by this brings it to CSS's (and Chromium's)
    /// 0.75pt, so 1in prints as an inch and 100% still spans the printable width.
    static let printZoom = 0.75 / 0.8

    /// Blocks every load first, then lets back in only what can't reach the network: this
    /// scheme, data: URIs and about: frames. WebKit applies it to subresources, frames,
    /// prefetches and pings alike, which a navigation delegate alone doesn't see.
    static let contentRules = """
    [
      {"trigger": {"url-filter": ".*"}, "action": {"type": "block"}},
      {"trigger": {"url-filter": "^vesper-pdf:"}, "action": {"type": "ignore-previous-rules"}},
      {"trigger": {"url-filter": "^data:"}, "action": {"type": "ignore-previous-rules"}},
      {"trigger": {"url-filter": "^about:"}, "action": {"type": "ignore-previous-rules"}}
    ]
    """

    /// Whether a navigation may proceed: the document itself, about:blank/srcdoc frames and
    /// data: frames. Links, refreshes and form posts to anywhere else are cancelled.
    static func allowsNavigation(to url: URL?) -> Bool {
        guard let url else { return false }
        switch url.scheme?.lowercased() {
        case "about", "data": return true
        case name: return url.host == documentBase.host
        default: return false
        }
    }
}

/// Serves `vesper-pdf://fonts/<dir>/<file>.ttf` from the bundled fonts directory and fails
/// everything else, so a relative `src` or `href` in the document can't read the disk.
final class BundledFontSchemeHandler: NSObject, WKURLSchemeHandler {
    private let fontsDir: URL?

    init(fontsDir: URL?) {
        self.fontsDir = fontsDir?.standardizedFileURL
    }

    /// The file a font URL maps to, or nil when it isn't a plain `dir/name.ttf` inside the
    /// fonts directory.
    func fontFile(for url: URL) -> URL? {
        guard let fontsDir, url.scheme == OfflineScheme.name, url.host == "fonts" else { return nil }
        let parts = url.path.split(separator: "/", omittingEmptySubsequences: true)
        guard parts.count == 2, parts.allSatisfy(Self.isSafeComponent), parts[1].hasSuffix(".ttf") else {
            return nil
        }
        let file = fontsDir.appending(path: String(parts[0])).appending(path: String(parts[1]))
        guard file.standardizedFileURL.path.hasPrefix(fontsDir.path + "/") else { return nil }
        return file
    }

    private static func isSafeComponent(_ s: Substring) -> Bool {
        !s.isEmpty && s != "." && s != ".."
            && s.unicodeScalars.allSatisfy { CharacterSet.alphanumerics.contains($0) || "-_.".unicodeScalars.contains($0) }
    }

    func webView(_ webView: WKWebView, start task: any WKURLSchemeTask) {
        guard let url = task.request.url, let file = fontFile(for: url),
              let data = try? Data(contentsOf: file) else {
            task.didFailWithError(URLError(.fileDoesNotExist))
            return
        }
        task.didReceive(URLResponse(url: url, mimeType: "font/ttf", expectedContentLength: data.count, textEncodingName: nil))
        task.didReceive(data)
        task.didFinish()
    }

    func webView(_ webView: WKWebView, stop task: any WKURLSchemeTask) {}
}

/// Paginates an HTML document to a PDF with WebKit's print path, offline and with page
/// scripts off. One printer renders one document.
@MainActor
final class OfflinePrinter: NSObject, WKNavigationDelegate {
    private let webView: WKWebView
    private let window: NSWindow
    private var loadContinuation: CheckedContinuation<Void, any Error>?
    private let printDone = PrintCompletion()

    init(rules: WKContentRuleList, fonts: BundledFontSchemeHandler, printBackground: Bool, viewportWidth: Double) {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.setURLSchemeHandler(fonts, forURLScheme: OfflineScheme.name)
        config.userContentController.add(rules)
        config.defaultWebpagePreferences.allowsContentJavaScript = false
        // Safe Browsing looks URLs up over the network.
        config.preferences.isFraudulentWebsiteWarningEnabled = false
        config.preferences.shouldPrintBackgrounds = printBackground
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        config.mediaTypesRequiringUserActionForPlayback = .all
        config.allowsAirPlayForMediaPlayback = false
        config.suppressesIncrementalRendering = true

        let frame = NSRect(x: 0, y: 0, width: max(viewportWidth, 100), height: 800)
        webView = WKWebView(frame: frame, configuration: config)
        // WebKit only prints a view that's in a window; this one is never ordered on screen.
        window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = webView
        super.init()
        webView.navigationDelegate = self
    }

    /// Compiles the offline content rules into a throwaway store, so nothing is written to
    /// the user's WebKit caches.
    static func compileRules(in dir: URL) async throws(RenderError) -> WKContentRuleList {
        guard let store = WKContentRuleListStore(url: dir) else {
            throw .failed("couldn't create the content rule store")
        }
        do {
            guard let list = try await store.compileContentRuleList(
                forIdentifier: "vesper-pdf-offline", encodedContentRuleList: OfflineScheme.contentRules
            ) else { throw RenderError.failed("content rules compiled to nothing") }
            return list
        } catch let e as RenderError {
            throw e
        } catch {
            throw .failed("couldn't compile the offline content rules: \(error.localizedDescription)")
        }
    }

    /// Loads `html`, waits for its fonts and images, and prints it to `url`.
    func print(html: String, geometry: PageGeometry, to url: URL) async throws(RenderError) {
        do {
            try await withCheckedThrowingContinuation { (c: CheckedContinuation<Void, any Error>) in
                loadContinuation = c
                webView.loadHTMLString(html, baseURL: OfflineScheme.documentBase)
            }
        } catch {
            throw .failed("the document didn't load: \(error.localizedDescription)")
        }
        await settle()

        let info = NSPrintInfo()
        info.paperSize = NSSize(width: geometry.width, height: geometry.height)
        info.topMargin = geometry.top
        info.rightMargin = geometry.right
        info.bottomMargin = geometry.bottom
        info.leftMargin = geometry.left
        info.horizontalPagination = .fit
        info.verticalPagination = .automatic
        info.isHorizontallyCentered = false
        info.isVerticallyCentered = false
        info.jobDisposition = .save
        info.dictionary()[NSPrintInfo.AttributeKey.jobSavingURL] = url

        let op = webView.printOperation(with: info)
        op.showsPrintPanel = false
        op.showsProgressPanel = false
        // Without a frame the print view lays out at zero size and every page comes out blank.
        op.view?.frame = webView.bounds
        let ok = await withCheckedContinuation { (c: CheckedContinuation<Bool, Never>) in
            printDone.set(c)
            op.runModal(
                for: window, delegate: self,
                didRun: #selector(printOperationDidRun(_:success:contextInfo:)), contextInfo: nil
            )
        }
        guard ok, FileManager.default.fileExists(atPath: url.path) else {
            throw .failed("WebKit didn't produce a PDF")
        }
    }

    /// Zooms the page to print at CSS scale (see `OfflineScheme.printZoom`) and waits for web
    /// fonts and images to finish loading. Page scripts are off, but scripts the app runs in its
    /// own content world still work.
    private func settle() async {
        let script = """
        document.documentElement.style.zoom = "\(OfflineScheme.printZoom)";
        await document.fonts.ready;
        await Promise.all(Array.from(document.images, img => img.decode().catch(() => {})));
        return true;
        """
        _ = try? await webView.callAsyncJavaScript(script, contentWorld: .defaultClient)
    }

    // AppKit finishes a modal print operation on its own thread and calls this there.
    @objc nonisolated private func printOperationDidRun(_ op: NSPrintOperation, success: Bool, contextInfo: UnsafeMutableRawPointer?) {
        printDone.resume(success)
    }

    // MARK: WKNavigationDelegate

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
        OfflineScheme.allowsNavigation(to: action.request.url) ? .allow : .cancel
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        loadContinuation?.resume()
        loadContinuation = nil
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: any Error) {
        loadContinuation?.resume(throwing: error)
        loadContinuation = nil
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: any Error) {
        loadContinuation?.resume(throwing: error)
        loadContinuation = nil
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        loadContinuation?.resume(throwing: RenderError.failed("the WebKit content process quit"))
        loadContinuation = nil
    }
}

/// Hands the print result from AppKit's print thread back to the awaiting render.
private final class PrintCompletion: @unchecked Sendable {
    private let lock = NSLock()
    private var continuation: CheckedContinuation<Bool, Never>?

    func set(_ c: CheckedContinuation<Bool, Never>) {
        lock.withLock { continuation = c }
    }

    func resume(_ success: Bool) {
        let c = lock.withLock { () -> CheckedContinuation<Bool, Never>? in
            defer { continuation = nil }
            return continuation
        }
        c?.resume(returning: success)
    }
}

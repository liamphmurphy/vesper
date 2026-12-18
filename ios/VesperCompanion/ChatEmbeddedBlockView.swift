import SwiftUI
import VesperCore
import WebKit

/// Renders `.embedded(kind, source, info, index)` blocks on iOS:
/// - `.svgImage` & `.svgSteps`: drawn natively by VesperCore's mockup renderer (plus step controls & captions)
/// - `.mermaid`: laid out natively by `NativeMermaid` and drawn like an SVG (with source toggle)
/// - `.app`: sandboxed interactive HTML/JS mini-app via `WKWebView` (with Preview/Code toggle & fullscreen),
///   the one block that stays web content
/// - `.math`: display math, typeset natively (`NativeMath`)
struct ChatEmbeddedBlockView: View {
    let kind: EmbeddedBlockKind
    let source: String
    let info: String?
    /// Needed by blocks that load from the API (mockup cards); nil leaves them read-only.
    var client: APIClient? = nil

    @Environment(\.colorScheme) private var colorScheme
    @State private var showCode = false
    @State private var showFullscreen = false
    @State private var browser = SandboxedHTMLView.Coordinator()
    @State private var currentStep = 1

    private var vizPalette: VizPalette {
        colorScheme == .dark ? .dark : .light
    }

    var body: some View {
        switch kind {
        case .svgImage:
            svgImageCard
        case .svgSteps:
            svgStepsCard
        case .mermaid:
            mermaidCard
        case .app:
            interactiveAppCard
        case .math:
            mathCard
        case .mockup:
            ChatMockupReviewCardView(source: source, client: client)
        }
    }

    // MARK: - SVG Image

    private var svgImageCard: some View {
        let title = emSvgTitle(source: source) ?? "Diagram"
        let frame = nativeFrame(source, step: nil)

        return VStack(alignment: .leading, spacing: 8) {
            cardHeader(icon: "sparkles.rectangle.stack", title: title, canExpand: frame != nil)
            if showCode || frame == nil {
                if frame == nil { undrawable }
                codeScroll(source)
            } else if let frame {
                NativeSVGView(document: frame.document, background: svgBackground(source))
                    .frame(minHeight: 160, maxHeight: 360)
                    .clipShape(RoundedRectangle(cornerRadius: 8))
            }
        }
        .padding(10)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        .fullScreenCover(isPresented: $showFullscreen) {
            if let frame { fullscreenSheet(title: title, frame: frame, background: svgBackground(source)) }
        }
    }

    // MARK: - SVG Steps

    private var svgStepsCard: some View {
        let parsed = ChatSVG.parseStepsFence(source)
        let total = max(1, ChatSVG.stepCount(parsed.svg, captions: parsed.captions))
        let clamped = min(max(1, currentStep), total)
        let frame = nativeFrame(parsed.svg, step: clamped)
        let caption = clamped <= parsed.captions.count ? parsed.captions[clamped - 1] : nil
        let title = emSvgTitle(source: parsed.svg) ?? "Step-by-Step Diagram"

        return VStack(alignment: .leading, spacing: 8) {
            cardHeader(icon: "rectangle.stack", title: "\(title) (\(clamped)/\(total))", canExpand: frame != nil)
            if showCode || frame == nil {
                if frame == nil { undrawable }
                codeScroll(source)
            } else if let frame {
                NativeSVGView(document: frame.document, background: svgBackground(parsed.svg))
                    .frame(height: 240)
                    .clipShape(RoundedRectangle(cornerRadius: 8))

                if let caption, !caption.isEmpty {
                    Text(caption)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 4)
                }

                HStack {
                    Button {
                        currentStep = max(1, clamped - 1)
                    } label: {
                        Label("Prev", systemImage: "chevron.left")
                            .font(.caption.weight(.semibold))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(clamped <= 1)

                    Spacer()
                    Text("Step \(clamped) of \(total)")
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.secondary)
                    Spacer()

                    Button {
                        currentStep = min(total, clamped + 1)
                    } label: {
                        Label("Next", systemImage: "chevron.right")
                            .font(.caption.weight(.semibold))
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .disabled(clamped >= total)
                }
            }
        }
        .padding(10)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        .fullScreenCover(isPresented: $showFullscreen) {
            if let frame { fullscreenSheet(title: title, frame: frame, background: svgBackground(parsed.svg)) }
        }
    }

    /// A frame compiled by the native renderer (cached like the Mac's), nil when it can't be drawn.
    private func nativeFrame(_ svg: String, step: Int?) -> ChatSVGFrame? {
        let themed = emSvgIsThemed(source: svg)
        let key = EmbedCacheKey(kind: kind, messageID: "ios", theme: themed ? vizPalette.fingerprint : "plain", source: svg, variant: step.map(String.init) ?? "")
        return ChatSVGNative.frame(key, source: ChatSVGNative.frameSource(svg, palette: vizPalette, themed: themed, step: step))
    }

    /// The palette's surface behind a themed SVG; white behind one that brings its own colours.
    private func svgBackground(_ svg: String) -> Color {
        emSvgIsThemed(source: svg) ? surfaceColor : .white
    }

    /// The palette's surface, which diagrams laid out in the palette (mermaid) sit on.
    private var surfaceColor: Color {
        guard let c = RGBA(hex: vizPalette.surface) else { return .white }
        return Color(.sRGB, red: c.red, green: c.green, blue: c.blue, opacity: c.alpha)
    }

    private var undrawable: some View {
        Text("This SVG couldn\u{2019}t be displayed. Its source is below.")
            .font(.caption)
            .foregroundStyle(.red)
    }

    // MARK: - Mermaid

    private var mermaidCard: some View {
        let frame = mermaidFrame
        return VStack(alignment: .leading, spacing: 8) {
            cardHeader(icon: "point.3.connected.trianglepath.dotted", title: "Mermaid Diagram", canExpand: frame != nil)
            if showCode || frame == nil {
                if frame == nil {
                    Text("This diagram couldn\u{2019}t be drawn. Its source is below.")
                        .font(.caption)
                        .foregroundStyle(.red)
                }
                codeScroll(source)
            } else if let frame {
                NativeSVGView(document: frame.document, background: surfaceColor)
                    .frame(maxHeight: 360)
                    .clipShape(RoundedRectangle(cornerRadius: 8))
            }
        }
        .padding(10)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        .fullScreenCover(isPresented: $showFullscreen) {
            if let frame { fullscreenSheet(title: "Mermaid Diagram", frame: frame, background: surfaceColor) }
        }
    }

    /// The fence laid out natively (cached), nil for a type, syntax or size `NativeMermaid` refuses.
    private var mermaidFrame: ChatSVGFrame? {
        let key = EmbedCacheKey(kind: .mermaid, messageID: "ios", theme: vizPalette.fingerprint, source: source)
        if let hit = ChatSVGNative.documents.value(for: key) { return hit }
        guard let svg = try? NativeMermaid.svg(source, palette: vizPalette) else { return nil }
        return ChatSVGNative.frame(key, source: svg)
    }

    // MARK: - Interactive App

    private var interactiveAppCard: some View {
        VStack(alignment: .leading, spacing: 8) {
            cardHeader(icon: "app.badge", title: "Interactive App", canExpand: true)
            if showCode {
                codeScroll(source)
            } else {
                SandboxedHTMLView(html: source, allowCDN: true, browser: browser, presented: !showFullscreen)
                    .frame(height: 360)
                    .clipShape(RoundedRectangle(cornerRadius: 8))
                    .overlay(
                        RoundedRectangle(cornerRadius: 8)
                            .stroke(Color.secondary.opacity(0.2), lineWidth: 1)
                    )
            }
        }
        .padding(10)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        .fullScreenCover(isPresented: $showFullscreen) {
            fullscreenSheet(title: "Interactive App", html: source, allowCDN: true)
        }
    }

    // MARK: - Display Math

    private var mathCard: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Label("Math", systemImage: "function")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                Spacer()
                Button {
                    UIPasteboard.general.string = source
                } label: {
                    Image(systemName: "doc.on.doc")
                        .font(.caption)
                }
                .buttonStyle(.plain)
                .foregroundStyle(.secondary)
            }
            ScrollView(.horizontal, showsIndicators: false) {
                if let math = renderedMath {
                    NativeMathView(embed: math)
                        .padding(.vertical, 6)
                        .accessibilityLabel(source)
                } else {
                    Text(source.trimmingCharacters(in: .whitespacesAndNewlines))
                        .font(.system(.callout, design: .serif))
                        .textSelection(.enabled)
                        .padding(.vertical, 6)
                }
            }
        }
        .padding(10)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }

    /// Display math typeset natively in the text colour, cached; nil for TeX that doesn't parse.
    private var renderedMath: RenderedEmbed? {
        let request = MathRenderRequest(tex: source, display: true, color: colorScheme == .dark ? VizPalette.dark.ink : VizPalette.light.ink,
                                        fontSize: UIFont.preferredFont(forTextStyle: .callout).pointSize)
        let key = request.cacheKey(messageID: "ios")
        if let hit = EmbedRenderCache.shared.value(for: key) { return hit }
        guard let drawn = NativeMath.render(request) else { return nil }
        EmbedRenderCache.shared.insert(drawn, for: key, cost: drawn.pdf.count)
        return drawn
    }

    // MARK: - Chrome Helpers

    private func cardHeader(icon: String, title: String, canExpand: Bool) -> some View {
        HStack(spacing: 6) {
            Image(systemName: icon)
                .font(.caption)
                .foregroundStyle(.secondary)
            Text(title)
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
                .lineLimit(1)
            Spacer()
            Button(showCode ? "Preview" : "Source") {
                showCode.toggle()
            }
            .font(.caption2.weight(.semibold))
            .buttonStyle(.bordered)
            .controlSize(.mini)

            ChatCardControls(canExpand: canExpand && !showCode, fullscreen: $showFullscreen, title: title, source: source)
        }
    }

    private func codeScroll(_ code: String) -> some View {
        ScrollView([.horizontal, .vertical]) {
            Text(code)
                .font(.caption.monospaced())
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(8)
        }
        .frame(maxHeight: 240)
        .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
    }

    private func fullscreenSheet(title: String, frame: ChatSVGFrame, background: Color) -> some View {
        NavigationStack {
            NativeSVGView(document: frame.document, background: background)
                .padding(8)
                .ignoresSafeArea(edges: .bottom)
                .navigationTitle(title)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Exit fullscreen") { showFullscreen = false }
                    }
                }
        }
    }

    private func fullscreenSheet(title: String, html: String, allowCDN: Bool = false) -> some View {
        NavigationStack {
            SandboxedHTMLView(html: html, allowCDN: allowCDN, browser: browser)
                .ignoresSafeArea(edges: .bottom)
                .navigationTitle(title)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Exit fullscreen") { showFullscreen = false }
                    }
                }
        }
    }
}

// MARK: - Native drawing

/// A compiled SVG drawn by VesperCore's mockup renderer, scaled to fit and redrawn at every size.
struct NativeSVGView: View {
    let document: MockupSVGDocument
    let background: Color

    var body: some View {
        let size = document.intrinsicSize
        Canvas { context, canvasSize in
            context.withCGContext { cg in
                MockupSVGRenderer.draw(document, in: cg, rect: CGRect(origin: .zero, size: canvasSize))
            }
        }
        .aspectRatio(size.width / max(size.height, 1), contentMode: .fit)
        .frame(maxWidth: size.width)
        .background(background)
        .frame(maxWidth: .infinity)
    }
}

/// Typeset math (a one-page vector PDF from `NativeMath`) at its own size.
private struct NativeMathView: View {
    let embed: RenderedEmbed

    var body: some View {
        Canvas { context, size in
            guard let provider = CGDataProvider(data: embed.pdf as CFData),
                  let page = CGPDFDocument(provider)?.page(at: 1) else { return }
            context.withCGContext { cg in
                // PDF space is y-up; the canvas is y-down.
                cg.translateBy(x: 0, y: size.height)
                cg.scaleBy(x: 1, y: -1)
                cg.drawPDFPage(page)
            }
        }
        .frame(width: embed.width, height: embed.height)
    }
}

struct ChatCardControls: View {
    let canExpand: Bool
    @Binding var fullscreen: Bool
    let title: String
    var source: String?

    var body: some View {
        if canExpand {
            Button { fullscreen = true } label: {
                Image(systemName: "arrow.up.left.and.arrow.down.right")
                    .frame(minWidth: 36, minHeight: 44)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Fullscreen")
        }
        Menu {
            Button("Copy title") { UIPasteboard.general.string = title }
            if let source {
                Button("Copy source") { UIPasteboard.general.string = source }
            }
        } label: {
            Image(systemName: "ellipsis").frame(minWidth: 36, minHeight: 44)
        }
        .accessibilityLabel("More actions")
    }
}

// MARK: - Sandboxed WKWebView for iOS

/// Compiles and caches the WebKit content rule lists for `SandboxedHTMLView` so every app view
/// attaches its network blocker before `loadHTMLString` runs.
@MainActor
private enum SandboxedHTMLContentRules {
    private static var cdnRuleList: WKContentRuleList?
    private static var cdnTask: Task<WKContentRuleList?, Never>?
    private static var offlineRuleList: WKContentRuleList?
    private static var offlineTask: Task<WKContentRuleList?, Never>?

    private static let offlineRulesJSON: String = {
        let rules: [[String: Any]] = [
            ["trigger": ["url-filter": ".*"], "action": ["type": "block"]],
            ["trigger": ["url-filter": "^data:"], "action": ["type": "ignore-previous-rules"]],
            ["trigger": ["url-filter": "^blob:"], "action": ["type": "ignore-previous-rules"]],
            ["trigger": ["url-filter": "^about:"], "action": ["type": "ignore-previous-rules"]],
        ]
        let data = (try? JSONSerialization.data(withJSONObject: rules, options: [.sortedKeys])) ?? Data("[]".utf8)
        return String(decoding: data, as: UTF8.self)
    }()

    static func rules(allowCDN: Bool) async -> WKContentRuleList? {
        if allowCDN {
            if let cdnRuleList { return cdnRuleList }
            let task = cdnTask ?? Task { @MainActor in
                try? await WKContentRuleListStore.default().compileContentRuleList(
                    forIdentifier: "vesper-chat-app-sandbox",
                    encodedContentRuleList: ChatApp.contentRuleList
                )
            }
            cdnTask = task
            cdnRuleList = await task.value
            if cdnRuleList == nil { cdnTask = nil }
            return cdnRuleList
        } else {
            if let offlineRuleList { return offlineRuleList }
            let task = offlineTask ?? Task { @MainActor in
                try? await WKContentRuleListStore.default().compileContentRuleList(
                    forIdentifier: "vesper-chat-app-sandbox-offline",
                    encodedContentRuleList: offlineRulesJSON
                )
            }
            offlineTask = task
            offlineRuleList = await task.value
            if offlineRuleList == nil { offlineTask = nil }
            return offlineRuleList
        }
    }
}

/// Sandboxed `WKWebView` for ` ```app ` embeds on iOS, matching macOS `AppEmbedView`:
/// non-persistent data store, `ChatApp.csp` (or stricter offline CSP when `allowCDN == false`),
/// compiled `WKContentRuleList` attached before `loadHTMLString`, navigation restricted to the
/// shell's own initial `about:blank` document load, and popups/dialogs/media capture disabled.
private struct SandboxedHTMLView: UIViewRepresentable {
    let html: String
    var allowCDN: Bool = false
    let browser: Coordinator
    var presented = true

    private static let offlineCSP = [
        "default-src 'none'",
        "script-src 'unsafe-inline' 'unsafe-eval'",
        "style-src 'unsafe-inline'",
        "font-src data:",
        "img-src data: blob:",
        "media-src data: blob:",
        "connect-src 'none'",
        "form-action 'none'",
        "base-uri 'none'",
    ].joined(separator: "; ")

    private static let offlineBaseStyle = "<style>:root{color-scheme:light}html,body{margin:0;background:#fff;color:#111}body{padding:12px;font:14px/1.45 system-ui,-apple-system,sans-serif}</style>"

    private static func document(for source: String, allowCDN: Bool) -> String {
        if allowCDN {
            return emAppDocument(source: source)
        }
        let body = source.replacingOccurrences(of: "^\\s*<!doctype[^>]*>", with: "", options: [.regularExpression, .caseInsensitive])
        let escapedCSP = offlineCSP
            .replacingOccurrences(of: "&", with: "&amp;")
            .replacingOccurrences(of: "\"", with: "&quot;")
        return "<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"\(escapedCSP)\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\(offlineBaseStyle)\(body)"
    }

    func makeCoordinator() -> Coordinator { browser }

    // Each presentation owns its container. Move the same sandboxed browser
    // between them so scripts, inputs and scroll position survive resizing.
    func makeUIView(context: Context) -> UIView { UIView() }

    private func makeBrowser(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.defaultWebpagePreferences.allowsContentJavaScript = true
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        config.mediaTypesRequiringUserActionForPlayback = .all
        let view = WKWebView(frame: .zero, configuration: config)
        view.navigationDelegate = context.coordinator
        view.uiDelegate = context.coordinator
        view.allowsBackForwardNavigationGestures = false
        view.isInspectable = false
        view.isOpaque = false
        view.backgroundColor = .clear
        view.scrollView.backgroundColor = .clear
        return view
    }

    func updateUIView(_ container: UIView, context: Context) {
        guard presented else { return }
        let coordinator = context.coordinator
        let uiView = coordinator.webViewInstance ?? makeBrowser(context: context)
        coordinator.webViewInstance = uiView
        if uiView.superview !== container {
            uiView.removeFromSuperview()
            uiView.frame = container.bounds
            uiView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            container.addSubview(uiView)
        }
        guard coordinator.lastHTML != html || coordinator.lastAllowCDN != allowCDN else { return }
        coordinator.lastHTML = html
        coordinator.lastAllowCDN = allowCDN
        coordinator.loadTask?.cancel()

        let expectedHTML = html
        let expectedAllowCDN = allowCDN
        let wrappedDocument = Self.document(for: expectedHTML, allowCDN: expectedAllowCDN)

        coordinator.loadTask = Task { @MainActor [weak uiView, weak coordinator] in
            // Fail closed: never load untrusted HTML if the network-blocking rule list failed to compile.
            guard let rules = await SandboxedHTMLContentRules.rules(allowCDN: expectedAllowCDN) else { return }
            guard !Task.isCancelled,
                  let uiView,
                  let coordinator,
                  coordinator.lastHTML == expectedHTML,
                  coordinator.lastAllowCDN == expectedAllowCDN else { return }

            if coordinator.installedRuleMode != expectedAllowCDN {
                let controller = uiView.configuration.userContentController
                controller.removeAllContentRuleLists()
                controller.add(rules)
                coordinator.installedRuleMode = expectedAllowCDN
            }

            coordinator.allowNextInitialLoad = true
            uiView.loadHTMLString(wrappedDocument, baseURL: nil)
        }
    }

    static func dismantleUIView(_ container: UIView, coordinator: Coordinator) {
        if coordinator.webViewInstance?.superview === container {
            coordinator.webViewInstance?.removeFromSuperview()
        }
    }

    @MainActor
    final class Coordinator: NSObject, WKNavigationDelegate, WKUIDelegate {
        var webViewInstance: WKWebView?
        var lastHTML: String?
        var lastAllowCDN: Bool?
        var installedRuleMode: Bool?
        var allowNextInitialLoad = false
        var loadTask: Task<Void, Never>?

        func webView(_ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction) async -> WKNavigationActionPolicy {
            guard navigationAction.navigationType == .other,
                  allowNextInitialLoad,
                  ChatApp.allowsNavigation(
                      to: navigationAction.request.url,
                      isMainFrame: navigationAction.targetFrame?.isMainFrame == true,
                      isUserInitiatedLink: false
                  ) else {
                return .cancel
            }
            allowNextInitialLoad = false
            return .allow
        }

        // No window.open, dialogs, or media capture: mirrors macOS AppEmbedView and the web iframe sandbox.
        func webView(
            _ webView: WKWebView,
            createWebViewWith configuration: WKWebViewConfiguration,
            for navigationAction: WKNavigationAction,
            windowFeatures: WKWindowFeatures
        ) -> WKWebView? { nil }

        func webView(
            _ webView: WKWebView,
            runJavaScriptAlertPanelWithMessage message: String,
            initiatedByFrame frame: WKFrameInfo
        ) async {}

        func webView(
            _ webView: WKWebView,
            runJavaScriptConfirmPanelWithMessage message: String,
            initiatedByFrame frame: WKFrameInfo
        ) async -> Bool { false }

        func webView(
            _ webView: WKWebView,
            runJavaScriptTextInputPanelWithPrompt prompt: String,
            defaultText: String?,
            initiatedByFrame frame: WKFrameInfo
        ) async -> String? { nil }

        func webView(
            _ webView: WKWebView,
            decideMediaCapturePermissionsFor origin: WKSecurityOrigin,
            initiatedBy frame: WKFrameInfo,
            type: WKMediaCaptureType
        ) async -> WKPermissionDecision { .deny }
    }
}

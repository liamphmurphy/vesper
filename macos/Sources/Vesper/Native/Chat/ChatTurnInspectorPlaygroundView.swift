import SwiftUI
import VesperCore
import WebKit

/// Embedded Playground (`Preview | Logs`) surface inside the Chat Live Turn Workbench (`Visual` tab).
/// Replaces the retired standalone `chat.playground` inspector panel tab.
struct ChatTurnInspectorPlaygroundView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let onOpenPlayground: (URL) -> Void

    @State private var tab: PlaygroundPanelTab = .preview
    @State private var acting = false
    @State private var reloadToken = 0

    enum PlaygroundPanelTab: String, CaseIterable {
        case preview = "Preview"
        case logs = "Logs"
    }

    private var stateRequest: APIRequest<API.ChatPlaygroundState> {
        API.getChatPlayground(id: chatId)
    }

    var body: some View {
        let p = theme.palette
        let state = context.store.entry(stateRequest).data
        let pg = state?.playground
        let port = pg?.port?.value
        let previewURL: URL? = port.flatMap { URL(string: "http://127.0.0.1:\($0)/") }

        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Picker("", selection: $tab) {
                    ForEach(PlaygroundPanelTab.allCases, id: \.self) { t in
                        Text(t.rawValue).tag(t)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(width: 150)

                if let pg {
                    Text(pg.state.rawValue)
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(pg.state == .running ? p.accent : p.secondaryText)
                }

                Spacer(minLength: 0)

                if let previewURL {
                    Button {
                        reloadToken += 1
                    } label: {
                        Image(systemName: "arrow.clockwise")
                    }
                    .buttonStyle(.vesper())
                    .help("Reload preview")

                    Button {
                        onOpenPlayground(previewURL)
                    } label: {
                        Image(systemName: "arrow.up.right.square")
                    }
                    .buttonStyle(.vesper())
                    .help("Open in tab")
                }

                if let pg, pg.state == .running || pg.state == .starting {
                    Button("Stop") {
                        runAction(.stop)
                    }
                    .buttonStyle(.vesper())
                    .disabled(acting)
                } else if pg != nil || state?.savedSpec == true {
                    Button("Restart") {
                        runAction(API.ChatPlaygroundActionAction(rawValue: "restart"))
                    }
                    .buttonStyle(.vesper())
                    .disabled(acting)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)

            Divider().overlay(p.border)

            if tab == .preview {
                if let previewURL, pg?.state == .running {
                    PlaygroundPreviewWebView(url: previewURL, reloadToken: reloadToken)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    VStack(spacing: 8) {
                        if pg?.state == .starting {
                            ProgressView()
                            Text(pg?.step.isEmpty == false ? pg!.step : "Starting playground…")
                                .font(.system(size: theme.pointSize(.small)))
                                .foregroundStyle(p.secondaryText)
                        } else if let err = pg?.error?.value, !err.isEmpty {
                            Text(err)
                                .font(.system(size: theme.pointSize(.small)))
                                .foregroundStyle(Color.red)
                                .multilineTextAlignment(.center)
                                .padding(.horizontal, 16)
                        } else {
                            Text("Playground is not running.")
                                .font(.system(size: theme.pointSize(.small)))
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            } else {
                ScrollView {
                    Text(pg?.errorLog.isEmpty == false ? pg!.errorLog : "No playground logs yet.")
                        .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                        .foregroundStyle(p.text)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(12)
                }
            }
        }
        .task(id: chatId) {
            context.store.observe(stateRequest)
            context.store.load(stateRequest)
        }
        .onDisappear {
            context.store.stopObserving(stateRequest.key)
        }
    }

    private func runAction(_ action: API.ChatPlaygroundActionAction) {
        acting = true
        Task {
            defer { acting = false }
            do {
                _ = try await context.store.mutate(API.chatPlaygroundAction(id: chatId, action: action))
            } catch {
                vlog("workbench-playground: action \(action.rawValue) failed: \(error)")
                context.showToast(ToastItemModel(
                    id: "playground.action.err",
                    title: "Playground action failed",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                ))
            }
            _ = await context.store.refetch(stateRequest)
        }
    }
}

private struct PlaygroundPreviewWebView: NSViewRepresentable {
    let url: URL
    let reloadToken: Int

    final class Coordinator {
        var lastURL: URL?
        var lastReloadToken = 0
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> WKWebView {
        let webView = WebViewFactory.makePlaygroundWebView()
        context.coordinator.lastURL = url
        context.coordinator.lastReloadToken = reloadToken
        webView.load(URLRequest(url: url))
        return webView
    }

    func updateNSView(_ webView: WKWebView, context: Context) {
        if context.coordinator.lastURL != url || context.coordinator.lastReloadToken != reloadToken {
            context.coordinator.lastURL = url
            context.coordinator.lastReloadToken = reloadToken
            webView.load(URLRequest(url: url))
        }
    }
}

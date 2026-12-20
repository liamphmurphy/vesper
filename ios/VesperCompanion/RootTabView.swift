import SwiftUI
import VesperCore

struct RootTabView: View {
    let connection: CompanionConnectionManager
    @Bindable var router: AppRouter

    @State private var needsYouBadge = 0

    var body: some View {
        VStack(spacing: 0) {
            ConnectionStatusBanner(connection: connection)

            TabView(selection: $router.tab) {
                Tab("Chats", systemImage: "bubble.left.and.bubble.right", value: AppTab.chats) {
                    ChatListView(connection: connection)
                }

                Tab("Needs You", systemImage: "tray", value: AppTab.needsYou) {
                    NeedsYouView(connection: connection, badgeCount: $needsYouBadge)
                }
                .badge(needsYouBadge)

                Tab("Knowledge", systemImage: "books.vertical", value: AppTab.knowledge) {
                    KnowledgeHomeView(connection: connection)
                }

                Tab("Activity", systemImage: "waveform.path.ecg", value: AppTab.activity) {
                    ActivityView(connection: connection)
                }

                Tab("More", systemImage: "ellipsis.circle", value: AppTab.more) {
                    MoreView(connection: connection)
                }
            }
        }
        .sheet(item: $router.wispDraftRequest) { request in
            WispDraftView(connection: connection, request: request)
        }
        .sheet(item: $router.captureRequest) { request in
            QuickCaptureView(connection: connection, initialText: request.text)
        }
        .sheet(item: $router.voiceTriageRequest) { _ in
            QuickTalkTriageView(connection: connection)
        }
        .newChatRequestHandling(router: router, connection: connection)
        .alert(
            "Link Not Opened",
            isPresented: Binding(
                get: { router.rejectedLinkMessage != nil },
                set: { if !$0 { router.rejectedLinkMessage = nil } }
            )
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(router.rejectedLinkMessage ?? "")
        }
    }
}

private struct ConnectionStatusBanner: View {
    let connection: CompanionConnectionManager

    var body: some View {
        switch CompanionConnectionBannerLogic.banner(for: connection.state, hostName: connection.pairedHost?.hostName) {
        case .hidden:
            EmptyView()
        case .connecting(let hostName):
            HStack(spacing: 8) {
                ProgressView()
                    .controlSize(.small)
                Text("Connecting to \(hostName)…")
                    .font(.caption.weight(.medium))
                Spacer()
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 6)
            .background(Color.orange.opacity(0.15))
        case .unreachable(let msg):
            HStack(spacing: 8) {
                Image(systemName: "moon.zzz.fill")
                    .foregroundStyle(.orange)
                Text(msg)
                    .font(.caption)
                    .lineLimit(2)
                Spacer()
                Button("Retry") {
                    Task { await connection.reconnect() }
                }
                .font(.caption.weight(.semibold))
                .buttonStyle(.bordered)
                .controlSize(.mini)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .background(Color.red.opacity(0.14))
        }
    }
}

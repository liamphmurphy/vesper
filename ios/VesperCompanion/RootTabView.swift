import SwiftUI
import VesperCore

struct RootTabView: View {
    let connection: CompanionConnectionManager
    @Bindable var router: AppRouter

    /// Home's Needs You list and the tab badge read one store, kept fresh while the list is closed.
    @State private var needsYou: NeedsYouStore

    init(connection: CompanionConnectionManager, router: AppRouter) {
        self.connection = connection
        self.router = router
        self._needsYou = State(initialValue: NeedsYouStore(connection: connection))
    }

    var body: some View {
        VStack(spacing: 0) {
            ConnectionStatusBanner(connection: connection)

            TabView(selection: $router.tab) {
                Tab("Home", systemImage: "house", value: AppTab.home) {
                    HomeView(connection: connection, router: router, needsYou: needsYou)
                }
                .badge(needsYou.total)

                Tab("Chats", systemImage: "bubble.left.and.bubble.right", value: AppTab.chats) {
                    ChatListView(connection: connection)
                }

                Tab("Spaces", systemImage: "square.stack.3d.up", value: AppTab.spaces) {
                    NavigationStack(path: $router.spacesPath) {
                        SpacesView(connection: connection)
                            .moreRouteDestinations(connection: connection)
                    }
                }

                Tab("Knowledge", systemImage: "books.vertical", value: AppTab.knowledge) {
                    KnowledgeHomeView(connection: connection)
                }

                Tab("Library", systemImage: "photo.on.rectangle.angled", value: AppTab.library) {
                    NavigationStack {
                        LibraryView(connection: connection)
                    }
                }
            }
            // iPad shows the desktop's sidebar; iPhone keeps the bottom tab bar.
            .tabViewStyle(.sidebarAdaptable)
        }
        .tint(Dusk.accent)
        // Text and its .secondary/.tertiary levels derive from the Dusk ink, not the system label.
        .foregroundStyle(Dusk.text)
        .background(Dusk.bg.ignoresSafeArea())
        .task(id: connection.state) { await needsYou.load() }
        .onChange(of: connection.eventVersion) { _, _ in needsYou.scheduleRefresh() }
        .sheet(isPresented: Binding(
            get: { router.moreSheetPath != nil },
            set: { if !$0 { router.moreSheetPath = nil } }
        )) {
            MoreView(connection: connection, path: Binding(
                get: { router.moreSheetPath ?? [] },
                set: { router.moreSheetPath = $0 }
            ))
            .presentationDragIndicator(.visible)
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
            .background(Dusk.caution)
        case .unreachable(let msg):
            HStack(spacing: 8) {
                Image(systemName: "moon.zzz.fill")
                    .foregroundStyle(Dusk.human)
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
            .background(Dusk.negative)
        }
    }
}

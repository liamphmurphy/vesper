import SwiftUI
import VesperCore

/// Debug-only screens with sample data, for checking the companion's look without a paired
/// server: launch with `-VesperDesignPreview home|chat|art|sky` (simctl launch arguments). Release
/// builds compile none of the screens, and `launchView` is always nil there.
enum DesignPreview: String {
    case home, chat, art, sky

    @MainActor static var launchView: AnyView? {
        #if DEBUG
        requested.map { AnyView($0.root) }
        #else
        nil
        #endif
    }
}

#if DEBUG
extension DesignPreview {

    static var requested: DesignPreview? {
        let args = ProcessInfo.processInfo.arguments
        guard let i = args.firstIndex(of: "-VesperDesignPreview"), i + 1 < args.count else { return nil }
        return DesignPreview(rawValue: args[i + 1])
    }

    @MainActor @ViewBuilder
    var root: some View {
        switch self {
        case .home:
            RootTabView(connection: CompanionServices.connection, router: AppRouter.shared)
        case .chat:
            NavigationStack { DesignPreviewChat() }
        case .art:
            DesignPreviewArt()
        case .sky:
            DesignPreviewSky()
        }
    }
}

private enum Sample {
    static func message(_ id: String, role: String, seq: Int, body: String) -> API.ChatMessage {
        let json: [String: Any] = [
            "id": id, "role": role, "seq": seq, "body_md": body, "created_at": "2026-12-25T18:00:00Z",
            "persona": ["id": "p1", "name": "Judy", "color": "#b3a5ff"],
        ]
        let data = try! JSONSerialization.data(withJSONObject: json)
        return try! JSONDecoder().decode(API.ChatMessage.self, from: data)
    }

    static func event(_ seq: Int, _ type: String, _ payload: [String: Any]) -> API.RunEvent {
        let json: [String: Any] = ["seq": seq, "type": type, "at": "2026-12-25T18:00:0\(seq)Z", "payload": payload]
        let data = try! JSONSerialization.data(withJSONObject: json)
        return try! JSONDecoder().decode(API.RunEvent.self, from: data)
    }
}

private struct DesignPreviewChat: View {
    @State private var draft = ""

    private let messages = [
        Sample.message("m1", role: "user", seq: 1, body: "Why does the phone still draw the old dioramas?"),
        Sample.message("m2", role: "assistant", seq: 2, body: """
        The artwork lived inside GPUI, so the iPhone kept the **pre-GPUI** scenes. Now both read one catalog:

        - `vesper-client-scenes` parses the art once
        - GPUI rasterizes its SVG
        - iOS paints the same draw commands
        """),
        Sample.message("m3", role: "user", seq: 3, body: "Nice. Check the sky too?"),
    ]

    private let events = [
        Sample.event(1, "tool_call", ["tool": "Read", "id": "c1", "input": ["file_path": "rust/vesper-gpui/src/shell/hub/home/sky.rs"]]),
        Sample.event(2, "tool_result", ["id": "c1"]),
        Sample.event(3, "tool_call", ["tool": "Grep", "id": "c2", "input": ["pattern": "sc_sky_scene"]]),
    ]

    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    ForEach(messages, id: \.id) { msg in
                        MessageRowView(
                            chatId: "c",
                            message: msg,
                            parsed: ChatTranscriptLogic.parseMessage(msg.bodyMd, extractSources: msg.role != .user),
                            nextMessageBody: nil,
                            isRunning: true,
                            isReadingAloud: false,
                            client: nil,
                            onSendReply: { _ in },
                            onCopy: { _ in },
                            onQuote: { _ in },
                            onToggleBookmark: { _ in },
                            onToggleReadAloud: { _, _ in }
                        )
                    }
                    ChatLiveActivityCardView(
                        speakerName: "Judy",
                        events: events,
                        since: "2026-12-25T18:00:00Z",
                        awaitingApproval: false,
                        onStop: {}
                    )
                    ChatLiveActivityCardView(
                        speakerName: "Judy",
                        events: Array(events.prefix(2)),
                        since: "2026-12-25T18:00:00Z",
                        awaitingApproval: false,
                        onStop: {},
                        isDraftingProse: true,
                        hasVisibleText: true
                    )
                }
                .padding(16)
            }
            ChatComposerView(
                connection: CompanionServices.connection,
                chatId: "c",
                session: nil,
                personas: [],
                draft: $draft,
                stopping: false,
                onOutcome: { _ in },
                onError: { _ in },
                onStop: {},
                onSetSpeaker: { _ in },
                onManageParticipants: {}
            )
        }
        .duskScreen()
        .navigationTitle("Shared artwork")
        .navigationBarTitleDisplayMode(.inline)
        .tint(Dusk.accent)
        .foregroundStyle(Dusk.text)
    }
}

private struct DesignPreviewArt: View {
    private let kinds: [ActivitySceneKind] = [
        .writingReply, .readingCode, .searchingCode, .writingCode, .tests, .build,
        .terminal, .commit, .pullRequest, .web, .wiki, .memory, .image, .design,
    ]

    var body: some View {
        ScrollView {
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 150), spacing: 12)], spacing: 12) {
                ForEach(kinds, id: \.self) { kind in
                    VStack(alignment: .leading, spacing: 6) {
                        ArtworkStage(kind: kind)
                            .padding(8)
                            .background(Dusk.sunken, in: RoundedRectangle(cornerRadius: 10))
                        Text(kind.rawValue)
                            .font(.caption.monospaced())
                            .foregroundStyle(Dusk.muted)
                    }
                    .padding(10)
                    .duskCard()
                }
            }
            .padding(16)
        }
        .duskScreen()
    }
}

private struct DesignPreviewSky: View {
    var body: some View {
        VStack(spacing: 0) {
            ForEach([7, 13, 19, 23], id: \.self) { hour in
                HomeSkyView(hour: hour)
                    .frame(height: 150)
                    .overlay(alignment: .bottomLeading) {
                        Text(HomeView.greeting(hour: hour))
                            .font(.title2.weight(.semibold))
                            .foregroundStyle(Dusk.text)
                            .padding(16)
                    }
            }
        }
        .ignoresSafeArea()
        .background(Dusk.bg)
    }
}
#endif

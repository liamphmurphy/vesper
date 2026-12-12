import SwiftUI
import VesperCore

// MARK: - Thread On a Message

/// A side thread anchored on one message: ask about it without the main conversation seeing
/// (desktop `ChatThreadInspectorView`). The first question starts the aside; later ones reply in it.
struct ChatAsideThreadSheet: View {
    let connection: CompanionConnectionManager
    let chatId: String
    let messageId: String

    @Environment(\.dismiss) private var dismiss
    @State private var draft = ""
    @State private var sending = false
    @State private var errorMessage: String?
    @State private var watchedKeys: [QueryKey] = []
    @State private var forkTarget: API.ChatMessage?

    var body: some View {
        let store = connection.queryStore
        let parent = store.entry(CompanionChatQueries.messages(chatId)).data?.messages.first(where: { $0.id == messageId })
        let host = store.entry(CompanionChatQueries.chat(chatId)).data
        let asides = store.entry(CompanionChatQueries.asides(chatId)).data?.asides ?? []
        let thread = CompanionChatActionsLogic.thread(for: messageId, asides: asides)
        let threadSession = thread.flatMap { store.entry(CompanionChatQueries.chat($0.id)).data } ?? thread
        let threadMessages = (thread.flatMap { store.entry(CompanionChatQueries.threadMessages($0.id)).data?.messages } ?? [])
            .filter { $0.role != .system }
        let running = threadSession?.state == .running
        let forkAt = CompanionChatActionsLogic.asideForkMessage(threadMessages, running: running)
        let personaName = threadSession?.speaker?.name ?? threadSession?.persona?.name
            ?? host?.speaker?.name ?? host?.persona?.name ?? "Assistant"

        NavigationStack {
            VStack(spacing: 0) {
                ScrollView {
                    VStack(alignment: .leading, spacing: 14) {
                        VStack(alignment: .leading, spacing: 6) {
                            Text(parent?.role == .user ? "You" : (parent?.persona?.name ?? "Message"))
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(.secondary)
                            Text(parent.map { Self.excerpt($0.bodyMd) } ?? "This message isn’t loaded.")
                                .font(.callout)
                                .foregroundStyle(.secondary)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .padding(10)
                        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))

                        if thread == nil {
                            Text("Ask about this message. The main conversation won’t see this thread.")
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                                .multilineTextAlignment(.center)
                                .frame(maxWidth: .infinity)
                        } else {
                            ForEach(threadMessages, id: \.id) { msg in
                                if msg.role == .user {
                                    HStack {
                                        Spacer(minLength: 40)
                                        Text(msg.bodyMd)
                                            .padding(.horizontal, 12)
                                            .padding(.vertical, 8)
                                            .foregroundStyle(.white)
                                            .background(Color.accentColor, in: RoundedRectangle(cornerRadius: 14))
                                    }
                                } else {
                                    VStack(alignment: .leading, spacing: 4) {
                                        Text(personaName)
                                            .font(.caption.weight(.semibold))
                                            .foregroundStyle(.secondary)
                                        ChatRichMarkdownView(markdown: msg.bodyMd)
                                    }
                                }
                            }
                            if running {
                                HStack(spacing: 8) {
                                    ProgressView()
                                    Text("\(personaName) is answering…")
                                        .font(.footnote)
                                        .foregroundStyle(.secondary)
                                }
                            }
                            if let forkAt {
                                Button {
                                    forkTarget = forkAt
                                } label: {
                                    Label("Fork into New Chat", systemImage: "arrow.triangle.branch")
                                }
                                .font(.caption)
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                        }
                    }
                    .padding(14)
                }

                VStack(alignment: .leading, spacing: 6) {
                    if let errorMessage {
                        Text(errorMessage)
                            .font(.caption)
                            .foregroundStyle(.red)
                    }
                    HStack(alignment: .bottom, spacing: 8) {
                        TextField(
                            thread == nil ? "Ask about this message…" : (running ? "Wait for the answer…" : "Reply in thread…"),
                            text: $draft,
                            axis: .vertical
                        )
                        .lineLimit(1...5)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 8)
                        .background(.secondary.opacity(0.12), in: RoundedRectangle(cornerRadius: 18))
                        .disabled(sending || running)

                        Button {
                            Task { await submit(threadId: thread?.id) }
                        } label: {
                            Image(systemName: "arrow.up.circle.fill")
                                .font(.system(size: 30))
                        }
                        .disabled(!canSend(running: running))
                        .accessibilityLabel("Send in thread")
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(.bar)
            }
            .navigationTitle("Thread")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .task(id: thread?.id) { watch(threadId: thread?.id) }
            // Refetch the thread's messages as it moves on, also without the live event stream.
            .onChange(of: "\(threadSession?.state.rawValue ?? ""):\(threadSession?.messageCount ?? 0)") { _, _ in
                guard let id = thread?.id else { return }
                Task { _ = await store.refetch(CompanionChatQueries.threadMessages(id)) }
            }
            .onDisappear { unwatch() }
            .sheet(isPresented: Binding(
                get: { forkTarget != nil },
                set: { if !$0 { forkTarget = nil } }
            )) {
                if let forkTarget, let thread {
                    ChatForkSheet(
                        connection: connection,
                        chatId: thread.id,
                        session: host,
                        message: forkTarget,
                        asideTitle: thread.title
                    ) { created in
                        dismiss()
                        ChatForkSheet.open(created)
                    }
                }
            }
        }
    }

    private static func excerpt(_ text: String) -> String {
        guard text.count > 280 else { return text }
        return String(text.prefix(280)).trimmingCharacters(in: .whitespacesAndNewlines) + "…"
    }

    private func canSend(running: Bool) -> Bool {
        !sending && !running && !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    private func watch(threadId: String?) {
        unwatch()
        let store = connection.queryStore
        func observe<T: Sendable>(_ request: APIRequest<T>) {
            store.observe(request)
            store.load(request)
            watchedKeys.append(request.key)
        }
        observe(CompanionChatQueries.asides(chatId))
        if let threadId {
            observe(CompanionChatQueries.chat(threadId))
            observe(CompanionChatQueries.threadMessages(threadId))
        }
    }

    private func unwatch() {
        for key in watchedKeys { connection.queryStore.stopObserving(key) }
        watchedKeys = []
    }

    private func submit(threadId: String?) async {
        let body = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty, let client = connection.apiClient else {
            if connection.apiClient == nil { errorMessage = APIError.unreachable.userMessage }
            return
        }
        let store = connection.queryStore
        draft = ""
        errorMessage = nil
        sending = true
        defer { sending = false }
        do {
            if let threadId {
                _ = try await client.send(API.postChatMessage(id: threadId, body: API.NewChatMessage(body: body)))
                _ = await store.refetch(CompanionChatQueries.threadMessages(threadId))
                _ = await store.refetch(CompanionChatQueries.chat(threadId))
            } else {
                let created = try await client.send(API.startChatAside(
                    id: chatId,
                    body: API.ChatAsideStart(anchorMessageId: messageId, body: body)
                ))
                _ = await store.refetch(CompanionChatQueries.asides(chatId))
                store.load(CompanionChatQueries.threadMessages(created.id))
            }
        } catch {
            draft = body
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

// MARK: - Asides Asked During a Reply

/// The asides asked while a reply ran: live under the working card, or folded into one chip under
/// the finished reply since they never became part of the conversation (desktop `ChatAsidesView`).
struct ChatAsideCardsView: View {
    let connection: CompanionConnectionManager
    let parentChatId: String
    let asides: [API.ChatSession]
    let live: Bool
    var speakerName: String = "the persona"

    @State private var open = false

    var body: some View {
        if live {
            rail
        } else {
            VStack(alignment: .leading, spacing: 8) {
                Button {
                    withAnimation(.easeInOut(duration: 0.2)) { open.toggle() }
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "arrow.triangle.branch")
                        Text("\(ChatAsideLogic.countLabel(asides.count)) · not in \(speakerName)’s context")
                        Image(systemName: "chevron.down")
                            .rotationEffect(.degrees(open ? 180 : 0))
                    }
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .overlay(Capsule().stroke(Color.secondary.opacity(0.3)))
                }
                .buttonStyle(.plain)
                .accessibilityValue(open ? "Expanded" : "Collapsed")

                if open { rail }
            }
        }
    }

    private var rail: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(asides, id: \.id) { aside in
                ChatAsideCard(connection: connection, parentChatId: parentChatId, aside: aside, live: live)
            }
        }
        .padding(.leading, 12)
        .overlay(alignment: .leading) {
            Rectangle()
                .fill(Color.purple.opacity(0.35))
                .frame(width: 1.5)
        }
    }
}

private struct ChatAsideCard: View {
    let connection: CompanionConnectionManager
    let parentChatId: String
    let aside: API.ChatSession
    let live: Bool

    @State private var busy = false
    @State private var actionError: String?
    @State private var watchedKey: QueryKey?
    @State private var forkTarget: API.ChatMessage?

    private var messagesRequest: APIRequest<API.ListChatMessagesResponse> {
        CompanionChatQueries.threadMessages(aside.id)
    }

    var body: some View {
        let messages = connection.queryStore.entry(messagesRequest).data?.messages ?? []
        let answering = aside.state == .running
        let content = ChatAsideLogic.content(
            messages: messages,
            title: aside.title,
            running: answering,
            failed: aside.state == .failed,
            error: aside.error
        )

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Text(aside.persona?.name ?? "Assistant")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.purple)
                Text("ASIDE")
                    .font(.system(size: 9, weight: .bold))
                    .tracking(0.6)
                    .foregroundStyle(.purple)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 2)
                    .background(Color.purple.opacity(0.14), in: RoundedRectangle(cornerRadius: 3))
                Text(live ? "sees the live reply · read-only" : "asked during this reply")
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
                    .lineLimit(1)
                Spacer(minLength: 0)
                if live && answering {
                    Button("Stop") {
                        Task { await run(API.cancelChatTurn(id: aside.id)) }
                    }
                    .font(.caption)
                    .disabled(busy)
                }
            }

            HStack {
                Spacer(minLength: 40)
                Text(content.question)
                    .font(.callout)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
            }

            switch content.status {
            case .answered(let answer):
                ChatRichMarkdownView(markdown: answer)
            case .failed(let reason):
                Text(reason)
                    .font(.caption)
                    .foregroundStyle(.red)
            case .answering:
                Text("Reading the live reply: its steps, tool output and what it has written…")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            case .stopped:
                Text("Stopped before answering.")
                    .font(.caption)
                    .foregroundStyle(.tertiary)
            }

            if case .answered = content.status {
                HStack(spacing: 8) {
                    if live {
                        Button {
                            Task { await run(API.queueChatFollowup(id: parentChatId, body: API.ChatMessageEdit(body: content.question))) }
                        } label: {
                            Label("Queue as follow-up", systemImage: "clock")
                        }
                        Button {
                            Task { await run(API.steerChat(id: parentChatId, body: API.ChatSteerCreate(body: content.question))) }
                        } label: {
                            Label("Steer with this", systemImage: "bolt")
                        }
                    }
                    if let forkAt = CompanionChatActionsLogic.asideForkMessage(messages, running: answering) {
                        Button {
                            forkTarget = forkAt
                        } label: {
                            Label("Fork", systemImage: "arrow.triangle.branch")
                        }
                        .accessibilityLabel("Fork into new chat")
                    }
                }
                .font(.caption)
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(busy)
            }

            if let actionError {
                Text(actionError)
                    .font(.caption)
                    .foregroundStyle(.red)
            }
        }
        .padding(10)
        .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(Color.purple.opacity(0.25)))
        .task(id: aside.id) {
            if let watchedKey { connection.queryStore.stopObserving(watchedKey) }
            connection.queryStore.observe(messagesRequest)
            connection.queryStore.load(messagesRequest)
            watchedKey = messagesRequest.key
        }
        .onChange(of: "\(aside.state.rawValue):\(aside.messageCount)") { _, _ in
            Task { _ = await connection.queryStore.refetch(messagesRequest) }
        }
        .onDisappear {
            if let watchedKey { connection.queryStore.stopObserving(watchedKey) }
            watchedKey = nil
        }
        .sheet(isPresented: Binding(
            get: { forkTarget != nil },
            set: { if !$0 { forkTarget = nil } }
        )) {
            if let forkTarget {
                ChatForkSheet(
                    connection: connection,
                    chatId: aside.id,
                    // The parent's session is loaded by the chat screen these cards sit in.
                    session: connection.queryStore.entry(CompanionChatQueries.chat(parentChatId)).data,
                    message: forkTarget,
                    asideTitle: aside.title,
                    onForked: ChatForkSheet.open
                )
            }
        }
    }

    private func run<V: Sendable>(_ request: APIRequest<V>) async {
        guard let client = connection.apiClient else {
            actionError = APIError.unreachable.userMessage
            return
        }
        busy = true
        defer { busy = false }
        do {
            _ = try await client.send(request)
            connection.queryStore.invalidate(QueryInvalidation(resources: ["chats"]))
            actionError = nil
        } catch {
            actionError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

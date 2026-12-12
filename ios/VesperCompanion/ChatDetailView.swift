import SwiftUI
import UIKit
import VesperCore

// MARK: - Queries

/// The chat screen's requests, shared with the composer and sheets so every write lands in the
/// entries the screen reads (and the local snapshot cache serves offline).
enum CompanionChatQueries {
    static func chat(_ id: String) -> APIRequest<API.ChatSession> { API.getChat(id: id) }
    static func messages(_ id: String) -> APIRequest<API.ListChatMessagesResponse> { API.listChatMessages(id: id, limit: 100) }
    static func threadMessages(_ id: String) -> APIRequest<API.ListChatMessagesResponse> { API.listChatMessages(id: id, limit: 50) }
    static func followups(_ id: String) -> APIRequest<API.ChatFollowupList> { API.listChatFollowups(id: id) }
    static func pushRequests(_ id: String) -> APIRequest<API.PushRequestList> { API.listPushRequests(id: id) }
    static func toolApprovals(_ id: String) -> APIRequest<API.ChatToolApprovalList> { API.listChatToolApprovals(id: id) }
    static func asides(_ id: String) -> APIRequest<API.ChatAsideList> { API.listChatAsides(id: id) }
    static let personas = API.listPersonas()
}

// MARK: - Chat Detail

struct ChatDetailView: View {
    let connection: CompanionConnectionManager
    let chatId: String
    let initialTitle: String
    var initialMessageId: String? = nil

    private struct ThreadTarget: Identifiable {
        let id: String
    }

    private struct MessageTarget: Identifiable {
        let message: API.ChatMessage
        var id: String { message.id }
    }

    @State private var parseCache = ChatParsedMessageCache()
    @State private var draft = ""
    @State private var stopping = false
    @State private var errorMessage: String?
    @State private var toastText: String?
    @State private var jumpTargetMessageId: String?
    @State private var didApplyInitialJump = false
    @State private var voiceReader = IOSChatVoiceReader()
    @State private var watchedKeys: [QueryKey] = []
    @State private var editTarget: MessageTarget?
    @State private var forkTarget: MessageTarget?
    @State private var threadTarget: ThreadTarget?
    @State private var showParticipants = false
    @State private var showLiveVoice = false
    @State private var dismissedSuggestedMessageId: String?
    @State private var sendingSuggestedPrompt = false
    /// Anchors the live turn across the handoff window when `getChat` flips idle before
    /// `listChatMessages` delivers the persisted reply row.
    @State private var heldLiveTurn: ChHeldLiveTurn? = nil
    @AppStorage(ChatSuggestedPromptsPreference.enabledKey) private var showSuggestedPrompts = true

    private static let liveBottomId = "live-activity-card"
    private static let suggestedBottomId = "suggested-prompts-bottom"

    init(
        connection: CompanionConnectionManager,
        chatId: String,
        initialTitle: String,
        initialMessageId: String? = nil
    ) {
        self.connection = connection
        self.chatId = chatId
        self.initialTitle = initialTitle
        self.initialMessageId = initialMessageId
    }

    private var store: QueryStore { connection.queryStore }

    var body: some View {
        let chatEntry = store.entry(CompanionChatQueries.chat(chatId))
        let messagesEntry = store.entry(CompanionChatQueries.messages(chatId))
        let session = chatEntry.data
        let messages = messagesEntry.data?.messages ?? []
        let followups = store.entry(CompanionChatQueries.followups(chatId)).data?.followups ?? []
        let pushRequests = store.entry(CompanionChatQueries.pushRequests(chatId)).data?.requests ?? []
        let toolApprovals = (store.entry(CompanionChatQueries.toolApprovals(chatId)).data?.approvals ?? [])
            .filter { $0.state == .pending }
        let asides = store.entry(CompanionChatQueries.asides(chatId)).data?.asides ?? []
        let personas = store.entry(CompanionChatQueries.personas).data?.personas ?? []
        let isRunning = session?.state == .running
        let liveSince = ChatTurnActivity.runningSince(for: messages)
        let liveIdentity = chResolveLiveTurnIdentity(
            chatId: chatId,
            isRunning: isRunning,
            sessionRunId: session?.currentRunId,
            liveSince: liveSince,
            held: heldLiveTurn
        )
        let activeStream = isRunning ? nil : CompanionChatStreamTap.shared.store.stream(for: chatId)
        let streamSuperseded = isRunning
            ? false
            : CompanionChatStreamTap.shared.store.isSuperseded(
                chatId: chatId,
                runId: liveIdentity.effectiveLiveRunId,
                messages: messages
            )
        let liveReconcile = chReconcileLiveTurn(input: ChLiveTurnReconcileInput(
            chatId: chatId,
            isRunning: isRunning,
            sessionRunId: session?.currentRunId,
            sessionMessageCount: Int64(session?.messageCount ?? 0),
            loadedMessageCount: Int64(messages.count),
            messagesHasMore: messagesEntry.data?.hasMore == true,
            liveSince: liveSince,
            sessionFreshness: ChQueryFreshness(
                hasData: chatEntry.hasData,
                isFromCache: chatEntry.isFromCache,
                isInvalidated: chatEntry.isInvalidated,
                isFetching: chatEntry.isFetching
            ),
            messagesFreshness: ChQueryFreshness(
                hasData: messagesEntry.hasData,
                isFromCache: messagesEntry.isFromCache,
                isInvalidated: messagesEntry.isInvalidated,
                isFetching: messagesEntry.isFetching
            ),
            held: heldLiveTurn,
            activeStreamRunId: activeStream?.runId,
            hasActiveStream: activeStream != nil,
            streamSuperseded: streamSuperseded
        ))
        let sessionAuthoritative = liveReconcile.sessionAuthoritative
        let messagesAuthoritative = liveReconcile.messagesAuthoritative
        let effectiveLiveRunId = liveReconcile.effectiveLiveRunId
        let effectiveLiveSince = liveReconcile.effectiveLiveSince
        let showLiveTurn = liveReconcile.showLiveTurn
        let title = session.map { $0.title.isEmpty ? initialTitle : $0.title } ?? initialTitle
        let loadError = (session == nil && messages.isEmpty) ? (chatEntry.error ?? messagesEntry.error)?.userMessage : nil
        let queuedDrafts = CompanionChatActionsLogic.queuedDrafts(connection.offlineQueue.items, chatId: chatId)
        let activeSuggestions = ChatSuggestedPromptsLogic.active(
            messages: messages,
            sessionState: session?.state,
            archived: session?.archived == true,
            hasDraftText: false,
            isSending: sendingSuggestedPrompt || !queuedDrafts.isEmpty,
            hasQueuedFollowups: !followups.isEmpty,
            hasLivePlan: false,
            dismissedMessageId: dismissedSuggestedMessageId,
            enabled: showSuggestedPrompts
        )

        VStack(spacing: 0) {
            transcript(
                session: session,
                messages: messages,
                pushRequests: pushRequests,
                toolApprovals: toolApprovals,
                asides: asides,
                personas: personas,
                activeSuggestions: activeSuggestions,
                showLiveTurn: showLiveTurn,
                effectiveLiveRunId: effectiveLiveRunId,
                effectiveLiveSince: effectiveLiveSince
            )

            if let toastText {
                Text(toastText)
                    .font(.caption.weight(.medium))
                    .padding(.horizontal, 12)
                    .padding(.vertical, 6)
                    .background(.ultraThinMaterial, in: Capsule())
                    .padding(.bottom, 6)
                    .transition(.opacity)
            }

            if voiceReader.isActive {
                IOSReadAloudMiniBarView(reader: voiceReader) { msgId in
                    jumpTargetMessageId = msgId
                }
            }

            if !followups.isEmpty {
                followupsTray(followups)
            }

            if let err = errorMessage ?? loadError {
                Text(err)
                    .font(.caption)
                    .foregroundStyle(.red)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 4)
            }

            ChatComposerView(
                connection: connection,
                chatId: chatId,
                session: session,
                personas: personas,
                draft: $draft,
                stopping: stopping,
                onOutcome: handle,
                onError: { errorMessage = $0 },
                onStop: { Task { await stopTurn() } },
                onSetSpeaker: { personaId in Task { await setSpeaker(personaId) } },
                onManageParticipants: { showParticipants = true }
            )
        }
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                Button {
                    showParticipants = true
                } label: {
                    Image(systemName: CompanionChatActionsLogic.participants(session).count > 1 ? "person.2.fill" : "person.2")
                }
                .accessibilityLabel("Personas in this chat")
                .disabled(session == nil)

                Button {
                    showLiveVoice = true
                } label: {
                    Image(systemName: "waveform")
                }
                .accessibilityLabel("Live voice")
                .disabled(connection.apiClient == nil)
            }
        }
        .onAppear(perform: watch)
        .onDisappear {
            unwatch()
            voiceReader.stop()
        }
        .task(id: connection.eventStream.map { ObjectIdentifier($0) }) {
            CompanionChatStreamTap.shared.attach(to: connection.eventStream)
        }
        .task(id: runEventsKey(session: session, messages: messages)) {
            loadRunEvents(session: session, messages: messages)
        }
        .onChange(
            of: reconcileKey(
                session: session,
                messages: messages,
                showLiveTurn: showLiveTurn,
                sessionAuthoritative: sessionAuthoritative,
                messagesAuthoritative: messagesAuthoritative
            ),
            initial: true
        ) { _, _ in
            heldLiveTurn = liveReconcile.nextHeld
            CompanionChatStreamTap.shared.store.reconcile(
                chatId: chatId,
                runId: effectiveLiveRunId,
                isRunning: isRunning,
                messages: messages,
                isAuthoritative: sessionAuthoritative,
                messagesAuthoritative: messagesAuthoritative
            )
        }
        .onChange(of: isRunning) { wasRunning, running in
            if wasRunning, !running, let runId = effectiveLiveRunId, !runId.isEmpty {
                Task { _ = await store.refetch(API.listRunEvents(id: runId)) }
            }
        }
        .task(id: session?.messageCount) {
            await markReadIfNeeded(session)
        }
        // The event stream drives every update. Poll only while a turn runs and the stream is
        // missing or has gone quiet (e.g. a cellular drop the connection hasn't noticed yet).
        .task(id: isRunning) {
            guard isRunning else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(CompanionChatLiveLogic.quietInterval))
                if Task.isCancelled { return }
                let tap = CompanionChatStreamTap.shared
                if CompanionChatLiveLogic.needsFallbackRefresh(
                    isRunning: true,
                    streamAttached: connection.eventStream != nil && tap.isAttached,
                    lastEventAt: tap.lastEventAt,
                    now: Date()
                ) {
                    await refreshAll()
                }
            }
        }
        .sheet(item: $editTarget) { target in
            ChatEditMessageSheet(connection: connection, chatId: chatId, message: target.message) {
                showToast("Edited — asking again")
            }
        }
        .sheet(item: $forkTarget) { target in
            ChatForkSheet(connection: connection, chatId: chatId, session: session, message: target.message) { created in
                AppRouter.shared.pendingChat = CompanionChatFilterLogic.NavigationTarget(
                    chatId: created.id,
                    initialTitle: created.title.isEmpty ? "Chat" : created.title
                )
            }
        }
        .sheet(item: $threadTarget) { target in
            ChatAsideThreadSheet(connection: connection, chatId: chatId, messageId: target.id)
                .presentationDetents([.medium, .large])
        }
        .sheet(isPresented: $showParticipants) {
            ChatParticipantsSheet(connection: connection, chatId: chatId)
                .presentationDetents([.medium, .large])
        }
        .sheet(isPresented: $showLiveVoice) {
            LiveVoiceSheet(
                connection: connection,
                chatId: chatId,
                personaName: CompanionChatActionsLogic.speakerName(session)
            )
        }
    }

    // MARK: - Transcript

    @ViewBuilder
    private func transcript(
        session: API.ChatSession?,
        messages: [API.ChatMessage],
        pushRequests: [API.PushRequest],
        toolApprovals: [API.Approval],
        asides: [API.ChatSession],
        personas: [API.Persona],
        activeSuggestions: ActiveSuggestedPrompts?,
        showLiveTurn: Bool,
        effectiveLiveRunId: String?,
        effectiveLiveSince: String?
    ) -> some View {
        let isRunning = session?.state == .running
        let turnWindows = ChatTurnActivity.turnWindows(for: messages)
        let endedTurns = ChatTurnActivity.endedTurns(for: messages, running: isRunning)
        let liveSince = ChatTurnActivity.runningSince(for: messages)
        let placedPushes = ChatPushPlacement.place(
            pushRequests,
            messages: messages,
            running: isRunning,
            currentRunId: session?.currentRunId,
            hasMore: false
        )
        let editableId = CompanionChatActionsLogic.editableMessageId(
            messages: messages,
            isRunning: isRunning,
            archived: session?.archived ?? false
        )
        let asidesByReply = ChatAsideLogic.asidesByReply(
            asides,
            turnWindows: turnWindows,
            running: isRunning,
            runningSince: liveSince
        )
        let liveAsides = isRunning ? ChatAsideLogic.asidesInWindow(asides, since: liveSince, until: nil) : []
        let queuedDrafts = CompanionChatActionsLogic.queuedDrafts(connection.offlineQueue.items, chatId: chatId)
        let knownNames = personas.map(\.name)

        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    ForEach(placedPushes.leading, id: \.id) { req in
                        pushCard(req)
                    }

                    ForEach(Array(messages.enumerated()), id: \.element.id) { idx, msg in
                        messageItemView(
                            msg: msg,
                            session: session,
                            nextBody: idx + 1 < messages.count ? messages[idx + 1].bodyMd : nil,
                            knownNames: knownNames,
                            editable: msg.id == editableId,
                            thread: CompanionChatActionsLogic.thread(for: msg.id, asides: asides),
                            replyAsides: asidesByReply[msg.id] ?? [],
                            turnWindows: turnWindows,
                            endedTurns: endedTurns,
                            placedPushes: placedPushes
                        )
                        .id(msg.id)
                    }

                    ForEach(queuedDrafts, id: \.id) { queued in
                        queuedDraftBubble(id: queued.id, body: queued.body)
                    }

                    ForEach(placedPushes.trailing, id: \.id) { req in
                        pushCard(req)
                    }

                    ForEach(toolApprovals, id: \.id) { approval in
                        ChatToolApprovalCardView(approval: approval, client: connection.apiClient) {
                            Task { _ = await store.refetch(CompanionChatQueries.toolApprovals(chatId)) }
                        }
                    }

                    if showLiveTurn, let session {
                        ChatLiveTurnSection(
                            chatId: chatId,
                            session: session,
                            runId: effectiveLiveRunId ?? "",
                            store: store,
                            since: effectiveLiveSince,
                            messagesLoaded: !messages.isEmpty || session.messageCount == 0,
                            awaitingApproval: !toolApprovals.isEmpty,
                            isStopping: stopping,
                            isSettling: !isRunning,
                            client: connection.apiClient,
                            onStop: { Task { await stopTurn() } }
                        )
                        .id(Self.liveBottomId)

                        if isRunning, !liveAsides.isEmpty {
                            ChatAsideCardsView(connection: connection, parentChatId: chatId, asides: liveAsides, live: true)
                        }

                        if isRunning {
                            ForEach(placedPushes.live, id: \.id) { req in
                                pushCard(req)
                            }
                        }
                    }

                    if let activeSuggestions {
                        suggestedPromptsSection(activeSuggestions)
                            .id(Self.suggestedBottomId)
                            .transition(.opacity.combined(with: .move(edge: .bottom)))
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 10)
            }
            .refreshable { await refreshAll() }
            .onChange(of: messages.count) { _, _ in
                if !didApplyInitialJump, let target = initialMessageId, messages.contains(where: { $0.id == target }) {
                    didApplyInitialJump = true
                    withAnimation { proxy.scrollTo(target, anchor: .center) }
                } else {
                    scrollToBottom(proxy, running: isRunning, lastId: messages.last?.id, hasSuggestions: activeSuggestions != nil)
                }
            }
            .onChange(of: jumpTargetMessageId) { _, target in
                guard let target else { return }
                withAnimation { proxy.scrollTo(target, anchor: .center) }
                jumpTargetMessageId = nil
            }
            .onChange(of: isRunning) { _, running in
                if running { scrollToBottom(proxy, running: true, lastId: messages.last?.id, hasSuggestions: false) }
            }
            .onChange(of: activeSuggestions?.messageId) { _, newId in
                guard newId != nil else { return }
                scrollToBottom(proxy, running: false, lastId: messages.last?.id, hasSuggestions: true)
            }
        }
    }

    @ViewBuilder
    private func messageItemView(
        msg: API.ChatMessage,
        session: API.ChatSession?,
        nextBody: String?,
        knownNames: [String],
        editable: Bool,
        thread: API.ChatSession?,
        replyAsides: [API.ChatSession],
        turnWindows: [String: ChatTurnWindow],
        endedTurns: [String: ChatEndedTurn],
        placedPushes: ChatPlacedPushRequests<API.PushRequest>
    ) -> some View {
        let isUser = msg.role == .user
        let isRunning = session?.state == .running
        let parsed = parseCache.parsed(
            messageId: msg.id,
            bodyMd: msg.bodyMd,
            extractSources: !isUser,
            knownPersonaNames: knownNames
        )

        VStack(alignment: .leading, spacing: 8) {
            MessageRowView(
                chatId: chatId,
                message: msg,
                parsed: parsed,
                nextMessageBody: nextBody,
                isRunning: isRunning,
                isReadingAloud: voiceReader.isReading(messageId: msg.id),
                client: connection.apiClient,
                onSendReply: { reply in
                    Task { await sendReply(reply) }
                },
                onCopy: { text in
                    UIPasteboard.general.string = text
                    showToast("Copied message")
                },
                onQuote: { text in
                    let quoted = ChatQuoteLogic.quoteForComposer(text)
                    draft = draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? quoted : "\(draft)\n\(quoted)"
                },
                onToggleBookmark: { target in
                    Task { await toggleBookmark(target) }
                },
                onToggleReadAloud: { target, speaker in
                    voiceReader.toggle(
                        chatId: chatId,
                        messageId: target.id,
                        speakerName: speaker,
                        bodyMd: target.bodyMd,
                        client: connection.apiClient
                    )
                },
                onEdit: editable ? { editTarget = MessageTarget(message: $0) } : nil,
                onFork: msg.role == .system ? nil : { forkTarget = MessageTarget(message: $0) },
                onOpenAside: msg.role == .system ? nil : { threadTarget = ThreadTarget(id: $0.id) }
            )

            // 3B Text-First + Bottom Activity: finished steps sit beneath the reply body.
            if !isUser, let runId = msg.runId, let events = runEvents(runId) {
                let win = turnWindows[msg.id]
                ChatTurnStepsCardView(
                    events: events,
                    outcome: .done,
                    since: win?.since,
                    until: win?.until,
                    end: nil
                )
            }

            if let thread {
                threadChip(thread, messageId: msg.id, alignTrailing: isUser)
            }

            if let ended = endedTurns[msg.id],
               let runId = msg.runId ?? session?.currentRunId,
               let events = runEvents(runId) {
                ChatTurnStepsCardView(
                    events: events,
                    outcome: ended.outcome,
                    since: ended.since,
                    until: ended.until,
                    end: ended.end
                )
            }

            if !replyAsides.isEmpty {
                ChatAsideCardsView(
                    connection: connection,
                    parentChatId: chatId,
                    asides: replyAsides,
                    live: false,
                    speakerName: msg.persona?.name ?? CompanionChatActionsLogic.speakerName(session)
                )
            }

            if let changes = msg.codeChanges, !changes.isEmpty {
                ChatCodeChangesCardView(changes: changes, branch: msg.gitBranch)
            }

            ForEach(placedPushes.byMessage[msg.id] ?? [], id: \.id) { req in
                pushCard(req)
            }
            ForEach(placedPushes.afterMessage[msg.id] ?? [], id: \.id) { req in
                pushCard(req)
            }
        }
    }

    private func pushCard(_ request: API.PushRequest) -> some View {
        ChatPushRequestCardView(request: request, client: connection.apiClient) {
            Task { _ = await store.refetch(CompanionChatQueries.pushRequests(chatId)) }
        }
    }

    private func threadChip(_ thread: API.ChatSession, messageId: String, alignTrailing: Bool) -> some View {
        HStack {
            if alignTrailing { Spacer() }
            Button {
                threadTarget = ThreadTarget(id: messageId)
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: "text.bubble")
                    Text(thread.messageCount == 1 ? "1 message in thread" : "\(thread.messageCount) messages in thread")
                    if thread.state == .running {
                        ProgressView()
                            .controlSize(.mini)
                    }
                }
                .font(.caption.weight(.medium))
                .foregroundStyle(Color.accentColor)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(Color.accentColor.opacity(0.1), in: Capsule())
            }
            .buttonStyle(.plain)
            if !alignTrailing { Spacer() }
        }
    }

    private func queuedDraftBubble(id: UUID, body: String) -> some View {
        HStack {
            Spacer(minLength: 44)
            VStack(alignment: .trailing, spacing: 4) {
                Text(body)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 9)
                    .foregroundStyle(.white)
                    .background(Color.accentColor.opacity(0.55), in: RoundedRectangle(cornerRadius: 16))
                HStack(spacing: 6) {
                    Label("Sends when your Mac is reachable", systemImage: "clock")
                    Button("Cancel") {
                        connection.offlineQueue.remove(id: id)
                    }
                }
                .font(.caption2)
                .foregroundStyle(.secondary)
            }
        }
    }

    private func followupsTray(_ followups: [API.ChatFollowup]) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("Queued (\(followups.count))", systemImage: "text.badge.plus")
                .font(.caption2.weight(.semibold))
                .foregroundStyle(.secondary)
            ForEach(followups, id: \.id) { item in
                HStack(spacing: 8) {
                    Text(item.body)
                        .font(.caption)
                        .lineLimit(2)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Button {
                        Task { await deleteFollowup(item.id) }
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Remove queued follow-up")
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(.bar)
        .overlay(alignment: .top) { Divider() }
    }

    private func suggestedPromptsSection(_ active: ActiveSuggestedPrompts) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Divider()

            HStack(spacing: 6) {
                Image(systemName: "sparkles")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(Color.accentColor)
                Text("Suggested next")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(.secondary)
                Spacer(minLength: 8)
                Button {
                    withAnimation(.easeOut(duration: 0.15)) {
                        dismissedSuggestedMessageId = active.messageId
                    }
                } label: {
                    HStack(spacing: 3) {
                        Image(systemName: "xmark")
                            .font(.caption2.weight(.semibold))
                        Text("Hide")
                            .font(.footnote.weight(.medium))
                    }
                    .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Hide suggested prompts")
            }

            VStack(alignment: .leading, spacing: 8) {
                ForEach(Array(active.items.enumerated()), id: \.offset) { _, item in
                    let subtitle = ChatSuggestedPromptsLogic.subtitlePreview(for: item)
                    Button {
                        guard !sendingSuggestedPrompt else { return }
                        Task {
                            sendingSuggestedPrompt = true
                            defer { sendingSuggestedPrompt = false }
                            let sent = await sendSuggestedReply(item.prompt)
                            if sent {
                                dismissedSuggestedMessageId = active.messageId
                            }
                        }
                    } label: {
                        HStack(alignment: .center, spacing: 10) {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(item.label)
                                    .font(.subheadline.weight(.semibold))
                                    .foregroundStyle(.primary)
                                    .multilineTextAlignment(.leading)
                                    .lineLimit(2)
                                if let subtitle {
                                    Text(subtitle)
                                        .font(.footnote)
                                        .foregroundStyle(.secondary)
                                        .multilineTextAlignment(.leading)
                                        .lineLimit(2)
                                }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)

                            Image(systemName: "arrow.up.circle.fill")
                                .font(.title3)
                                .foregroundStyle(Color.accentColor)
                        }
                        .padding(.horizontal, 13)
                        .padding(.vertical, 11)
                        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 14, style: .continuous)
                                .stroke(Color(.separator).opacity(0.45), lineWidth: 0.75)
                        )
                    }
                    .buttonStyle(.plain)
                    .disabled(sendingSuggestedPrompt)
                    .contextMenu {
                        Button {
                            guard !sendingSuggestedPrompt else { return }
                            Task {
                                sendingSuggestedPrompt = true
                                defer { sendingSuggestedPrompt = false }
                                let sent = await sendSuggestedReply(item.prompt)
                                if sent {
                                    dismissedSuggestedMessageId = active.messageId
                                }
                            }
                        } label: {
                            Label("Send now", systemImage: "arrow.up.circle")
                        }
                        Button {
                            draft = item.prompt
                        } label: {
                            Label("Edit in composer", systemImage: "pencil")
                        }
                        Button(role: .destructive) {
                            dismissedSuggestedMessageId = active.messageId
                        } label: {
                            Label("Hide suggestions", systemImage: "eye.slash")
                        }
                    }
                    .accessibilityLabel(item.label)
                    .accessibilityHint("Tap to send, or press and hold to edit in composer")
                }
            }
        }
        .padding(.top, 6)
    }

    private func scrollToBottom(_ proxy: ScrollViewProxy, running: Bool, lastId: String?, hasSuggestions: Bool = false) {
        if running {
            withAnimation { proxy.scrollTo(Self.liveBottomId, anchor: .bottom) }
        } else if hasSuggestions {
            withAnimation { proxy.scrollTo(Self.suggestedBottomId, anchor: .bottom) }
        } else if let lastId {
            withAnimation { proxy.scrollTo(lastId, anchor: .bottom) }
        }
    }

    // MARK: - Cache

    private func runEvents(_ runId: String) -> [API.RunEvent]? {
        store.entry(API.listRunEvents(id: runId)).data?.events
    }

    /// Observed entries refetch as soon as an `/events` hint invalidates them, so the screen
    /// follows the Mac without polling; until then they show the local snapshot.
    private func watch() {
        unwatch()
        func observe<T: Sendable>(_ request: APIRequest<T>) {
            store.observe(request)
            store.load(request)
            watchedKeys.append(request.key)
        }
        observe(CompanionChatQueries.chat(chatId))
        observe(CompanionChatQueries.messages(chatId))
        observe(CompanionChatQueries.followups(chatId))
        observe(CompanionChatQueries.pushRequests(chatId))
        observe(CompanionChatQueries.toolApprovals(chatId))
        observe(CompanionChatQueries.asides(chatId))
        store.load(CompanionChatQueries.personas)
    }

    private func unwatch() {
        for key in watchedKeys { store.stopObserving(key) }
        watchedKeys = []
    }

    private func runEventsKey(session: API.ChatSession?, messages: [API.ChatMessage]) -> String {
        "\(session?.state.rawValue ?? "")|\(session?.currentRunId ?? "")|\(messages.count)|\(messages.last?.id ?? "")"
    }

    private func reconcileKey(
        session: API.ChatSession?,
        messages: [API.ChatMessage],
        showLiveTurn: Bool,
        sessionAuthoritative: Bool,
        messagesAuthoritative: Bool
    ) -> String {
        chLiveTurnReconcileKey(
            chatId: chatId,
            sessionState: session?.state.rawValue ?? "",
            runId: session?.currentRunId ?? "",
            messageCount: Int64(messages.count),
            lastMessageId: messages.last?.id ?? "",
            lastMessageBodyLen: Int64(messages.last?.bodyMd.count ?? 0),
            showLiveTurn: showLiveTurn,
            sessionAuthoritative: sessionAuthoritative,
            messagesAuthoritative: messagesAuthoritative
        )
    }

    /// Finished turns' steps never change, so each run's events load once and then come from the cache.
    private func loadRunEvents(session: API.ChatSession?, messages: [API.ChatMessage]) {
        let running = session?.state == .running
        var ids = Set(ChatTurnActivity.historicalRunIds(
            for: messages,
            turnWindows: ChatTurnActivity.turnWindows(for: messages),
            endedTurns: ChatTurnActivity.endedTurns(for: messages, running: running)
        ))
        if let current = session?.currentRunId, !current.isEmpty {
            ids.insert(current)
        }
        for id in ids {
            store.load(API.listRunEvents(id: id))
        }
    }

    private func refreshAll() async {
        async let chat = store.refetch(CompanionChatQueries.chat(chatId))
        async let messages = store.refetch(CompanionChatQueries.messages(chatId))
        async let followups = store.refetch(CompanionChatQueries.followups(chatId))
        async let approvals = store.refetch(CompanionChatQueries.toolApprovals(chatId))
        async let pushes = store.refetch(CompanionChatQueries.pushRequests(chatId))
        async let asides = store.refetch(CompanionChatQueries.asides(chatId))
        _ = await (chat, messages, followups, approvals, pushes, asides)
        let session = store.entry(CompanionChatQueries.chat(chatId)).data
        if session?.state == .running, let runId = session?.currentRunId, !runId.isEmpty {
            let since = ChatTurnActivity.runningSince(for: store.entry(CompanionChatQueries.messages(chatId)).data?.messages ?? [])
            _ = await store.refetch(ChatTurnActivity.liveEventsRequest(runId: runId, since: since))
        }
    }

    // MARK: - Actions

    private func handle(_ outcome: ChatComposerSender.Outcome) {
        if let latestAssistantId = store.entry(CompanionChatQueries.messages(chatId)).data?.messages.last(where: { $0.role == .assistant })?.id {
            dismissedSuggestedMessageId = latestAssistantId
        }
        switch outcome {
        case .sent: break
        case .queuedOffline: showToast("Queued — sends when your Mac is reachable")
        case .queuedFollowup: showToast("Queued follow-up")
        case .steered: showToast("Steered current turn")
        }
    }

    private func sendReply(_ text: String) async {
        _ = await sendSuggestedReply(text)
    }

    @discardableResult
    private func sendSuggestedReply(_ text: String) async -> Bool {
        do {
            handle(try await ChatComposerSender(connection: connection, chatId: chatId).send(body: text))
            return true
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            return false
        }
    }

    private func setSpeaker(_ personaId: String) async {
        guard let client = connection.apiClient else {
            errorMessage = APIError.unreachable.userMessage
            return
        }
        do {
            let updated = try await client.send(API.setChatSpeaker(
                id: chatId,
                body: API.ChatSpeakerUpdate(personaId: .value(personaId))
            ))
            store.setData(updated, for: CompanionChatQueries.chat(chatId))
            showToast("\(CompanionChatActionsLogic.speakerName(updated)) answers next")
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func toggleBookmark(_ msg: API.ChatMessage) async {
        guard let client = connection.apiClient else { return }
        let next = !(msg.bookmarked == true)
        do {
            _ = try await client.send(
                API.updateChatMessageBookmark(
                    id: chatId,
                    messageId: msg.id,
                    body: API.ChatBookmarkUpdate(bookmarked: next)
                )
            )
            showToast(next ? "Bookmarked" : "Removed bookmark")
            _ = await store.refetch(CompanionChatQueries.messages(chatId))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func deleteFollowup(_ followupId: String) async {
        guard let client = connection.apiClient else { return }
        let request = CompanionChatQueries.followups(chatId)
        if let existing = store.entry(request).data {
            store.setData(API.ChatFollowupList(followups: existing.followups.filter { $0.id != followupId }), for: request)
        }
        do {
            _ = try await client.send(API.deleteChatFollowup(id: chatId, followupId: followupId))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            _ = await store.refetch(request)
        }
    }

    private func stopTurn() async {
        guard let client = connection.apiClient, !stopping else { return }
        stopping = true
        defer { stopping = false }
        do {
            let updated = try await client.send(API.cancelChatTurn(id: chatId))
            store.setData(updated, for: CompanionChatQueries.chat(chatId))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func markReadIfNeeded(_ session: API.ChatSession?) async {
        guard let session, session.unread > 0, session.messageCount > 0, let client = connection.apiClient else { return }
        _ = try? await client.send(API.markChatRead(id: chatId, body: API.MarkChatReadBody(seq: session.messageCount)))
        store.invalidate(QueryInvalidation(resources: ["chats"]))
    }

    private func showToast(_ text: String) {
        withAnimation { toastText = text }
        Task { @MainActor in
            try? await Task.sleep(for: .seconds(1.8))
            if toastText == text {
                withAnimation { toastText = nil }
            }
        }
    }
}

// MARK: - Live Turn

/// The running turn (3B Text-First + Bottom Diorama): streamed prose renders in one continuous
/// column under the speaker header while the animated diorama card rides underneath, compacting
/// while calmly drafting or settling so text never disappears or bounces.
private struct ChatLiveTurnSection: View {
    let chatId: String
    let session: API.ChatSession
    let runId: String
    let store: QueryStore
    let since: String?
    let messagesLoaded: Bool
    let awaitingApproval: Bool
    let isStopping: Bool
    let isSettling: Bool
    let client: APIClient?
    let onStop: () -> Void

    @State private var watchedKey: QueryKey?

    private var request: APIRequest<API.RunEventList> {
        ChatTurnActivity.liveEventsRequest(runId: runId, since: since)
    }

    var body: some View {
        let streams = CompanionChatStreamTap.shared.store
        let persisted = messagesLoaded ? (store.entry(request).data?.events ?? []) : []
        let events = CompanionChatLiveLogic.liveEvents(persisted: persisted, runId: runId, streams: streams)
        let activity = ChatTurnActivity.fold(events: events.map(ChatRunEvent.init), since: since)
        let stream = streams.stream(for: chatId)
        // Reading the revision subscribes this section to every delta; `rawText` isn't observed.
        let _ = stream?.rawTextRevision
        let blocks = CompanionChatLiveLogic.streamBlocks(stream: stream, runId: runId, confirmedOpening: activity.openingLine)
        let liveDisplay = stream?.display ?? StreamingMarkdownDisplay()
        let isDraftingProse = stream?.isDraftingProse == true && blocks.hasLive
        let hasVisibleText = !blocks.isEmpty

        ChatLiveActivityCardView(
            speakerName: CompanionChatActionsLogic.speakerName(session),
            events: events,
            since: since,
            awaitingApproval: awaitingApproval,
            onStop: onStop,
            persona: session.speaker ?? session.persona,
            harness: session.harness,
            client: client,
            isStopping: isStopping,
            isSettling: isSettling,
            isDraftingProse: isDraftingProse,
            hasVisibleText: hasVisibleText,
            showOpeningLine: false
        ) {
            if !blocks.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(Array(blocks.settled.enumerated()), id: \.offset) { _, settled in
                        ChatRichMarkdownView(markdown: settled)
                    }
                    if blocks.hasLive {
                        liveMarkdown(liveDisplay)
                    }
                }
            }
        }
        .task(id: request.key) { observe() }
        .onDisappear(perform: stopObserving)
    }

    @ViewBuilder
    private func liveMarkdown(_ display: StreamingMarkdownDisplay) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            if !display.markdown.isEmpty {
                ChatRichMarkdownView(markdown: display.markdown)
            }
            if let pending = display.pendingRichBlock {
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 8) {
                        Text(ChatStreamingMarkdownLogic.badgeLabel(for: pending.kind))
                            .font(.caption2.weight(.semibold).monospaced())
                            .foregroundStyle(Color.accentColor)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(Color.accentColor.opacity(0.14), in: RoundedRectangle(cornerRadius: 5))
                        Text(pending.title ?? ChatStreamingMarkdownLogic.placeholderLabel(for: pending.kind))
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(pending.title == nil ? .secondary : .primary)
                            .lineLimit(1)
                        Spacer(minLength: 4)
                        ProgressView()
                            .controlSize(.small)
                    }
                    if !pending.chips.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 6) {
                                ForEach(pending.chips) { chip in
                                    HStack(spacing: 3) {
                                        Image(systemName: chip.isParsed ? "checkmark" : "circle.dotted")
                                            .font(.system(size: 9, weight: .semibold))
                                        Text(chip.label)
                                            .font(.caption2.monospaced())
                                    }
                                    .foregroundStyle(chip.isParsed ? Color.green : .secondary)
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(
                                        (chip.isParsed ? Color.green.opacity(0.14) : Color(.tertiarySystemBackground)),
                                        in: RoundedRectangle(cornerRadius: 5)
                                    )
                                }
                            }
                        }
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.accentColor.opacity(0.28), lineWidth: 1))
            }
        }
    }

    private func observe() {
        stopObserving()
        guard !runId.isEmpty else { return }
        store.observe(request)
        store.load(request)
        watchedKey = request.key
    }

    private func stopObserving() {
        if let watchedKey { store.stopObserving(watchedKey) }
        watchedKey = nil
    }
}

import PhotosUI
import SwiftUI
import UIKit
import VesperCore

// MARK: - Chat Detail (Full Desktop Parity: Live Steps, Visualizations, Cards, Photo Uploads)

struct ChatDetailView: View {
    let connection: CompanionConnectionManager
    let chatId: String
    let initialTitle: String
    var initialMessageId: String? = nil

    @State private var title: String
    @State private var session: API.ChatSession?
    @State private var messages: [API.ChatMessage] = []
    @State private var followups: [API.ChatFollowup] = []
    @State private var runEventsByRunId: [String: [API.RunEvent]] = [:]
    @State private var liveRunEvents: [API.RunEvent] = []
    @State private var pushRequests: [API.PushRequest] = []
    @State private var toolApprovals: [API.Approval] = []
    @State private var parseCache = ChatParsedMessageCache()

    @State private var draft = ""
    @State private var midTurnMode: CompanionChatFilterLogic.MidTurnSendMode = .queue
    @State private var pendingPhotos: [ImageUploadHelper.PreparedPhoto] = []
    @State private var showCamera = false
    @State private var selectedPhotoItem: PhotosPickerItem?
    @State private var sending = false
    @State private var stopping = false
    @State private var errorMessage: String?
    @State private var toastText: String?
    @State private var jumpTargetMessageId: String?
    @State private var didApplyInitialJump = false
    @State private var voiceReader = IOSChatVoiceReader()
    @State private var dictation = IOSDictationController()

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
        _title = State(initialValue: initialTitle)
    }

    private var isRunning: Bool { session?.state == .running }

    var body: some View {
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

        VStack(spacing: 0) {
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 14) {
                        ForEach(placedPushes.leading, id: \.id) { req in
                            ChatPushRequestCardView(request: req, client: connection.apiClient) {
                                Task { await refresh() }
                            }
                        }

                        ForEach(Array(messages.enumerated()), id: \.element.id) { idx, msg in
                            messageItemView(
                                msg: msg,
                                nextBody: idx + 1 < messages.count ? messages[idx + 1].bodyMd : nil,
                                turnWindows: turnWindows,
                                endedTurns: endedTurns,
                                placedPushes: placedPushes
                            )
                            .id(msg.id)
                        }

                        ForEach(placedPushes.trailing, id: \.id) { req in
                            ChatPushRequestCardView(request: req, client: connection.apiClient) {
                                Task { await refresh() }
                            }
                        }

                        // Pending tool approvals
                        ForEach(toolApprovals, id: \.id) { approval in
                            ChatToolApprovalCardView(approval: approval, client: connection.apiClient) {
                                Task { await refresh() }
                            }
                        }

                        // Live working / steps card while persona is working
                        if isRunning {
                            let liveEvents = liveRunEvents.isEmpty
                                ? ((session?.currentRunId).flatMap { runEventsByRunId[$0] } ?? [])
                                : liveRunEvents
                            ChatLiveActivityCardView(
                                speakerName: session?.persona?.name ?? session?.agent.name ?? "Persona",
                                events: liveEvents,
                                since: liveSince,
                                awaitingApproval: !toolApprovals.isEmpty,
                                onStop: { Task { await stopTurn() } }
                            )
                            .id("live-activity-card")

                            ForEach(placedPushes.live, id: \.id) { req in
                                ChatPushRequestCardView(request: req, client: connection.apiClient) {
                                    Task { await refresh() }
                                }
                            }
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                }
                .onChange(of: messages.count) { _, _ in
                    if !didApplyInitialJump, let target = initialMessageId, messages.contains(where: { $0.id == target }) {
                        didApplyInitialJump = true
                        withAnimation { proxy.scrollTo(target, anchor: .center) }
                    } else {
                        scrollToBottom(proxy)
                    }
                }
                .onChange(of: jumpTargetMessageId) { _, target in
                    guard let target else { return }
                    withAnimation { proxy.scrollTo(target, anchor: .center) }
                    jumpTargetMessageId = nil
                }
                .onChange(of: isRunning) { _, running in
                    if running { scrollToBottom(proxy) }
                }
            }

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
                followupsTray
            }

            if let err = errorMessage ?? dictation.errorMessage {
                Text(err)
                    .font(.caption)
                    .foregroundStyle(.red)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 4)
            }

            composerBar
        }
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .onDisappear {
            voiceReader.stop()
            dictation.stop()
        }
        .task(id: chatId) {
            await refresh()
        }
        .onChange(of: connection.eventVersion) { _, _ in
            Task { await refresh(silent: true) }
        }
        // Fallback poll while running so live steps & final reply always arrive even if SSE reconnects on cellular
        .task(id: isRunning) {
            guard isRunning else { return }
            while !Task.isCancelled && isRunning {
                try? await Task.sleep(for: .seconds(2))
                if Task.isCancelled { break }
                await refresh(silent: true)
            }
        }
        .fullScreenCover(isPresented: $showCamera) {
            CameraCaptureSheet { image in
                if let prepared = ImageUploadHelper.prepare(image) {
                    pendingPhotos.append(prepared)
                }
            }
            .ignoresSafeArea()
        }
        .onChange(of: selectedPhotoItem) { _, newItem in
            guard let newItem else { return }
            Task { await loadPickedPhoto(newItem) }
        }
    }

    // MARK: - Message Item Builder

    @ViewBuilder
    private func messageItemView(
        msg: API.ChatMessage,
        nextBody: String?,
        turnWindows: [String: ChatTurnWindow],
        endedTurns: [String: ChatEndedTurn],
        placedPushes: ChatPlacedPushRequests<API.PushRequest>
    ) -> some View {
        let isUser = msg.role.rawValue == "user"
        let parsed = parseCache.parsed(
            messageId: msg.id,
            bodyMd: msg.bodyMd,
            extractSources: !isUser,
            knownPersonaNames: []
        )

        VStack(alignment: .leading, spacing: 8) {
            if !isUser, let runId = msg.runId, let events = runEventsByRunId[runId] {
                let win = turnWindows[msg.id]
                ChatTurnStepsCardView(
                    events: events,
                    outcome: .done,
                    since: win?.since,
                    until: win?.until,
                    end: nil
                )
            }

            MessageRowView(
                chatId: chatId,
                message: msg,
                parsed: parsed,
                nextMessageBody: nextBody,
                isRunning: isRunning,
                isReadingAloud: voiceReader.isReading(messageId: msg.id),
                client: connection.apiClient,
                onSendReply: { reply in
                    Task { await sendMessage(overrideText: reply) }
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
                }
            )

            if let ended = endedTurns[msg.id],
               let runId = msg.runId ?? session?.currentRunId,
               let events = runEventsByRunId[runId] {
                ChatTurnStepsCardView(
                    events: events,
                    outcome: ended.outcome,
                    since: ended.since,
                    until: ended.until,
                    end: ended.end
                )
            }

            if let changes = msg.codeChanges, !changes.isEmpty {
                ChatCodeChangesCardView(changes: changes, branch: msg.gitBranch)
            }

            ForEach(placedPushes.byMessage[msg.id] ?? [], id: \.id) { req in
                ChatPushRequestCardView(request: req, client: connection.apiClient) {
                    Task { await refresh() }
                }
            }
            ForEach(placedPushes.afterMessage[msg.id] ?? [], id: \.id) { req in
                ChatPushRequestCardView(request: req, client: connection.apiClient) {
                    Task { await refresh() }
                }
            }
        }
    }

    // MARK: - Follow-ups Tray & Composer

    private var followupsTray: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Label("Queued (\(followups.count))", systemImage: "text.badge.plus")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.secondary)
                Spacer()
            }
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

    private var composerBar: some View {
        VStack(spacing: 0) {
            Divider()

            if isRunning {
                HStack(spacing: 8) {
                    Picker("Mid-turn mode", selection: $midTurnMode) {
                        ForEach(CompanionChatFilterLogic.MidTurnSendMode.allCases) { mode in
                            Text(mode.label).tag(mode)
                        }
                    }
                    .pickerStyle(.segmented)
                    .frame(maxWidth: 160)

                    Spacer()

                    Button(role: .destructive) {
                        Task { await stopTurn() }
                    } label: {
                        Label(stopping ? "Stopping…" : "Stop", systemImage: "stop.circle.fill")
                            .font(.caption.weight(.semibold))
                    }
                    .buttonStyle(.bordered)
                    .tint(.red)
                    .controlSize(.small)
                    .disabled(stopping)
                }
                .padding(.horizontal, 12)
                .padding(.top, 8)
            }

            if !pendingPhotos.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(pendingPhotos) { photo in
                            ZStack(alignment: .topTrailing) {
                                Image(uiImage: photo.thumbnail)
                                    .resizable()
                                    .scaledToFill()
                                    .frame(width: 58, height: 58)
                                    .clipShape(RoundedRectangle(cornerRadius: 8))
                                Button {
                                    pendingPhotos.removeAll { $0.id == photo.id }
                                } label: {
                                    Image(systemName: "xmark.circle.fill")
                                        .font(.caption)
                                        .foregroundStyle(.white, .black.opacity(0.7))
                                }
                                .offset(x: 4, y: -4)
                            }
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.top, 8)
                }
            }

            HStack(alignment: .bottom, spacing: 8) {
                Menu {
                    if CameraCaptureSheet.isCameraAvailable {
                        Button {
                            showCamera = true
                        } label: {
                            Label("Take Photo", systemImage: "camera")
                        }
                    }
                    PhotosPicker(selection: $selectedPhotoItem, matching: .images) {
                        Label("Choose Photo", systemImage: "photo.on.rectangle")
                    }
                } label: {
                    Image(systemName: "plus.circle.fill")
                        .font(.system(size: 28))
                        .foregroundStyle(.secondary)
                }
                .disabled(sending || isRunning || connection.apiClient == nil)

                TextField(
                    isRunning ? midTurnMode.placeholder : "Message…",
                    text: $draft,
                    axis: .vertical
                )
                    .lineLimit(1...5)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(.secondary.opacity(0.12), in: RoundedRectangle(cornerRadius: 18))

                Button {
                    dictation.toggle(currentDraft: draft) { updated in
                        draft = updated
                    }
                } label: {
                    Image(systemName: dictation.isListening ? "stop.circle.fill" : "mic.circle.fill")
                        .font(.system(size: 28))
                        .foregroundStyle(dictation.isListening ? Color.red : Color.secondary)
                }
                .disabled(sending)

                Button {
                    Task { await sendMessage() }
                } label: {
                    if sending {
                        ProgressView()
                            .frame(width: 30, height: 30)
                    } else {
                        Image(systemName: isRunning && midTurnMode == .steer ? "arrow.turn.up.right.circle.fill" : "arrow.up.circle.fill")
                            .font(.system(size: 30))
                    }
                }
                .disabled(sending || (draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && pendingPhotos.isEmpty) || (connection.apiClient == nil && !pendingPhotos.isEmpty))
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(.bar)
        }
    }

    private func scrollToBottom(_ proxy: ScrollViewProxy) {
        if isRunning {
            withAnimation { proxy.scrollTo("live-activity-card", anchor: .bottom) }
        } else if let last = messages.last {
            withAnimation { proxy.scrollTo(last.id, anchor: .bottom) }
        }
    }

    // MARK: - Networking

    private func refresh(silent: Bool = false) async {
        let chatRequest = API.getChat(id: chatId)
        let messagesRequest = API.listChatMessages(id: chatId, limit: 100)
        if session == nil, let cachedChat = connection.queryStore.entry(chatRequest).data {
            session = cachedChat
            title = cachedChat.title.isEmpty ? initialTitle : cachedChat.title
        }
        if messages.isEmpty, let cachedMessages = connection.queryStore.entry(messagesRequest).data {
            messages = cachedMessages.messages
        }
        guard let client = connection.apiClient else { return }

        async let chatEntry = connection.queryStore.refetch(chatRequest)
        async let msgEntry = connection.queryStore.refetch(messagesRequest)
        async let pushReq: API.PushRequestList? = try? await client.send(API.listPushRequests(id: chatId))
        async let approvalReq: API.ChatToolApprovalList? = try? await client.send(API.listChatToolApprovals(id: chatId))
        async let followupsReq: API.ChatFollowupList? = try? await client.send(API.listChatFollowups(id: chatId))

        let (chatRes, msgRes, pushes, approvals, loadedFollowups) = await (chatEntry, msgEntry, pushReq, approvalReq, followupsReq)
        if let chat = chatRes.data, let msgResp = msgRes.data {
            session = chat
            title = chat.title.isEmpty ? initialTitle : chat.title
            messages = msgResp.messages
            pushRequests = pushes?.requests ?? []
            toolApprovals = approvals?.approvals.filter { $0.state == .pending } ?? []
            followups = loadedFollowups?.followups ?? []
            errorMessage = nil

            await refreshRunEvents(client: client, chat: chat, messages: msgResp.messages)
        } else if !silent, let err = chatRes.error ?? msgRes.error {
            errorMessage = err.userMessage
        }
    }

    private func refreshRunEvents(client: APIClient, chat: API.ChatSession, messages: [API.ChatMessage]) async {
        var idsToFetch: Set<String> = []
        let liveSince = ChatTurnActivity.runningSince(for: messages)
        if chat.state == .running, let activeRunId = chat.currentRunId, !activeRunId.isEmpty {
            if let list = try? await client.send(ChatTurnActivity.liveEventsRequest(runId: activeRunId, since: liveSince)) {
                liveRunEvents = list.events
            }
            if runEventsByRunId[activeRunId] == nil {
                idsToFetch.insert(activeRunId)
            }
        } else {
            liveRunEvents = []
            if let activeRunId = chat.currentRunId, !activeRunId.isEmpty {
                idsToFetch.insert(activeRunId)
            }
        }
        let turnWindows = ChatTurnActivity.turnWindows(for: messages)
        let endedTurns = ChatTurnActivity.endedTurns(for: messages, running: chat.state == .running)
        let historical = ChatTurnActivity.historicalRunIds(
            for: messages,
            turnWindows: turnWindows,
            endedTurns: endedTurns
        )
        for id in historical where runEventsByRunId[id] == nil {
            idsToFetch.insert(id)
        }
        for runId in idsToFetch {
            if let list = try? await client.send(API.listRunEvents(id: runId)) {
                runEventsByRunId[runId] = list.events
            }
        }
    }

    private func loadPickedPhoto(_ item: PhotosPickerItem) async {
        defer { selectedPhotoItem = nil }
        do {
            guard let data = try await item.loadTransferable(type: Data.self),
                  let image = UIImage(data: data),
                  let prepared = ImageUploadHelper.prepare(image) else {
                errorMessage = "Could not load selected photo."
                return
            }
            pendingPhotos.append(prepared)
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func sendMessage(overrideText: String? = nil) async {
        if dictation.isListening { dictation.stop() }
        let rawText = (overrideText ?? draft).trimmingCharacters(in: .whitespacesAndNewlines)
        let photosToUpload = overrideText == nil ? pendingPhotos : []
        guard !rawText.isEmpty || !photosToUpload.isEmpty else { return }
        guard let client = connection.apiClient else {
            guard photosToUpload.isEmpty else {
                errorMessage = "Photos require a live connection to your Mac."
                return
            }
            if connection.offlineQueue.enqueueChatDraft(chatId: chatId, body: rawText) != nil {
                if overrideText == nil { draft = "" }
                showToast("Queued offline — will send when Mac connects")
            }
            return
        }

        sending = true
        if overrideText == nil {
            draft = ""
            pendingPhotos = []
        }
        errorMessage = nil
        defer { sending = false }

        do {
            if isRunning && overrideText == nil {
                guard photosToUpload.isEmpty else {
                    errorMessage = "Attachments can't be sent mid-turn; wait for the reply or stop it."
                    draft = rawText
                    pendingPhotos = photosToUpload
                    return
                }
                switch midTurnMode {
                case .queue:
                    let queued = try await client.send(
                        API.queueChatFollowup(id: chatId, body: API.ChatMessageEdit(body: rawText))
                    )
                    followups.append(queued)
                    showToast("Queued follow-up")
                case .steer:
                    _ = try await client.send(
                        API.steerChat(id: chatId, body: API.ChatMessageEdit(body: rawText))
                    )
                    showToast("Steered current turn")
                }
                await refresh(silent: true)
                return
            }

            var attachmentIds: [String] = []
            for photo in photosToUpload {
                let id = try await client.uploadAttachment(
                    fileName: photo.fileName,
                    mime: photo.mime,
                    data: photo.data
                )
                attachmentIds.append(id)
            }
            let bodyText = rawText.isEmpty ? "Attached photo." : rawText
            let payload = API.NewChatMessage(
                attachmentIds: attachmentIds.isEmpty ? nil : attachmentIds,
                body: bodyText
            )
            let body = try JSONEncoder().encode(payload)
            _ = try await client.request("POST", "/api/v1/chats/\(chatId)/messages", body: body)
            await refresh()
        } catch {
            if overrideText == nil {
                draft = rawText
                pendingPhotos = photosToUpload
            }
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
            await refresh(silent: true)
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func deleteFollowup(_ followupId: String) async {
        guard let client = connection.apiClient else { return }
        followups.removeAll { $0.id == followupId }
        _ = try? await client.send(API.deleteChatFollowup(id: chatId, followupId: followupId))
    }

    private func stopTurn() async {
        guard let client = connection.apiClient, !stopping else { return }
        stopping = true
        defer { stopping = false }
        _ = try? await client.request("POST", "/api/v1/chats/\(chatId)/stop")
        await refresh(silent: true)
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

import SwiftUI
import VesperCore

struct ChatScrollMessageRequest: Equatable {
    let token: Int
    let messageId: String
}

/// Tail-windowed native chat transcript (`ScrollView` + `VStack`, zero per-message web views).
/// Renders parsed `ChatMessageSegment`s, persona avatars, cards, media, proposals, and the live Work/Thinking card.
struct ChatTranscriptView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @AppStorage(ChatSuggestedPromptsPreference.enabledKey) private var showSuggestedPrompts = true
    @AppStorage(ChatSuggestedPromptsPreference.clickActionKey) private var suggestedPromptClickActionRaw = ChatSuggestedPromptsPreference.ClickAction.send.rawValue
    @AppStorage(VMDepsDisplay.dismissedReceiptsDefaultsKey) private var dismissedVMDepReceiptsRaw = ""

    let chatId: String
    let session: API.ChatSession?
    let knownPersonaNames: [String]
    var personas: [API.Persona] = []
    var harnessModels: [API.ChatHarnessModels] = []
    var scrollToMessageRequest: ChatScrollMessageRequest?
    var editLastUserMessageToken: Int = 0
    var isStopping: Bool = false
    /// True while a message submission (typed reply or prompt click) is in flight for this chat.
    var isSendingMessage: Bool = false
    /// True in narrow docked side-chat panels (`DockedChatView`) so bottom cards stack compactly.
    var isDocked: Bool = false
    /// The host pins the running turn's plan above its composer (`ChatLivePlanBar`).
    var pinsPlanBar: Bool = false
    var dockActions: ChatDockActions?
    @State private var dockFeed = ChatDockFeed()
    /// Omit inline ` ```map ` cards and placeholders because the host renders them on a main map canvas.
    var suppressInlineMaps: Bool = false
    /// Posts a reply as the person; returns the error to show, nil once it's posted.
    let onSendReply: @MainActor (String) async -> String?
    /// Stages text directly into the composer without sending (used by suggested prompt Edit).
    var onPrefillComposer: (@MainActor (String) -> Void)? = nil
    var onQuoteMessage: (@MainActor (String, String?) -> Void)? = nil
    var onOpenThread: (@MainActor (String) -> Void)? = nil
    var onForkMessage: (@MainActor (API.ChatMessage) -> Void)? = nil
    var onSaveWiki: (@MainActor (API.ChatMessage) -> Void)? = nil
    var onSecondOpinion: (@MainActor (API.ChatMessage, API.Harness, String) -> Void)? = nil
    var replyVariants: ChatReplyVariantStore = ChatReplyVariantStore()
    var onSelectReplyVariant: (@MainActor (String, Int) -> Void)? = nil
    var onEditLastUserMessage: (@MainActor (String) async -> String?)? = nil
    var onRegenerateMessage: (@MainActor (API.ChatMessage, String, String, API.Harness?, String?) async -> String?)? = nil
    var readingMessageId: String? = nil
    var onToggleReadAloud: (@MainActor (API.ChatMessage, String?, String, String) -> Void)? = nil
    var onSelectionAction: (@MainActor (API.ChatMessage, String?, ChatSelectionAction, String) -> Void)? = nil
    var onSaveAsTemplate: (@MainActor (String) -> Void)? = nil
    var onEditSchedulePrompt: (@MainActor () -> Void)? = nil
    var onMakeRecurring: (@MainActor (String) -> Void)? = nil

    @Namespace private var activityMorphNamespace
    @State private var watched: [QueryKey] = []
    @State private var parseCache = ChatParsedMessageCache()
    @State private var rowActions = ChatTranscriptRowActions()
    @State private var windowState = (chatId: "", limit: ChatTranscriptWindow.initialLimit)
    @State private var pendingPrependAnchor: String?
    @State private var isNearBottom = true
    @State private var unreadWhileScrolledUp = 0
    @State private var chatEnteredAt = Date()
    @State private var unreadScheduledTrigger: (chatId: String, messageId: String?) = ("", nil)
    @State private var dismissedSuggestedMessageId: String?
    @State private var sendingSuggestedPrompt = false
    @State private var suggestedPromptError: String?
    /// Keeps the live turn identity anchored across the brief handoff window where `getChat`
    /// flips `state == .idle` before `listChatMessages` finishes delivering the persisted reply.
    @State private var heldLiveTurn: ChHeldLiveTurn? = nil

    private var messagesRequest: APIRequest<API.ListChatMessagesResponse> {
        API.listChatMessages(id: chatId, limit: 200)
    }
    private var workflowRunsRequest: APIRequest<API.WorkflowRuns> {
        API.listChatWorkflowRuns(id: chatId)
    }
    private var canvasesRequest: APIRequest<API.ChatCanvases> {
        API.listChatCanvases(id: chatId)
    }
    private var audioRequest: APIRequest<API.ChatAudios> {
        API.listChatAudio(id: chatId)
    }
    private var videosRequest: APIRequest<API.ChatVideos> {
        API.listChatVideos(id: chatId)
    }
    private var pushRequestsRequest: APIRequest<API.PushRequestList> {
        API.listPushRequests(id: chatId)
    }
    private var asidesRequest: APIRequest<API.ChatAsideList> {
        API.listChatAsides(id: chatId)
    }
    private var vmDependenciesRequest: APIRequest<API.ChatVMDependenciesResponse> {
        API.listChatVMDependencies(id: chatId)
    }
    private var chatExecutionRequest: APIRequest<API.ChatExecution> {
        API.getChatExecution(id: chatId)
    }

    private var isRunning: Bool {
        session?.state == .running
    }

    var body: some View {
        rowActions.refresh(from: self)
        let store = context.store
        let messagesEntry = store.entry(messagesRequest)
        let messages = messagesEntry.data?.messages ?? []
        let workflowRuns = store.entry(workflowRunsRequest).data?.runs ?? []
        let canvases = store.entry(canvasesRequest).data?.canvases ?? []
        let audios = store.entry(audioRequest).data?.audio ?? []
        let videos = store.entry(videosRequest).data?.videos ?? []
        let pushes = ChatPushPlacement.place(
            store.entry(pushRequestsRequest).data?.requests ?? [],
            messages: messages,
            running: isRunning,
            currentRunId: session?.currentRunId,
            hasMore: messagesEntry.data?.hasMore ?? false
        )
        let dismissedVMDepIds = Set(enTlVmParseDismissedReceiptIds(raw: dismissedVMDepReceiptsRaw))
        let vmDepReceipts = VMDepsDisplay.placeSettledRequests(
            store.entry(vmDependenciesRequest).data?.requests ?? [],
            messages: messages,
            dismissedIds: dismissedVMDepIds,
            running: isRunning,
            currentRunId: session?.currentRunId,
            hasMore: messagesEntry.data?.hasMore ?? false
        )
        let turnWindows = ChatTurnActivity.turnWindows(for: messages)
        let endedTurns = ChatTurnActivity.endedTurns(for: messages, running: isRunning)
        let liveSince = ChatTurnActivity.runningSince(for: messages)
        let historicalRunIds = ChatTurnActivity.historicalRunIds(
            for: messages,
            turnWindows: turnWindows,
            endedTurns: endedTurns
        )
        let waitingForMessages = messages.isEmpty && (session?.messageCount ?? 0) > 0
        let asides = store.entry(asidesRequest).data?.asides ?? []
        let asidesByReply = ChatAsideLogic.asidesByReply(
            asides,
            turnWindows: turnWindows,
            running: isRunning,
            runningSince: liveSince
        )
        let liveAsides = isRunning ? ChatAsideLogic.asidesInWindow(asides, since: liveSince, until: nil) : []

        // Pre-index media by messageId once in O(M) instead of filtering per message row.
        var audiosByMessage: [String: [API.ChatAudio]] = [:]
        var orphanAudios: [API.ChatAudio] = []
        for audio in audios {
            if let messageId = audio.messageId {
                audiosByMessage[messageId, default: []].append(audio)
            } else {
                orphanAudios.append(audio)
            }
        }
        var videosByMessage: [String: [API.ChatVideo]] = [:]
        var orphanVideos: [API.ChatVideo] = []
        for video in videos {
            if let messageId = video.messageId {
                videosByMessage[messageId, default: []].append(video)
            } else {
                orphanVideos.append(video)
            }
        }

        let loadState = csTranscriptLoadState(
            hasData: messagesEntry.hasData,
            hasError: messagesEntry.error != nil,
            isEmpty: messages.isEmpty
        )
        let baseLimit = windowState.chatId == chatId ? windowState.limit : ChatTranscriptWindow.initialLimit
        let queryMessageId = context.match.query["message"]
        let findTargetId: String? = {
            guard !context.find.query.isEmpty,
                  let idx = context.find.current,
                  messages.indices.contains(idx) else { return nil }
            return messages[idx].id
        }()
        let requestedTargetId = scrollToMessageRequest?.messageId ?? queryMessageId
        let messageIds = messages.map(\.id)
        let baseEffectiveLimit = ChatTranscriptWindow.effectiveLimit(
            messageIds: messageIds,
            visibleLimit: baseLimit,
            targetMessageId: requestedTargetId
        )
        let effectiveLimit = ChatTranscriptWindow.effectiveLimit(
            messageIds: messageIds,
            visibleLimit: baseEffectiveLimit,
            targetMessageId: findTargetId
        )
        let visibleRange = ChatTranscriptWindow.visibleRange(totalCount: messages.count, visibleLimit: effectiveLimit)
        let hiddenCount = visibleRange.lowerBound
        // A turn's stored opening line draws inside its reply's row, as the work note it was.
        let workNotes = ChatWorkNoteItem.index(messages)
        let hostRunIds = context.store.entry(chatExecutionRequest).data?.hostRunIds ?? []
        let containedRunIds = context.store.entry(chatExecutionRequest).data?.containedRunIds ?? []
        let visibleMessages = visibleRange
            .filter { !workNotes.noteIds.contains(messages[$0].id) }
            .map { idx in (index: idx, message: messages[idx]) }
        let lastUserMessage = messages.last(where: { $0.role == .user })
        let lastAssistantMessage = messages.last(where: { $0.role == .assistant })
        let latestScheduledTriggerId = messages.last(where: { $0.role == .user && $0.scheduledRun != nil })?.id
        var scheduledReplyIds: Set<String> = []
        var activeScheduledTurn = false
        for msg in messages {
            if msg.role == .user {
                activeScheduledTurn = msg.scheduledRun != nil
            } else if msg.role == .assistant && activeScheduledTurn {
                scheduledReplyIds.insert(msg.id)
            }
        }
        let latchedUnreadTriggerId = unreadScheduledTrigger.chatId == chatId ? unreadScheduledTrigger.messageId : nil
        let unreadBoundaryTriggerId: String? = {
            guard let latest = latestScheduledTriggerId else { return nil }
            if (session?.unread ?? 0) > 0 { return latest }
            if latchedUnreadTriggerId == latest { return latest }
            return nil
        }()
        let canEditOrRegenerate = !isRunning && session?.archived != true
        let lastAssistantFollowsLastUser = lastUserMessage != nil
            && lastAssistantMessage != nil
            && (lastAssistantMessage?.seq ?? 0) > (lastUserMessage?.seq ?? 0)
        let sessionEntry = store.entry(API.getChat(id: chatId))
        // Short-circuit when `isRunning` is true so `ChatTranscriptView.body` never subscribes to
        // `chatStreams` during active streaming; when idle, check synchronously so the live turn
        // unmounts on the exact frame the persisted reply arrives (0 blank frames, 0 duplicates).
        let liveIdentity = chResolveLiveTurnIdentity(
            chatId: chatId,
            isRunning: isRunning,
            sessionRunId: session?.currentRunId,
            liveSince: liveSince,
            held: heldLiveTurn
        )
        let activeStream = isRunning ? nil : context.chatStreams.stream(for: chatId)
        let streamSuperseded = isRunning
            ? false
            : context.chatStreams.isSuperseded(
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
                hasData: sessionEntry.hasData,
                isFromCache: sessionEntry.isFromCache,
                isInvalidated: sessionEntry.isInvalidated,
                isFetching: sessionEntry.isFetching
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
        // Pending requests are chat-scoped. Only nest them in the reply when it
        // really ends the conversation. During live work they must stay below it.
        let inlineThreadResults = !isDocked && !showLiveTurn && !isRunning && messages.last?.role == .assistant
        let queuedFollowups = store.entry(API.listChatFollowups(id: chatId)).data?.followups ?? []
        let suggestedClickAction = ChatSuggestedPromptsPreference.ClickAction(rawValue: suggestedPromptClickActionRaw) ?? .send
        let activeSuggestions = ChatSuggestedPromptsLogic.active(
            messages: messages,
            sessionState: session?.state,
            archived: session?.archived == true,
            hasDraftText: false,
            isSending: isSendingMessage || sendingSuggestedPrompt,
            hasQueuedFollowups: !queuedFollowups.isEmpty,
            hasLivePlan: isRunning && pinsPlanBar,
            dismissedMessageId: dismissedSuggestedMessageId,
            enabled: showSuggestedPrompts
        )

        return Group {
            switch loadState {
            case .error:
                QueryErrorView(message: messagesEntry.error?.userMessage ?? "Couldn\u{2019}t load messages.") {
                    Task { await store.refetch(messagesRequest) }
                }
            case .loading:
                VStack(alignment: .leading, spacing: 14) {
                    SkeletonBar(height: 22)
                    SkeletonBar(height: 64)
                    SkeletonBar(height: 44)
                }
                .padding(24)
                .frame(maxWidth: 820, maxHeight: .infinity, alignment: .topLeading)
            case .ready:
                ScrollViewReader { proxy in
                    ScrollView {
                        // Regular VStack over the bounded tail window (initialLimit = 30):
                        // gives .defaultScrollAnchor(.bottom) exact MarkdownTextView heights on
                        // pass 1 so switching to an active running chat cannot blank the viewport.
                        VStack(alignment: .leading, spacing: dockActions == nil ? 14 : 20) {
                            if hiddenCount > 0 {
                                earlierMessagesButton(hiddenCount: hiddenCount) {
                                    let anchorId = visibleMessages.first?.message.id
                                    let nextLimit = ChatTranscriptWindow.expandedLimit(
                                        currentLimit: effectiveLimit,
                                        totalCount: messages.count
                                    )
                                    windowState = (chatId: chatId, limit: nextLimit)
                                    pendingPrependAnchor = anchorId
                                }
                            }

                            let chatAvatarSize = theme.chatAvatarSize.resolved(docked: isDocked)

                            if hiddenCount == 0 && !pushes.leading.isEmpty {
                                ChatPushRequestStackView(requests: pushes.leading, avatarSize: chatAvatarSize)
                            }

                            ForEach(visibleMessages, id: \.message.id) { item in
                                let idx = item.index
                                let message = item.message
                                let nextBody = idx + 1 < messages.count ? messages[idx + 1].bodyMd : nil
                                let isUser = message.role == .user
                                let isLastUser = canEditOrRegenerate && message.id == lastUserMessage?.id && message.scheduledRun == nil
                                let isLastAssistant = canEditOrRegenerate && lastAssistantFollowsLastUser && lastUserMessage?.scheduledRun == nil && message.id == lastAssistantMessage?.id
                                let isLatestScheduledBoundary = isUser && message.scheduledRun != nil && message.id == unreadBoundaryTriggerId
                                let isScheduledReply = message.role == .assistant && scheduledReplyIds.contains(message.id)
                                let variantState: (items: [ChatReplyVariant], activeIndex: Int)? = {
                                    guard message.role == .assistant,
                                          message.id == lastAssistantMessage?.id,
                                          lastAssistantFollowsLastUser,
                                          let uId = lastUserMessage?.id else { return nil }
                                    let live = ChatReplyVariant(
                                        id: message.id,
                                        bodyMd: message.bodyMd,
                                        model: message.model,
                                        harness: message.harness?.rawValue,
                                        createdAt: message.createdAt
                                    )
                                    let resolved = replyVariants.variants(chatId: chatId, userMessageId: uId, liveReply: live)
                                    return resolved.items.count > 1 ? resolved : nil
                                }()
                                let activeVariant = variantState.map { $0.items[$0.activeIndex] }
                                let effectiveBodyMd = activeVariant?.bodyMd ?? message.bodyMd
                                let parsed = parseCache.parsed(
                                    messageId: activeVariant?.id ?? message.id,
                                    bodyMd: effectiveBodyMd,
                                    extractSources: !isUser,
                                    knownPersonaNames: knownPersonaNames,
                                    suppressInlineMaps: suppressInlineMaps
                                )
                                let persona = message.persona ?? session?.persona
                                let speakerName = persona?.name ?? session?.agent.name ?? "Assistant"
                                let isFindCurrent = !context.find.query.isEmpty && context.find.current == idx
                                let isLastMessage = idx == messages.count - 1
                                ChatMessageRowView(
                                    chatId: chatId,
                                    message: message,
                                    displayedBodyMd: effectiveBodyMd,
                                    parsed: parsed,
                                    nextMessageBody: nextBody,
                                    personaId: persona?.id,
                                    speakerName: speakerName,
                                    isRunning: isRunning,
                                    isLastUserMessage: isLastUser,
                                    isLastAssistantMessage: isLastAssistant,
                                    lastUserMessageId: lastUserMessage?.id,
                                    lastUserMessageBody: lastUserMessage?.bodyMd,
                                    variants: variantState?.items ?? [],
                                    activeVariantIndex: variantState?.activeIndex ?? 0,
                                    workNotes: workNotes.byReply[message.id] ?? [],
                                    turnWindow: turnWindows[message.id],
                                    endedTurn: endedTurns[message.id],
                                    workflowRuns: parsed.hasWorkflowRunSegment ? workflowRuns : [],
                                    pushes: pushes.byMessage[message.id] ?? [],
                                    showsThreadResults: isLastMessage && inlineThreadResults,
                                    canvases: parsed.hasCanvasSegment ? canvases : [],
                                    audios: audiosByMessage[message.id] ?? [],
                                    videos: videosByMessage[message.id] ?? [],
                                    vmDepReceipts: vmDepReceipts.byMessage[message.id] ?? [],
                                    personas: personas,
                                    harnessModels: harnessModels,
                                    findRow: idx,
                                    morphNamespace: isLastMessage && isNearBottom && !reduceMotion ? activityMorphNamespace : nil,
                                    actions: rowActions,
                                    actionsPresent: rowActions.present,
                                    editRequestToken: isLastUser ? editLastUserMessageToken : 0,
                                    isReadingAloud: readingMessageId == message.id,
                                    isLatestScheduledBoundary: isLatestScheduledBoundary,
                                    isScheduledReply: isScheduledReply,
                                    isHostRun: ccChatExecIsHostRun(runId: message.runId, hostRunIds: hostRunIds),
                                    isContainedRun: ccChatExecIsContainedRun(runId: message.runId, containedRunIds: containedRunIds),
                                    suppressInlineMaps: suppressInlineMaps,
                                    avatarSize: chatAvatarSize,
                                    onDismissVMDepReceipt: dismissVMDepReceipt,
                                    onScrollToSelf: {
                                        withAnimation(.easeOut(duration: 0.2)) {
                                            proxy.scrollTo(message.id, anchor: .top)
                                        }
                                    }
                                )
                                .equatable()
                                .overlay(
                                    RoundedRectangle(cornerRadius: 10)
                                        .stroke(isFindCurrent ? theme.palette.accent : .clear, lineWidth: 1.5)
                                        .padding(-4)
                                )
                                .id(message.id)

                                if let asked = asidesByReply[message.id] {
                                    ChatReplyAsidesView(parentChatId: chatId, asides: asked, speakerName: speakerName)
                                }
                                if message.role != .assistant, let placed = pushes.byMessage[message.id] {
                                    ChatPushRequestStackView(
                                        requests: placed,
                                        avatarSize: chatAvatarSize,
                                        liveRunId: message.runId,
                                        liveSince: turnWindows[message.id]?.since
                                    )
                                }
                                if let placed = pushes.afterMessage[message.id] {
                                    ChatPushRequestStackView(requests: placed, avatarSize: chatAvatarSize)
                                }
                                if let afterReceipts = vmDepReceipts.afterMessage[message.id], !afterReceipts.isEmpty {
                                    ChatVMDependencyReceiptChipsView(
                                        requests: afterReceipts,
                                        onDismiss: dismissVMDepReceipt
                                    )
                                }
                            }

                            // Unattached generated media (not linked to a specific message)
                            ForEach(orphanAudios, id: \.id) { audio in
                                ChatAudioCardView(chatId: chatId, audio: audio)
                            }
                            ForEach(orphanVideos, id: \.id) { video in
                                ChatVideoCardView(chatId: chatId, video: video)
                            }

                            let visibleWorkflowMessageIds = Set(
                                visibleMessages.compactMap { item -> String? in
                                    let msg = item.message
                                    return msg.bodyMd.contains("```workflow-run") ? msg.id : nil
                                }
                            )
                            let anchoredRunIds = Set(
                                workflowRuns.compactMap { run -> String? in
                                    if let msgId = run.messageId, visibleWorkflowMessageIds.contains(msgId) {
                                        return run.id
                                    }
                                    return nil
                                }
                            )
                            let unanchoredWorkflowRuns = WorkflowsLogic.unanchoredRuns(
                                in: workflowRuns,
                                anchoredRunIds: anchoredRunIds
                            )
                            ForEach(unanchoredWorkflowRuns, id: \.id) { run in
                                VStack(alignment: .leading, spacing: 6) {
                                    if run.state == .waiting {
                                        HStack(spacing: 6) {
                                            Text("Workflow Gate Raised")
                                                .font(.system(size: 11, weight: .semibold))
                                                .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                                            Text("· Started in this chat")
                                                .font(.system(size: 11))
                                                .foregroundStyle(theme.palette.tertiaryText)
                                        }
                                    }
                                    ChatWorkflowRunCardView(chatId: chatId, directRun: run)
                                }
                                .id("workflow-run-\(run.id)")
                            }

                            if !pushes.trailing.isEmpty {
                                ChatPushRequestStackView(
                                    requests: pushes.trailing,
                                    avatarSize: chatAvatarSize,
                                    liveRunId: showLiveTurn ? effectiveLiveRunId : nil,
                                    liveSince: showLiveTurn ? effectiveLiveSince : nil
                                )
                            }
                            if !vmDepReceipts.trailing.isEmpty {
                                ChatVMDependencyReceiptChipsView(
                                    requests: vmDepReceipts.trailing,
                                    onDismiss: dismissVMDepReceipt
                                )
                            }

                            VStack(alignment: .leading, spacing: 18) {
                                if showLiveTurn {
                                    ChatLiveActivityCardView(
                                        chatId: chatId,
                                        runId: effectiveLiveRunId,
                                        since: effectiveLiveSince,
                                        waitingForMessages: waitingForMessages,
                                        speaker: session?.speaker ?? session?.persona,
                                        personas: personas,
                                        fallbackSpeakerName: session?.agent.name ?? "Assistant",
                                        isStopping: isStopping,
                                        isSettling: !isRunning,
                                        pinsPlanBar: pinsPlanBar,
                                        dockFeed: dockActions == nil ? nil : dockFeed,
                                        suppressInlineMaps: suppressInlineMaps,
                                        hasLivePushRequest: !pushes.live.isEmpty || pushes.trailing.contains { $0.state == .staging },
                                        morphId: effectiveLiveSince.map { "turn-card-\($0)" },
                                        morphNamespace: dockActions == nil ? activityMorphNamespace : nil,
                                        avatarSize: chatAvatarSize,
                                        chatEnteredAt: chatEnteredAt,
                                        onLiveTextGrowth: {
                                            guard csScrollShouldAutoScrollWhileStreaming(
                                                isNearBottom: isNearBottom,
                                                isActiveTab: context.isActiveTab
                                            ) else { return }
                                            proxy.scrollTo("transcript-bottom", anchor: .bottom)
                                        }
                                    )
                                    .transition(.asymmetric(
                                        insertion: reduceMotion ? .opacity : .opacity.combined(with: .scale(scale: 0.985, anchor: .top)),
                                        removal: .identity
                                    ))
                                    .id("live-activity")
                                    if isRunning {
                                        ChatLiveAsidesView(parentChatId: chatId, asides: liveAsides)
                                    }
                                }
                            }
                            // Animate turn start only; handoff to the persisted row must unmount
                            // synchronously on the swap frame so streamed text never ghosts twice.
                            .animation(showLiveTurn && !reduceMotion ? .spring(response: 0.34, dampingFraction: 0.86) : nil, value: showLiveTurn)
                            if !pushes.live.isEmpty {
                                ChatPushRequestStackView(
                                    requests: pushes.live,
                                    avatarSize: chatAvatarSize,
                                    liveRunId: effectiveLiveRunId,
                                    liveSince: effectiveLiveSince
                                )
                            }
                            if !vmDepReceipts.live.isEmpty {
                                ChatVMDependencyReceiptChipsView(
                                    requests: vmDepReceipts.live,
                                    onDismiss: dismissVMDepReceipt
                                )
                                .padding(.leading, chatAvatarSize.points + chatAvatarSize.gutterSpacing)
                            }

                            if let sessionError = session?.error, !sessionError.isEmpty, session?.state == .failed {
                                failedBanner(sessionError)
                            }

                            VStack(alignment: .leading, spacing: 8) {
                                if !inlineThreadResults {
                                    ChatGoalThreadSlot(chatId: chatId, personas: personas, harnessModels: harnessModels)
                                    ChatTranscriptProposalsSlot(chatId: chatId, canvases: isDocked ? canvases : [])
                                }

                                if let suggestedPromptError {
                                    HStack(spacing: 8) {
                                        Image(systemName: "exclamationmark.triangle.fill")
                                            .imageScale(.small)
                                        Text(suggestedPromptError)
                                            .lineLimit(2)
                                        Spacer(minLength: 4)
                                        Button("Dismiss") {
                                            self.suggestedPromptError = nil
                                        }
                                        .buttonStyle(.plain)
                                        .foregroundStyle(theme.palette.secondaryText)
                                    }
                                    .font(.system(size: theme.pointSize(.small)))
                                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                                    .padding(.horizontal, 12)
                                    .padding(.vertical, 8)
                                    .background(
                                        theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.12)),
                                        in: RoundedRectangle(cornerRadius: 8)
                                    )
                                }

                                Group {
                                    if let activeSuggestions {
                                        ChatSuggestedPromptsRailView(
                                            items: activeSuggestions.items,
                                            clickAction: suggestedClickAction,
                                            docked: isDocked,
                                            disabled: isSendingMessage || sendingSuggestedPrompt,
                                            onSend: { item in
                                                sendSuggestedPrompt(item, messageId: activeSuggestions.messageId)
                                            },
                                            onPrefill: { item in
                                                onPrefillComposer?(item.prompt)
                                            },
                                            onDismiss: {
                                                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.14)) {
                                                    dismissedSuggestedMessageId = activeSuggestions.messageId
                                                }
                                            }
                                        )
                                        .transition(reduceMotion ? .opacity : .opacity.combined(with: .move(edge: .bottom)))
                                    }
                                }
                                .animation(reduceMotion ? nil : .easeOut(duration: 0.16), value: activeSuggestions?.messageId)

                                Color.clear.frame(height: 1).id("transcript-bottom")
                            }
                            .padding(.leading, isDocked ? 0 : chatAvatarSize.bodyLeadingInset)
                        }
                        .padding(.vertical, dockActions == nil ? 20 : 30)
                        .frame(maxWidth: dockActions == nil ? 812 : 768, alignment: .leading)
                        .padding(.horizontal, 24)
                        .frame(maxWidth: .infinity)
                    }
                    .defaultScrollAnchor(.bottom)
                    .defaultScrollAnchor(dockActions == nil ? .bottom : .top, for: .alignment)
                    .onScrollGeometryChange(for: Bool.self) { geo in
                        if geo.contentSize.height + geo.contentInsets.bottom <= geo.containerSize.height {
                            return true
                        }
                        let distance = csScrollDistanceFromBottom(
                            contentHeight: geo.contentSize.height,
                            containerHeight: geo.containerSize.height,
                            contentOffsetY: geo.contentOffset.y,
                            contentInsetBottom: geo.contentInsets.bottom
                        )
                        return ChatScrollLockLogic.isNearBottom(distanceFromBottom: distance)
                    } action: { _, near in
                        if isNearBottom != near {
                            isNearBottom = near
                        }
                        if near && unreadWhileScrolledUp > 0 {
                            unreadWhileScrolledUp = 0
                        }
                    }
                    .overlay(alignment: .bottom) {
                        if !isNearBottom && !messages.isEmpty {
                            ChatJumpToBottomPill(
                                label: ChatScrollLockLogic.jumpPillLabel(
                                    unreadReplies: unreadWhileScrolledUp,
                                    isRunning: isRunning
                                ),
                                hasUnread: unreadWhileScrolledUp > 0,
                                isRunning: isRunning
                            ) {
                                unreadWhileScrolledUp = 0
                                isNearBottom = true
                                withAnimation(.easeOut(duration: 0.2)) {
                                    proxy.scrollTo("transcript-bottom", anchor: .bottom)
                                }
                            }
                            .padding(.bottom, 12)
                            .transition(reduceMotion ? .opacity : .move(edge: .bottom).combined(with: .opacity))
                        }
                    }
                    .animation(reduceMotion ? nil : .easeOut(duration: 0.16), value: isNearBottom)
                    .onChange(of: effectiveLimit) { _, _ in
                        guard let anchorId = pendingPrependAnchor else { return }
                        pendingPrependAnchor = nil
                        var transaction = Transaction()
                        transaction.disablesAnimations = true
                        withTransaction(transaction) {
                            proxy.scrollTo(anchorId, anchor: .top)
                        }
                    }
                    .onChange(of: messages.count) { oldCount, newCount in
                        guard windowState.chatId == chatId else { return }
                        let adjusted = ChatTranscriptWindow.adjustedLimitForAppend(
                            currentLimit: windowState.limit,
                            previousCount: oldCount,
                            newCount: newCount
                        )
                        if adjusted != windowState.limit {
                            windowState = (chatId: chatId, limit: adjusted)
                        }
                    }
                    .onChange(of: chatId) { _, _ in
                        chatEnteredAt = Date()
                        dismissedSuggestedMessageId = nil
                        suggestedPromptError = nil
                        heldLiveTurn = nil
                    }
                    .onChange(of: isSendingMessage) { _, sending in
                        if sending {
                            suggestedPromptError = nil
                        }
                    }
                    .onChange(of: activeSuggestions?.messageId) { _, newId in
                        guard newId != nil,
                              csScrollShouldAutoScrollWhileStreaming(
                                  isNearBottom: isNearBottom,
                                  isActiveTab: context.isActiveTab
                              ) else { return }
                        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.2)) {
                            proxy.scrollTo("transcript-bottom", anchor: .bottom)
                        }
                    }
                    .onChange(
                        of: chLiveTurnReconcileKey(
                            chatId: chatId,
                            sessionState: session?.state.rawValue ?? "",
                            runId: session?.currentRunId ?? "",
                            messageCount: Int64(messages.count),
                            lastMessageId: messages.last?.id ?? "",
                            lastMessageBodyLen: Int64(messages.last?.bodyMd.count ?? 0),
                            showLiveTurn: showLiveTurn,
                            sessionAuthoritative: sessionAuthoritative,
                            messagesAuthoritative: messagesAuthoritative
                        ),
                        initial: true
                    ) { _, _ in
                        heldLiveTurn = liveReconcile.nextHeld
                        context.chatStreams.reconcile(
                            chatId: chatId,
                            runId: effectiveLiveRunId,
                            isRunning: isRunning,
                            messages: messages,
                            isAuthoritative: sessionAuthoritative,
                            messagesAuthoritative: messagesAuthoritative
                        )
                    }
                    .onChange(of: messages.last?.id) { oldId, lastId in
                        guard oldId != nil, lastId != nil else { return }
                        let lastRole = messages.last?.role
                        let isUser = lastRole == .user
                        if csScrollShouldAutoScrollOnNewMessage(
                            isNearBottom: isNearBottom,
                            isUserMessage: isUser,
                            isActiveTab: context.isActiveTab
                        ) {
                            unreadWhileScrolledUp = 0
                            withAnimation(.easeOut(duration: 0.2)) {
                                proxy.scrollTo("transcript-bottom", anchor: .bottom)
                            }
                        } else if lastRole == .assistant {
                            unreadWhileScrolledUp += 1
                        }
                    }
                    .onChange(of: isRunning) { wasRunning, running in
                        if running {
                            let lastIsUser = messages.last?.role == .user
                            if csScrollShouldAutoScrollOnRunningStart(
                                isNearBottom: isNearBottom,
                                lastMessageIsUser: lastIsUser,
                                isActiveTab: context.isActiveTab
                            ) {
                                withAnimation(.easeOut(duration: 0.2)) {
                                    proxy.scrollTo("transcript-bottom", anchor: .bottom)
                                }
                            }
                        } else if wasRunning {
                            context.chatStreams.reconcile(
                                chatId: chatId,
                                runId: effectiveLiveRunId,
                                isRunning: false,
                                messages: messages,
                                isAuthoritative: true,
                                messagesAuthoritative: messagesAuthoritative
                            )
                            let finishedRunId = effectiveLiveRunId ?? messages.last(where: { $0.runId != nil })?.runId
                            if let finishedRunId, !finishedRunId.isEmpty {
                                Task { _ = await context.store.refetch(API.listRunEvents(id: finishedRunId)) }
                            }
                        }
                    }
                    .task(id: historicalRunIds) {
                        for runId in historicalRunIds {
                            context.store.load(API.listRunEvents(id: runId))
                        }
                    }
                    .task(id: queryMessageId) {
                        guard let targetMsg = queryMessageId, !targetMsg.isEmpty else { return }
                        if effectiveLimit > baseLimit {
                            windowState = (chatId: chatId, limit: effectiveLimit)
                        }
                        proxy.scrollTo(targetMsg, anchor: .center)
                    }
                    .onChange(of: scrollToMessageRequest) { _, request in
                        guard let request, !request.messageId.isEmpty else { return }
                        if effectiveLimit > baseLimit {
                            windowState = (chatId: chatId, limit: effectiveLimit)
                        }
                        withAnimation(.easeOut(duration: 0.2)) {
                            proxy.scrollTo(request.messageId, anchor: .center)
                        }
                    }
                    .onChange(of: context.navigationToken) { _, _ in
                        guard context.match.params["id"] == chatId,
                              (context.match.query["message"] ?? "").isEmpty else { return }
                        Task {
                            _ = await context.store.refetch(API.listChatToolApprovals(id: chatId))
                            _ = await context.store.refetch(API.listConnectorApprovals(id: chatId))
                            _ = await context.store.refetch(API.listApiSecretApprovals(id: chatId))
                            _ = await context.store.refetch(API.listChatVMDependencies(id: chatId))
                            _ = await context.store.refetch(API.listConnectorProposals(id: chatId))
                            _ = await context.store.refetch(workflowRunsRequest)
                        }
                        withAnimation(.easeOut(duration: 0.2)) {
                            proxy.scrollTo("transcript-bottom", anchor: .bottom)
                        }
                    }
                    .onChange(of: messages.map { "\($0.id):\($0.bodyMd.count)" }, initial: true) { _, _ in
                        context.find.texts = messages.map(\.bodyMd)
                    }
                    .onChange(of: "\(chatId)|\(session?.unread ?? 0)|\(latestScheduledTriggerId ?? "")|\(lastUserMessage?.id ?? "")", initial: true) { _, _ in
                        if unreadScheduledTrigger.chatId != chatId {
                            unreadScheduledTrigger = (chatId: chatId, messageId: nil)
                        }
                        if (session?.unread ?? 0) > 0, let latest = latestScheduledTriggerId {
                            unreadScheduledTrigger = (chatId: chatId, messageId: latest)
                        } else if let latest = latestScheduledTriggerId,
                                  let lastUser = lastUserMessage,
                                  lastUser.id != latest,
                                  lastUser.scheduledRun == nil {
                            // Clear latched NEW pill once the user sends a follow-up after the run.
                            unreadScheduledTrigger = (chatId: chatId, messageId: nil)
                        }
                    }
                    .onChange(of: context.find.current) { _, idx in
                        guard let idx, messages.indices.contains(idx) else { return }
                        let targetId = messages[idx].id
                        let requiredLimit = ChatTranscriptWindow.effectiveLimit(
                            messageIds: messages.map(\.id),
                            visibleLimit: baseLimit,
                            targetMessageId: targetId
                        )
                        if requiredLimit > baseLimit {
                            windowState = (chatId: chatId, limit: requiredLimit)
                        }
                        withAnimation(.easeOut(duration: 0.2)) {
                            proxy.scrollTo(targetId, anchor: .center)
                        }
                    }
                }
                .id(chatId)
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if let dockActions, showLiveTurn || isRunning {
                let turn = ChatDockFeed.Turn(chatId: chatId, runId: effectiveLiveRunId, since: effectiveLiveSince)
                let dock = ChatActivityDock(
                    feed: dockFeed, turn: turn, stopping: isStopping, settling: !isRunning,
                    onStop: dockActions.stop, onChanges: { dockActions.model.toggleChanges(ChatChangeTarget(runId: $0, liveSince: turn.since)) }, onInspect: dockActions.inspect
                )
                Group {
                    if let id = turn.morphID, !reduceMotion, isNearBottom {
                        dock.matchedGeometryEffect(id: id, in: activityMorphNamespace)
                    } else {
                        dock
                    }
                }
                .frame(maxWidth: 768)
                .padding(.horizontal, 24)
                .frame(maxWidth: .infinity)
                .background(theme.palette.background)
                .transition(.opacity)
            }
        }
        .animation(dockActions != nil && isNearBottom && !reduceMotion && !showLiveTurn
            ? .spring(response: 0.34, dampingFraction: 0.9) : nil, value: showLiveTurn)
        .onChange(of: chatId) { _, _ in
            parseCache.removeAll()
            pendingPrependAnchor = nil
            isNearBottom = true
            unreadWhileScrolledUp = 0
        }
        .task(id: chatId) { watch() }
        .task(id: pollId) { await pollWhileActive() }
        .onDisappear {
            for key in watched { context.store.stopObserving(key) }
            watched = []
        }
    }

    private func earlierMessagesButton(hiddenCount: Int, action: @escaping () -> Void) -> some View {
        let p = theme.palette
        return HStack {
            Spacer(minLength: 0)
            Button(action: action) {
                HStack(spacing: 6) {
                    Image(systemName: "arrow.up")
                        .imageScale(.small)
                    Text(ChatTranscriptWindow.earlierButtonLabel(hiddenCount: hiddenCount))
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                }
                .foregroundStyle(p.secondaryText)
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(p.surface, in: Capsule())
                .overlay(Capsule().stroke(p.border))
            }
            .buttonStyle(.plain)
            Spacer(minLength: 0)
        }
    }

    private func failedBanner(_ message: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            Text(message)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            Spacer(minLength: 8)
        }
        .padding(12)
        .background(
            theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.12)),
            in: RoundedRectangle(cornerRadius: 10)
        )
    }

    // MARK: - Observation & Polling

    private var pollId: String {
        "\(chatId)|\(isRunning)|\(hasAnsweringAside)|\(hasActiveWorkflowRun)"
    }

    /// An aside can still be answering after the reply it asked about has finished.
    private var hasAnsweringAside: Bool {
        context.store.entry(asidesRequest).data?.asides.contains { $0.state == .running } ?? false
    }

    /// Keep chat workflow cards and approval gates live while any workflow run in this chat is active.
    private var hasActiveWorkflowRun: Bool {
        context.store.entry(workflowRunsRequest).data?.runs.contains { WorkflowsLogic.runActive($0.state) } ?? false
    }

    private func dismissVMDepReceipt(_ requestId: String) {
        let existing = enTlVmParseDismissedReceiptIds(raw: dismissedVMDepReceiptsRaw)
        let updated = VMDepsDisplay.addingDismissedReceiptId(requestId, to: existing)
        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.16)) {
            dismissedVMDepReceiptsRaw = VMDepsDisplay.encodeDismissedReceiptIds(updated)
        }
    }

    private func watch() {
        let store = context.store
        for key in watched { store.stopObserving(key) }
        var keys: [QueryKey] = []

        func track<V: Sendable>(_ req: APIRequest<V>) {
            store.observe(req)
            store.load(req)
            keys.append(req.key)
        }

        track(messagesRequest)
        track(workflowRunsRequest)
        track(canvasesRequest)
        track(audioRequest)
        track(videosRequest)
        track(pushRequestsRequest)
        track(asidesRequest)
        track(vmDependenciesRequest)
        track(chatExecutionRequest)
        watched = keys
    }

    private func pollWhileActive() async {
        guard isRunning || hasAnsweringAside || hasActiveWorkflowRun else { return }
        while !Task.isCancelled {
            // Workflow runs advance asynchronously on the runner (2s cadence matches WorkflowRunScreen);
            // chat turns stream over SSE so keep a calm 5s fallback when no workflow is active.
            let interval: Duration = hasActiveWorkflowRun ? .seconds(2) : .seconds(5)
            try? await Task.sleep(for: interval)
            guard !Task.isCancelled else { return }
            guard context.isActiveTab else { continue }
            if isRunning {
                _ = await context.store.refetch(API.getChat(id: chatId))
                _ = await context.store.refetch(messagesRequest)
                _ = await context.store.refetch(API.listChatFollowups(id: chatId))
            }
            if hasAnsweringAside {
                _ = await context.store.refetch(asidesRequest)
            }
            if hasActiveWorkflowRun {
                _ = await context.store.refetch(workflowRunsRequest)
            }
        }
    }

    private func sendSuggestedPrompt(_ item: API.ChatSuggestedPrompt, messageId: String) {
        guard !sendingSuggestedPrompt, !isSendingMessage else { return }
        sendingSuggestedPrompt = true
        suggestedPromptError = nil
        let originChatId = chatId
        Task {
            defer { sendingSuggestedPrompt = false }
            if let err = await onSendReply(item.prompt) {
                if chatId == originChatId {
                    suggestedPromptError = err
                }
            } else if chatId == originChatId {
                dismissedSuggestedMessageId = messageId
            }
        }
    }
}

// MARK: - Isolated Message Row

/// The transcript host's callbacks, refreshed on every transcript pass. Rows are `Equatable` on
/// their data alone and skip re-evaluating when it hasn't changed, so a row can be showing a body
/// from an older pass; calling through this box always reaches the host's newest callbacks
/// (which capture state like the active persona).
@MainActor
final class ChatTranscriptRowActions {
    struct Present: OptionSet, Equatable {
        let rawValue: Int
        static let quoteMessage = Present(rawValue: 1 << 0)
        static let openThread = Present(rawValue: 1 << 1)
        static let forkMessage = Present(rawValue: 1 << 2)
        static let saveWiki = Present(rawValue: 1 << 3)
        static let secondOpinion = Present(rawValue: 1 << 4)
        static let selectReplyVariant = Present(rawValue: 1 << 5)
        static let editLastUserMessage = Present(rawValue: 1 << 6)
        static let regenerateMessage = Present(rawValue: 1 << 7)
        static let toggleReadAloud = Present(rawValue: 1 << 8)
        static let selectionAction = Present(rawValue: 1 << 9)
        static let saveAsTemplate = Present(rawValue: 1 << 10)
        static let editSchedulePrompt = Present(rawValue: 1 << 11)
        static let makeRecurring = Present(rawValue: 1 << 12)
        static let changes = Present(rawValue: 1 << 13)
    }

    private var host: ChatTranscriptView?
    private(set) var present: Present = []

    /// Called at the top of the transcript's body. The box is not observable, so this never
    /// invalidates a view.
    func refresh(from host: ChatTranscriptView) {
        self.host = host
        var present: Present = []
        if host.onQuoteMessage != nil { present.insert(.quoteMessage) }
        if host.onOpenThread != nil { present.insert(.openThread) }
        if host.onForkMessage != nil { present.insert(.forkMessage) }
        if host.onSaveWiki != nil { present.insert(.saveWiki) }
        if host.onSecondOpinion != nil { present.insert(.secondOpinion) }
        if host.onSelectReplyVariant != nil { present.insert(.selectReplyVariant) }
        if host.onEditLastUserMessage != nil { present.insert(.editLastUserMessage) }
        if host.onRegenerateMessage != nil { present.insert(.regenerateMessage) }
        if host.onToggleReadAloud != nil { present.insert(.toggleReadAloud) }
        if host.onSelectionAction != nil { present.insert(.selectionAction) }
        if host.onSaveAsTemplate != nil { present.insert(.saveAsTemplate) }
        if host.onEditSchedulePrompt != nil { present.insert(.editSchedulePrompt) }
        if host.onMakeRecurring != nil { present.insert(.makeRecurring) }
        if host.dockActions != nil { present.insert(.changes) }
        self.present = present
    }

    var reviewModel: ChatScreenModel? { host?.dockActions?.model }

    var sendReply: @MainActor (String) async -> String? {
        { [weak self] body in
            guard let host = self?.host else { return "This chat is no longer open." }
            return await host.onSendReply(body)
        }
    }
    var quoteMessage: (@MainActor (String, String?) -> Void)? {
        guard present.contains(.quoteMessage) else { return nil }
        return { [weak self] body, mention in
            self?.host?.onQuoteMessage?(body, mention)
        }
    }
    var openThread: (@MainActor (String) -> Void)? {
        guard present.contains(.openThread) else { return nil }
        return { [weak self] messageId in
            self?.host?.onOpenThread?(messageId)
        }
    }
    var forkMessage: (@MainActor (API.ChatMessage) -> Void)? {
        guard present.contains(.forkMessage) else { return nil }
        return { [weak self] message in
            self?.host?.onForkMessage?(message)
        }
    }
    var saveWiki: (@MainActor (API.ChatMessage) -> Void)? {
        guard present.contains(.saveWiki) else { return nil }
        return { [weak self] message in
            self?.host?.onSaveWiki?(message)
        }
    }
    var secondOpinion: (@MainActor (API.ChatMessage, API.Harness, String) -> Void)? {
        guard present.contains(.secondOpinion) else { return nil }
        return { [weak self] message, harness, model in
            self?.host?.onSecondOpinion?(message, harness, model)
        }
    }
    var selectReplyVariant: (@MainActor (String, Int) -> Void)? {
        guard present.contains(.selectReplyVariant) else { return nil }
        return { [weak self] userMessageId, index in
            self?.host?.onSelectReplyVariant?(userMessageId, index)
        }
    }
    var editLastUserMessage: (@MainActor (String) async -> String?)? {
        guard present.contains(.editLastUserMessage) else { return nil }
        return { [weak self] body in
            guard let edit = self?.host?.onEditLastUserMessage else { return nil }
            return await edit(body)
        }
    }
    var regenerateMessage: (@MainActor (API.ChatMessage, String, String, API.Harness?, String?) async -> String?)? {
        guard present.contains(.regenerateMessage) else { return nil }
        return { [weak self] reply, userMessageId, userBody, harness, model in
            guard let regenerate = self?.host?.onRegenerateMessage else { return nil }
            return await regenerate(reply, userMessageId, userBody, harness, model)
        }
    }
    var toggleReadAloud: (@MainActor (API.ChatMessage, String?, String, String) -> Void)? {
        guard present.contains(.toggleReadAloud) else { return nil }
        return { [weak self] message, personaId, speakerName, bodyMd in
            self?.host?.onToggleReadAloud?(message, personaId, speakerName, bodyMd)
        }
    }
    var selectionAction: (@MainActor (API.ChatMessage, String?, ChatSelectionAction, String) -> Void)? {
        guard present.contains(.selectionAction) else { return nil }
        return { [weak self] message, speaker, action, excerpt in
            self?.host?.onSelectionAction?(message, speaker, action, excerpt)
        }
    }
    var saveAsTemplate: (@MainActor (String) -> Void)? {
        guard present.contains(.saveAsTemplate) else { return nil }
        return { [weak self] body in
            self?.host?.onSaveAsTemplate?(body)
        }
    }
    var editSchedulePrompt: (@MainActor () -> Void)? {
        guard present.contains(.editSchedulePrompt) else { return nil }
        return { [weak self] in
            self?.host?.onEditSchedulePrompt?()
        }
    }
    var makeRecurring: (@MainActor (String) -> Void)? {
        guard present.contains(.makeRecurring) else { return nil }
        return { [weak self] body in
            self?.host?.onMakeRecurring?(body)
        }
    }
}

private struct ChatMessageRowView: View, Equatable {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let message: API.ChatMessage
    let displayedBodyMd: String
    let parsed: ParsedChatMessage
    let nextMessageBody: String?
    let personaId: String?
    let speakerName: String
    let isRunning: Bool
    let isLastUserMessage: Bool
    let isLastAssistantMessage: Bool
    let lastUserMessageId: String?
    let lastUserMessageBody: String?
    let variants: [ChatReplyVariant]
    let activeVariantIndex: Int
    /// This reply's turn's stored work notes, drawn between its header and the answer.
    var workNotes: [ChatWorkNoteItem] = []
    let turnWindow: ChatTurnWindow?
    let endedTurn: ChatEndedTurn?
    let workflowRuns: [API.WorkflowRun]
    var pushes: [API.PushRequest] = []
    var showsThreadResults = false
    let canvases: [API.ChatCanvasSummary]
    let audios: [API.ChatAudio]
    let videos: [API.ChatVideo]
    var vmDepReceipts: [API.VMDependencyRequest] = []
    let personas: [API.Persona]
    let harnessModels: [API.ChatHarnessModels]
    let findRow: Int
    var morphNamespace: Namespace.ID? = nil
    let actions: ChatTranscriptRowActions
    /// Which callbacks the host provides, as of this pass: rows hide buttons for missing ones.
    let actionsPresent: ChatTranscriptRowActions.Present
    var editRequestToken: Int = 0
    let isReadingAloud: Bool
    let isLatestScheduledBoundary: Bool
    let isScheduledReply: Bool
    /// The turn that wrote this reply ran on the person's machine (HOST badge).
    var isHostRun: Bool = false
    /// Subset of host runs that ran in the sandboxed host (SANDBOXED badge).
    var isContainedRun: Bool = false
    var suppressInlineMaps: Bool = false
    var avatarSize: AppearanceChatAvatarSize? = nil
    /// Dismisses a settled inline VM dependency receipt chip from this turn.
    let onDismissVMDepReceipt: @MainActor (String) -> Void
    /// Scrolls the transcript's proxy to this row; captures nothing that changes between passes.
    let onScrollToSelf: @MainActor () -> Void

    /// Data only: callbacks go through `actions`, which always reaches the newest host closures,
    /// so a row whose data is unchanged can skip its body when the transcript re-evaluates.
    nonisolated static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.chatId == rhs.chatId
            && lhs.message == rhs.message
            && lhs.displayedBodyMd == rhs.displayedBodyMd
            && lhs.parsed == rhs.parsed
            && lhs.nextMessageBody == rhs.nextMessageBody
            && lhs.personaId == rhs.personaId
            && lhs.speakerName == rhs.speakerName
            && lhs.isRunning == rhs.isRunning
            && lhs.isLastUserMessage == rhs.isLastUserMessage
            && lhs.isLastAssistantMessage == rhs.isLastAssistantMessage
            && lhs.lastUserMessageId == rhs.lastUserMessageId
            && lhs.lastUserMessageBody == rhs.lastUserMessageBody
            && lhs.variants == rhs.variants
            && lhs.activeVariantIndex == rhs.activeVariantIndex
            && lhs.workNotes == rhs.workNotes
            && lhs.turnWindow == rhs.turnWindow
            && lhs.endedTurn == rhs.endedTurn
            && lhs.workflowRuns == rhs.workflowRuns
            && lhs.pushes == rhs.pushes
            && lhs.showsThreadResults == rhs.showsThreadResults
            && lhs.canvases == rhs.canvases
            && lhs.audios == rhs.audios
            && lhs.videos == rhs.videos
            && lhs.vmDepReceipts == rhs.vmDepReceipts
            && lhs.personas == rhs.personas
            && lhs.harnessModels == rhs.harnessModels
            && lhs.findRow == rhs.findRow
            && lhs.morphNamespace == rhs.morphNamespace
            && lhs.actions === rhs.actions
            && lhs.actionsPresent == rhs.actionsPresent
            && lhs.editRequestToken == rhs.editRequestToken
            && lhs.isReadingAloud == rhs.isReadingAloud
            && lhs.isLatestScheduledBoundary == rhs.isLatestScheduledBoundary
            && lhs.isScheduledReply == rhs.isScheduledReply
            && lhs.isHostRun == rhs.isHostRun
            && lhs.isContainedRun == rhs.isContainedRun
            && lhs.suppressInlineMaps == rhs.suppressInlineMaps
            && lhs.avatarSize == rhs.avatarSize
    }

    private var onSendReply: @MainActor (String) async -> String? { actions.sendReply }

    /// For cards that only fire a reply (choices, recommend) and, as before, don't wait on it.
    private var fireReply: @MainActor (String) -> Void {
        let send = actions.sendReply
        return { body in Task { _ = await send(body) } }
    }

    /// Whose interactive rich block state this row shows (`ChatReplyVariant.displayedId`).
    private var richBlockStateOwnerId: String {
        ChatReplyVariant.displayedId(messageId: message.id, variants: variants, activeIndex: activeVariantIndex)
    }
    private var onQuoteMessage: (@MainActor (String, String?) -> Void)? { actions.quoteMessage }
    private var onOpenThread: (@MainActor (String) -> Void)? { actions.openThread }
    private var onForkMessage: (@MainActor (API.ChatMessage) -> Void)? { actions.forkMessage }
    private var onSaveWiki: (@MainActor (API.ChatMessage) -> Void)? { actions.saveWiki }
    private var onSecondOpinion: (@MainActor (API.ChatMessage, API.Harness, String) -> Void)? { actions.secondOpinion }
    private var onSelectReplyVariant: (@MainActor (String, Int) -> Void)? { actions.selectReplyVariant }
    private var onEditLastUserMessage: (@MainActor (String) async -> String?)? { actions.editLastUserMessage }
    private var onRegenerateMessage: (@MainActor (API.ChatMessage, String, String, API.Harness?, String?) async -> String?)? { actions.regenerateMessage }
    private var onToggleReadAloud: (@MainActor (API.ChatMessage, String?, String, String) -> Void)? { actions.toggleReadAloud }
    private var onSelectionAction: (@MainActor (API.ChatMessage, String?, ChatSelectionAction, String) -> Void)? { actions.selectionAction }
    private var onSaveAsTemplate: (@MainActor (String) -> Void)? { actions.saveAsTemplate }
    private var onEditSchedulePrompt: (@MainActor () -> Void)? { actions.editSchedulePrompt }
    private var onMakeRecurring: (@MainActor (String) -> Void)? { actions.makeRecurring }

    @State private var togglingBookmark = false
    @State private var isReplyCollapsed = false
    @State private var isEditingUserMessage = false
    @State private var editDraft = ""
    @State private var editSubmitting = false
    @State private var editError: String?
    @State private var regenerating = false
    @State private var hoverState = ChatRowHoverState()
    @FocusState private var editFieldFocused: Bool

    private var foldableBody: String {
        guard parsed.suppressedMapCount > 0 else { return displayedBodyMd }
        return csBodyForReplyFolding(bodyMd: displayedBodyMd, suppressInlineMaps: suppressInlineMaps)
    }

    private var isFoldableReply: Bool {
        message.role == .assistant && ccChatReplyFoldingIsFoldable(bodyMd: foldableBody)
    }

    private var previewRequest: APIRequest<API.LinkPreviews>? {
        guard message.role == .assistant, parsed.sources.contains(where: { !$0.url.isEmpty }) else { return nil }
        return API.listLinkPreviews(messageId: message.id)
    }

    private func handleMarkdownLink(_ target: MarkdownLinkTarget, anchor: MarkdownLinkAnchor?) -> Bool {
        if case .citation(let n) = target,
           let source = parsed.sources.first(where: { $0.number == n }) {
            if let req = previewRequest { context.store.load(req) }
            ChatCitationBubblePresenter.shared.toggle(
                messageId: message.id,
                source: source,
                previewRequest: previewRequest,
                anchor: anchor,
                context: context,
                theme: theme
            )
            return true
        }
        return false
    }

    private func toggleBookmark() {
        guard !togglingBookmark else { return }
        togglingBookmark = true
        let next = !(message.bookmarked == true)
        Task {
            defer { togglingBookmark = false }
            do {
                _ = try await context.store.mutate(
                    API.updateChatMessageBookmark(
                        id: chatId,
                        messageId: message.id,
                        body: API.ChatBookmarkUpdate(bookmarked: next)
                    ),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
            } catch {
                context.showToast(ToastItemModel(id: "chat.bookmark.err", title: "Couldn’t update bookmark", tone: .error))
            }
        }
    }

    var body: some View {
        let p = theme.palette
        let citationNumbers = parsed.sources.compactMap(\.number)
        let resolvedAvatarSize = avatarSize ?? theme.chatAvatarSize

        if message.role == .user, let scheduledRun = message.scheduledRun {
            VStack(alignment: .leading, spacing: 14) {
                ChatScheduledRunDividerView(
                    run: scheduledRun,
                    cleanPrompt: parsed.typedBody,
                    isLatestFreshBoundary: isLatestScheduledBoundary,
                    onEditSchedulePrompt: onEditSchedulePrompt
                )

                if let endedTurn, let runId = message.runId, !runId.isEmpty {
                    ChatEndedTurnSectionView(
                        runId: runId,
                        ended: endedTurn,
                        personaId: personaId,
                        speakerName: speakerName,
                        avatarSize: resolvedAvatarSize,
                        isHostRun: isHostRun,
                        isContainedRun: isContainedRun
                    )
                }
            }
        } else if message.role == .user {
            VStack(alignment: .leading, spacing: 14) {
                VStack(alignment: .trailing, spacing: 6) {
                    HStack(spacing: 6) {
                        if message.bookmarked == true {
                            TonePill(label: "Pinned", tone: "review")
                        }
                        ChatHoverRevealSlot(hoverState: hoverState, alwaysVisible: isEditingUserMessage) {
                            HStack(spacing: 2) {
                                Button {
                                    toggleBookmark()
                                } label: {
                                    Image(systemName: message.bookmarked == true ? "bookmark.fill" : "bookmark")
                                        .imageScale(.small)
                                        .modifier(ChatActionIconPill(active: message.bookmarked == true))
                                }
                                .buttonStyle(.plain)
                                .disabled(togglingBookmark)
                                .help(message.bookmarked == true ? "Remove bookmark" : "Bookmark message")

                                if let onQuoteMessage {
                                    Button {
                                        onQuoteMessage(parsed.typedBody, nil)
                                    } label: {
                                        Image(systemName: "arrowshape.turn.up.left")
                                            .imageScale(.small)
                                            .modifier(ChatActionIconPill())
                                    }
                                    .buttonStyle(.plain)
                                    .help("Quote in composer")
                                }

                                if isLastUserMessage, onEditLastUserMessage != nil, !isEditingUserMessage {
                                    Button {
                                        beginInlineUserEdit()
                                    } label: {
                                        Image(systemName: "pencil")
                                            .imageScale(.small)
                                            .modifier(ChatActionIconPill())
                                    }
                                    .buttonStyle(.plain)
                                    .help("Edit message and re-send (↑ in empty composer)")
                                }

                                if let onSaveAsTemplate, !parsed.typedBody.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                                    Button {
                                        onSaveAsTemplate(parsed.typedBody)
                                    } label: {
                                        Image(systemName: "text.badge.star")
                                            .imageScale(.small)
                                            .modifier(ChatActionIconPill())
                                    }
                                    .buttonStyle(.plain)
                                    .help("Save as reusable prompt template")
                                }

                                if let onMakeRecurring, !parsed.typedBody.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                                    Button {
                                        onMakeRecurring(parsed.typedBody)
                                    } label: {
                                        Image(systemName: "clock.badge.plus")
                                            .imageScale(.small)
                                            .modifier(ChatActionIconPill())
                                    }
                                    .buttonStyle(.plain)
                                    .help("Make recurring…")
                                }

                                if let onForkMessage {
                                    Button {
                                        onForkMessage(message)
                                    } label: {
                                        Image(systemName: "arrow.triangle.branch")
                                            .imageScale(.small)
                                            .modifier(ChatActionIconPill())
                                    }
                                    .buttonStyle(.plain)
                                    .help("Fork conversation from here")
                                }
                            }
                        }
                    }
                    ChatContextChipsView(stripped: parsed.context, refs: message.contextRefs ?? [])
                    VStack(alignment: .leading, spacing: 8) {
                        if isEditingUserMessage {
                            VStack(alignment: .leading, spacing: 8) {
                                TextEditor(text: $editDraft)
                                    .font(.system(size: theme.pointSize(.body)))
                                    .scrollContentBackground(.hidden)
                                    .focused($editFieldFocused)
                                    .frame(minHeight: 64, maxHeight: 220)
                                    .padding(6)
                                    .background(p.background, in: RoundedRectangle(cornerRadius: 8))
                                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.accent.opacity(0.6)))
                                if let editError {
                                    Text(editError)
                                        .font(.system(size: theme.pointSize(.micro)))
                                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                                }
                                HStack(spacing: 8) {
                                    Spacer()
                                    Button("Cancel") {
                                        isEditingUserMessage = false
                                        editError = nil
                                    }
                                    .buttonStyle(.vesper())
                                    .keyboardShortcut(.cancelAction)
                                    .disabled(editSubmitting)

                                    Button(editSubmitting ? "Sending…" : "Save & Re-send") {
                                        submitUserEdit()
                                    }
                                    .buttonStyle(.vesper(.primary))
                                    .keyboardShortcut(.return, modifiers: [.command])
                                    .disabled(editSubmitting || editDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                                }
                            }
                            .frame(minWidth: 340, maxWidth: 620)
                        } else if !parsed.typedBody.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                            MarkdownView(markdown: parsed.typedBody, textStyle: .chat, chat: true, hugWidth: true, findRow: findRow)
                        }
                        if let attachments = message.attachments, !attachments.isEmpty {
                            VStack(alignment: .leading, spacing: 6) {
                                ForEach(attachments, id: \.id) { att in
                                    ChatAttachmentCardView(attachment: att)
                                }
                            }
                        }
                    }
                    .padding(.horizontal, 17)
                    .padding(.vertical, 13)
                    .background {
                        RoundedRectangle(cornerRadius: 16)
                            .fill(theme.swiftUIColor("surface-raised", fallback: p.surface))
                            .overlay(
                                RoundedRectangle(cornerRadius: 16)
                                    .fill(p.accent.opacity(theme.mode == .dark ? 0.10 : 0.07))
                            )
                    }
                    .overlay(
                        RoundedRectangle(cornerRadius: 16)
                            .stroke(p.accent.opacity(theme.mode == .dark ? 0.22 : 0.18), lineWidth: 1)
                    )
                    .frame(maxWidth: 640, alignment: .trailing)
                }
                .frame(maxWidth: .infinity, alignment: .trailing)
                .contentShape(Rectangle())
                .onHover { hoverState.isHovered = $0 }

                if let endedTurn, let runId = message.runId, !runId.isEmpty {
                    ChatEndedTurnSectionView(
                        runId: runId,
                        ended: endedTurn,
                        personaId: personaId,
                        speakerName: speakerName,
                        avatarSize: resolvedAvatarSize,
                        isHostRun: isHostRun,
                        isContainedRun: isContainedRun
                    )
                }
            }
            .onChange(of: editRequestToken) { _, token in
                guard token > 0, isLastUserMessage, onEditLastUserMessage != nil, !isEditingUserMessage else { return }
                beginInlineUserEdit()
                onScrollToSelf()
            }
        } else if message.role == .system {
            VStack(alignment: .leading, spacing: 10) {
                if let endedTurn, let runId = message.runId, !runId.isEmpty {
                    ChatEndedTurnSectionView(
                        runId: runId,
                        ended: endedTurn,
                        personaId: personaId,
                        speakerName: speakerName,
                        avatarSize: resolvedAvatarSize,
                        isHostRun: isHostRun,
                        isContainedRun: isContainedRun
                    )
                }
                ForEach(audios, id: \.id) { audio in
                    ChatAudioCardView(chatId: chatId, audio: audio)
                }
                ForEach(videos, id: \.id) { video in
                    ChatVideoCardView(chatId: chatId, video: video)
                }
                if !vmDepReceipts.isEmpty {
                    ChatVMDependencyReceiptChipsView(
                        requests: vmDepReceipts,
                        onDismiss: onDismissVMDepReceipt
                    )
                }
                if let marker = ccChatExecMarker(body: message.bodyMd) {
                    ChatExecutionMarkerChip(text: message.bodyMd, kind: marker)
                } else {
                    HStack(spacing: 10) {
                        Rectangle().fill(p.border).frame(height: 1)
                        Text(message.bodyMd)
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(p.tertiaryText)
                            .multilineTextAlignment(.center)
                            .fixedSize(horizontal: false, vertical: true)
                        Rectangle().fill(p.border).frame(height: 1)
                    }
                    .padding(.vertical, 4)
                }
            }
        } else {
            HStack(alignment: .top, spacing: resolvedAvatarSize.gutterSpacing) {
                WorkPersonaAvatarView(
                    id: personaId,
                    handle: nil,
                    name: speakerName,
                    size: resolvedAvatarSize.points,
                    preferCharacter: true
                )

                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 8) {
                        Text(speakerName)
                            .font(.system(size: theme.pointSize(.body), weight: .semibold))
                            .foregroundStyle(p.text)
                        if isHostRun { HostBadgeView(contained: isContainedRun) }
                        Text(APIDate.shortAgo(message.createdAt))
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(p.tertiaryText)
                        if let cost = taReplyCost(cost: message.costUsd) {
                            Text("· \(cost)")
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .foregroundStyle(p.tertiaryText)
                        }
                        if isScheduledReply {
                            Text("Auto-run")
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                .foregroundStyle(p.accent)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(p.accent.opacity(theme.mode == .dark ? 0.14 : 0.10), in: Capsule())
                                .overlay(Capsule().stroke(p.accent.opacity(0.30), lineWidth: 1))
                        }
                        if message.bookmarked == true {
                            TonePill(label: "Pinned", tone: "review")
                        }
                        if variants.count > 1, let uId = lastUserMessageId, let onSelectReplyVariant {
                            HStack(spacing: 4) {
                                Button {
                                    onSelectReplyVariant(uId, max(0, activeVariantIndex - 1))
                                } label: {
                                    Image(systemName: "chevron.left")
                                        .font(.system(size: 9, weight: .semibold))
                                }
                                .buttonStyle(.plain)
                                .disabled(activeVariantIndex <= 0)

                                Text("\(activeVariantIndex + 1)/\(variants.count)")
                                    .font(.system(size: theme.pointSize(.micro), weight: .medium, design: .monospaced))

                                Button {
                                    onSelectReplyVariant(uId, min(variants.count - 1, activeVariantIndex + 1))
                                } label: {
                                    Image(systemName: "chevron.right")
                                        .font(.system(size: 9, weight: .semibold))
                                }
                                .buttonStyle(.plain)
                                .disabled(activeVariantIndex >= variants.count - 1)
                            }
                            .foregroundStyle(p.secondaryText)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(p.surface, in: Capsule())
                            .overlay(Capsule().stroke(p.border))
                            .help("Switch between regenerated reply variants")
                        }
                        Spacer(minLength: 8)
                    }

                    // The turn's work log (reasoning, notes, steps) folds to one line above the reply.
                    let logRunId = turnWindow != nil ? message.runId.flatMap { $0.isEmpty ? nil : $0 } : nil
                    if logRunId != nil || !workNotes.isEmpty {
                        ChatTurnStepsCardView(
                            chatId: chatId,
                            runId: logRunId,
                            outcome: .done,
                            since: turnWindow?.since,
                            until: message.createdAt,
                            end: APIDate.epoch(message.createdAt),
                            personaId: personaId,
                            morphId: turnWindow?.since.map { "turn-card-\($0)" },
                            morphNamespace: morphNamespace,
                            notes: workNotes,
                            part: .log
                        )
                        .padding(.bottom, 4)
                    }

                    VStack(alignment: .leading, spacing: 10) {
                        // A reply that just arrived reveals word by word while the persona talks; a click
                        // shows the rest. Once revealed it renders its cards and fences as usual.
                        let companion = ChatCompanions.companion(for: chatId)
                        if companion.revealingId == message.id {
                            MarkdownView(markdown: companion.shown, textStyle: .chat, chat: true, citations: citationNumbers, findRow: findRow, onLinkWithAnchor: handleMarkdownLink)
                                .contentShape(Rectangle())
                                .onTapGesture { companion.finishReveal() }
                        } else if isReplyCollapsed && isFoldableReply {
                            let collapsedText = foldableBody
                            VStack(alignment: .leading, spacing: 8) {
                                Text(ChatReplyFoldingLogic.collapsedPreview(collapsedText))
                                    .font(.system(size: theme.pointSize(.small)))
                                    .foregroundStyle(p.secondaryText)
                                    .lineLimit(5)
                                Button {
                                    isReplyCollapsed = false
                                } label: {
                                    Label("Expand full reply (\(ChatReplyFoldingLogic.lineCount(collapsedText)) lines)", systemImage: "arrow.up.left.and.arrow.down.right")
                                }
                                .buttonStyle(.vesper())
                            }
                            .padding(12)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
                            .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
                        } else {
                            if parsed.segments.isEmpty && parsed.suppressedMapCount > 0 {
                                Text("Updated the map.")
                                    .font(.system(size: theme.pointSize(.small)))
                                    .foregroundStyle(p.secondaryText)
                            } else {
                                ForEach(Array(parsed.segments.enumerated()), id: \.offset) { _, segment in
                                    segmentView(segment, citationNumbers: citationNumbers)
                                }
                            }
                            if !parsed.entityRefs.isEmpty {
                                ChatEntityCardsStripView(refs: parsed.entityRefs)
                            }
                            if isFoldableReply {
                                HStack(spacing: 10) {
                                    Button {
                                        isReplyCollapsed = true
                                        onScrollToSelf()
                                    } label: {
                                        Label("Collapse reply", systemImage: "arrow.down.right.and.arrow.up.left")
                                            .font(.system(size: theme.pointSize(.micro)))
                                            .foregroundStyle(p.tertiaryText)
                                    }
                                    .buttonStyle(.plain)

                                    Button {
                                        onScrollToSelf()
                                    } label: {
                                        Label("Jump to top", systemImage: "arrow.up")
                                            .font(.system(size: theme.pointSize(.micro)))
                                            .foregroundStyle(p.tertiaryText)
                                    }
                                    .buttonStyle(.plain)
                                }
                                .padding(.top, 2)
                            }
                        }

                        if let attachments = message.attachments, !attachments.isEmpty {
                            ChatAttachmentResultsView(attachments: attachments)
                        }
                        ForEach(audios, id: \.id) { audio in
                            ChatAudioCardView(chatId: chatId, audio: audio)
                        }
                        ForEach(videos, id: \.id) { video in
                            ChatVideoCardView(chatId: chatId, video: video)
                        }

                        ChatSourcesChipsView(sources: parsed.sources, citations: message.citations ?? [], messageId: message.id)
                        if showsThreadResults {
                            ChatGoalThreadSlot(chatId: chatId, personas: personas, harnessModels: harnessModels)
                        }
                        // Memory edits stay with the reply. Recall provenance lives in its work log.
                        if let turnWindow, let runId = message.runId, !runId.isEmpty {
                            ChatTurnStepsCardView(
                                chatId: chatId,
                                runId: runId,
                                outcome: .done,
                                since: turnWindow.since,
                                until: message.createdAt,
                                end: APIDate.epoch(message.createdAt),
                                personaId: personaId,
                                part: .footer
                            )
                        }

                        if !vmDepReceipts.isEmpty {
                            ChatVMDependencyReceiptChipsView(
                                requests: vmDepReceipts,
                                onDismiss: onDismissVMDepReceipt
                            )
                        }

                        ChatReplyResults(
                            target: logRunId.map { ChatChangeTarget(runId: $0, message: message, window: turnWindow) },
                            model: actionsPresent.contains(.changes) ? actions.reviewModel : nil,
                            pushes: pushes
                        )
                        if showsThreadResults {
                            ChatTranscriptProposalsSlot(chatId: chatId, canvases: [])
                        }
                        ChatHoverRevealSlot(
                            hoverState: hoverState,
                            alwaysVisible: isLastAssistantMessage || isReadingAloud
                        ) {
                            assistantActionBar
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .contentShape(Rectangle())
            .onHover { hoverState.isHovered = $0 }
        }
    }

    @ViewBuilder
    private var assistantActionBar: some View {
        let otherPersonas = personas.filter { $0.id != personaId }
        let availableModels = harnessModels.filter { $0.available && !$0.models.isEmpty }

        HStack(spacing: 9) {
            if isFoldableReply {
                Button {
                    isReplyCollapsed.toggle()
                } label: {
                    Image(systemName: isReplyCollapsed ? "arrow.up.left.and.arrow.down.right" : "arrow.down.right.and.arrow.up.left")
                        .imageScale(.small)
                        .modifier(ChatActionIconPill())
                }
                .buttonStyle(.plain)
                .help(isReplyCollapsed ? "Expand reply" : "Collapse reply")
            }

            Button {
                context.copyToClipboard(displayedBodyMd)
                context.showToast(ToastItemModel(id: "chat.copy.\(message.id)", title: "Copied message", tone: .success))
            } label: {
                Image(systemName: "doc.on.doc")
                    .imageScale(.small)
                    .modifier(ChatActionIconPill())
            }
            .buttonStyle(.plain)
            .help("Copy markdown")

            Button {
                toggleBookmark()
            } label: {
                Image(systemName: message.bookmarked == true ? "bookmark.fill" : "bookmark")
                    .imageScale(.small)
                    .modifier(ChatActionIconPill(active: message.bookmarked == true))
            }
            .buttonStyle(.plain)
            .disabled(togglingBookmark)
            .help(message.bookmarked == true ? "Remove bookmark" : "Bookmark message")

            if let onForkMessage {
                Button { onForkMessage(message) } label: {
                    Image(systemName: "arrow.triangle.branch")
                        .imageScale(.small)
                        .modifier(ChatActionIconPill())
                }
                .buttonStyle(.plain)
                .help("Fork conversation from here")
            }

            if let onToggleReadAloud {
                Button {
                    onToggleReadAloud(message, personaId, speakerName, displayedBodyMd)
                } label: {
                    Image(systemName: isReadingAloud ? "stop.circle.fill" : "speaker.wave.2")
                        .imageScale(.small)
                        .modifier(ChatActionIconPill(active: isReadingAloud))
                }
                .buttonStyle(.plain)
                .help(isReadingAloud ? "Stop reading aloud" : "Read message aloud")
            }

            Menu {
                if let onQuoteMessage {
                    Button("Quote in composer") { onQuoteMessage(message.bodyMd, nil) }
                }
                if let onOpenThread {
                    Button("Start thread") { onOpenThread(message.id) }
                }
                if isLastAssistantMessage, let userId = lastUserMessageId,
                   let userBody = lastUserMessageBody, let onRegenerateMessage {
                    Button("Regenerate reply") {
                        triggerRegenerate(userId: userId, userBody: userBody, harness: nil, modelId: nil, handler: onRegenerateMessage)
                    }
                    .disabled(regenerating)
                }
                if let onSecondOpinion, !availableModels.isEmpty {
                    Menu("Second opinion") {
                        ForEach(availableModels, id: \.harness.rawValue) { group in
                            Section(group.label) {
                                ForEach(group.models, id: \.id) { item in
                                    Button(item.label) { onSecondOpinion(message, group.harness, item.id) }
                                }
                            }
                        }
                    }
                }
                if isScheduledReply, let onEditSchedulePrompt {
                    Button("Edit schedule prompt…") {
                        onEditSchedulePrompt()
                    }
                }
                if isLastAssistantMessage,
                   let userId = lastUserMessageId,
                   let userBody = lastUserMessageBody,
                   let onRegenerateMessage,
                   !availableModels.isEmpty {
                    Menu("Regenerate with…") {
                        ForEach(availableModels, id: \.harness.rawValue) { group in
                            Section(group.label) {
                                ForEach(group.models, id: \.id) { item in
                                    Button(item.label) {
                                        triggerRegenerate(
                                            userId: userId,
                                            userBody: userBody,
                                            harness: group.harness,
                                            modelId: item.id,
                                            handler: onRegenerateMessage
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
                if let onQuoteMessage, !otherPersonas.isEmpty {
                    Menu("Ask another persona") {
                        ForEach(otherPersonas, id: \.id) { other in
                            Button("@\(other.name)") {
                                onQuoteMessage(message.bodyMd, other.name)
                            }
                        }
                    }
                }
                if let onSaveWiki {
                    Button("Save to Knowledge…") {
                        onSaveWiki(message)
                    }
                }
            } label: {
                Image(systemName: "ellipsis")
                    .imageScale(.small)
                    .modifier(ChatActionIconPill())
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .help("More actions")
        }
    }

    private func beginInlineUserEdit() {
        editDraft = parsed.typedBody
        editError = nil
        isEditingUserMessage = true
        DispatchQueue.main.async {
            editFieldFocused = true
        }
    }

    private func submitUserEdit() {
        guard !editSubmitting, let onEditLastUserMessage else { return }
        let trimmed = editDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        editSubmitting = true
        editError = nil
        Task {
            defer { editSubmitting = false }
            if let err = await onEditLastUserMessage(trimmed) {
                editError = err
            } else {
                isEditingUserMessage = false
            }
        }
    }

    private func triggerRegenerate(
        userId: String,
        userBody: String,
        harness: API.Harness?,
        modelId: String?,
        handler: @escaping @MainActor (API.ChatMessage, String, String, API.Harness?, String?) async -> String?
    ) {
        guard !regenerating else { return }
        regenerating = true
        Task {
            defer { regenerating = false }
            if let err = await handler(message, userId, userBody, harness, modelId) {
                context.showToast(ToastItemModel(id: "chat.regen.err", title: err, tone: .error))
            }
        }
    }

    @ViewBuilder
    private func segmentView(_ segment: ChatMessageSegment, citationNumbers: [Int]) -> some View {
        switch segment {
        case .markdown(let text):
            MarkdownView(
                markdown: text,
                textStyle: .chat,
                chat: true,
                citations: citationNumbers,
                findRow: findRow,
                onLinkWithAnchor: handleMarkdownLink,
                onSelectionAction: onSelectionAction.map { handler in
                    { @MainActor action, excerpt in
                        handler(message, message.role == .assistant ? speakerName : nil, action, excerpt)
                    }
                }
            )
        case .embedded(let kind, let source, let info, let index):
            EmbeddedBlockView(kind: kind, source: source, messageID: message.id, info: info, index: index)
        case .chart(let spec):
            ChatChartCardView(spec: spec)
        case .stats(let spec):
            ChatStatsCardView(spec: spec)
        case .diff(let spec):
            ChatDiffCardView(spec: spec)
        case .compare(let spec):
            ChatCompareCardView(spec: spec)
        case .timeline(let spec):
            ChatTimelineCardView(spec: spec)
        case .tree(let spec):
            ChatTreeCardView(spec: spec)
        case .compareImages(let spec):
            ChatCompareImagesCardView(spec: spec)
        case .graph(let spec):
            ChatGraphCardView(spec: spec)
        case .plot(let spec):
            ChatPlotCardView(spec: spec)
        case .map(let spec):
            if !suppressInlineMaps {
                ChatMapCardView(spec: spec)
            }
        case .dataTable(let spec):
            ChatDataTableCardView(spec: spec)
        case .codeGroup(let spec):
            ChatCodeGroupCardView(spec: spec)
        case .kv(let spec):
            ChatKVCardView(spec: spec)
        case .jsonTree(let spec):
            ChatJSONTreeCardView(spec: spec)
        case .http(let spec):
            ChatHTTPCardView(spec: spec)
        case .tabs(let spec):
            ChatTabsCardView(spec: spec, citations: citationNumbers, onLinkWithAnchor: handleMarkdownLink)
        case .details(let spec):
            ChatDetailsCardView(spec: spec, citations: citationNumbers, onLinkWithAnchor: handleMarkdownLink)
        case .choices(let card):
            ChatChoicesCardView(
                card: card,
                chosenOption: ccChatChoicesChosenOption(card: card, nextMessageBody: nextMessageBody),
                disabled: isRunning,
                onSelect: fireReply
            )
        case .recommend(let cards):
            ChatRecommendCardsView(messageId: message.id, cards: cards, onSend: fireReply)
        case .gallery(let spec):
            ChatGalleryCardView(messageId: message.id, spec: spec)
        case .product(let spec):
            ChatProductCardView(messageId: message.id, spec: spec)
        case .workflowRun(let card):
            ChatWorkflowRunCardView(chatId: chatId, messageId: message.id, card: card, runs: workflowRuns)
        case .canvas(let id):
            ChatCanvasRefCardView(chatId: chatId, canvasId: id, canvases: canvases)
        case .pdf(let id):
            ChatPDFCardView(itemId: id)
        case .researchPlan(let plan):
            ChatResearchPlanCardView(chatId: chatId, messageId: message.id, plan: plan)
        case .callout(let callout):
            ChatCalloutView(callout: callout, citations: citationNumbers, onLinkWithAnchor: handleMarkdownLink)
        case .checklist(let checklist):
            ChatChecklistCardView(
                chatId: chatId,
                messageId: message.id,
                checklist: checklist,
                persistedState: message.checklistState
            )
        case .richBlock(let block, let source, let index):
            ChatRichBlockView(
                block: block,
                env: ChatRichBlockEnv(
                    chatId: chatId,
                    messageId: richBlockStateOwnerId,
                    index: index,
                    source: source,
                    isRunning: isRunning,
                    nextMessageBody: nextMessageBody,
                    onSendReply: onSendReply
                )
            )
        case .invalidBlock(let kind, let error, let source):
            ChatInvalidBlockView(kind: kind, error: error, source: source)
        }
    }
}

// MARK: - Floating Jump-to-Bottom Pill

/// Opaque elevated pill floating above the composer when the person scrolls up in a conversation.
/// Keeps scrolling silky at 120 Hz (no live backdrop blur) while flagging arriving replies.
private struct ChatJumpToBottomPill: View {
    @Environment(\.vesperTheme) private var theme

    let label: String
    let hasUnread: Bool
    let isRunning: Bool
    let action: () -> Void

    @State private var isHovered = false

    var body: some View {
        let p = theme.palette
        Button(action: action) {
            HStack(spacing: 6) {
                if hasUnread || isRunning {
                    Circle()
                        .fill(p.accent)
                        .frame(width: 6, height: 6)
                }
                Image(systemName: "arrow.down")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(hasUnread ? p.accent : p.secondaryText)
                Text(label)
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.text)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
            .background {
                Capsule()
                    .fill(
                        isHovered
                            ? theme.swiftUIColor("surface-raised", fallback: p.hover)
                            : theme.swiftUIColor("surface-raised", fallback: p.surface)
                    )
                    .shadow(
                        color: Color.black.opacity(theme.mode == .dark ? 0.34 : 0.14),
                        radius: isHovered ? 10 : 8,
                        y: 3
                    )
            }
            .overlay(
                Capsule()
                    .stroke(
                        hasUnread
                            ? p.accent.opacity(isHovered ? 0.8 : 0.55)
                            : (isHovered ? p.accent.opacity(0.45) : p.border),
                        lineWidth: 1
                    )
            )
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
        .animation(.easeOut(duration: 0.12), value: isHovered)
        .accessibilityLabel("Jump to bottom: \(label)")
    }
}

/// Leaf hover-pill modifier for transcript message action buttons so pointer targeting feels
/// tactile without re-evaluating `ChatMessageRowView.body`.
private struct ChatActionIconPill: ViewModifier {
    @Environment(\.vesperTheme) private var theme
    var active: Bool = false
    @State private var isHovered = false

    func body(content: Content) -> some View {
        let p = theme.palette
        content
            .foregroundStyle(active ? p.accent : (isHovered ? p.text : p.secondaryText))
            .font(.system(size: theme.pointSize(.chat)))
            .frame(width: 24, height: 24)
            .background(
                isHovered ? p.hover : .clear,
                in: RoundedRectangle(cornerRadius: 5, style: .continuous)
            )
            .contentShape(RoundedRectangle(cornerRadius: 5, style: .continuous))
            .onHover { isHovered = $0 }
            .animation(.easeOut(duration: 0.10), value: isHovered)
    }
}

// MARK: - Isolated Row Hover Reveal

/// Per-row observable hover flag kept out of `ChatMessageRowView.body` so pointer sweeps while
/// scrolling never re-evaluate the message row, `MarkdownView`, or action bar menus.
@MainActor
@Observable
final class ChatRowHoverState {
    var isHovered = false
}

/// Leaf wrapper that observes `ChatRowHoverState.isHovered` only when `alwaysVisible` is false,
/// isolating hover opacity transitions from the surrounding transcript row and markdown subtree.
struct ChatHoverRevealSlot<Content: View>: View {
    let hoverState: ChatRowHoverState
    let alwaysVisible: Bool
    let content: Content

    init(
        hoverState: ChatRowHoverState,
        alwaysVisible: Bool,
        @ViewBuilder content: () -> Content
    ) {
        self.hoverState = hoverState
        self.alwaysVisible = alwaysVisible
        self.content = content()
    }

    var body: some View {
        let visible = alwaysVisible || hoverState.isHovered
        content
            .opacity(visible ? 1 : 0)
            .allowsHitTesting(visible)
            .animation(.easeOut(duration: 0.14), value: visible)
    }
}

// MARK: - Isolated Proposals Slot

/// Observes chat-level approval and proposal queries separately from `ChatTranscriptView`
/// so updates to proposals do not re-evaluate historical message rows.
private struct ChatTranscriptProposalsSlot: View {
    @Environment(NativeScreenContext.self) private var context

    let chatId: String
    let canvases: [API.ChatCanvasSummary]

    @State private var watched: [QueryKey] = []

    private var approvalsRequest: APIRequest<API.ChatToolApprovalList> {
        API.listChatToolApprovals(id: chatId)
    }
    private var connectorApprovalsRequest: APIRequest<API.ConnectorApprovalList> {
        API.listConnectorApprovals(id: chatId)
    }
    private var secretApprovalsRequest: APIRequest<API.ApiSecretApprovalList> {
        API.listApiSecretApprovals(id: chatId)
    }
    private var vmDependenciesRequest: APIRequest<API.ChatVMDependenciesResponse> {
        API.listChatVMDependencies(id: chatId)
    }
    private var connectorProposalsRequest: APIRequest<API.ConnectorProposalList> {
        API.listConnectorProposals(id: chatId)
    }
    private var secretProposalsRequest: APIRequest<API.ApiSecretProposalList> {
        API.listApiSecretProposals(id: chatId)
    }
    private var personaProposalsRequest: APIRequest<API.ListPersonaProposalsResponse> {
        API.listPersonaProposals(id: chatId)
    }
    private var characterProposalsRequest: APIRequest<API.ListPersonaCharacterProposalsResponse> {
        API.listPersonaCharacterProposals(id: chatId)
    }
    private var prGateProposalsRequest: APIRequest<API.ListPRGateProposalsResponse> {
        API.listPRGateProposals(id: chatId)
    }
    private var executionProposalsRequest: APIRequest<API.ListExecutionBackendProposalsResponse> {
        API.listExecutionBackendProposals(id: chatId)
    }
    private var executionRequest: APIRequest<API.ChatExecution> {
        API.getChatExecution(id: chatId)
    }
    private var skillProposalsRequest: APIRequest<SkillProposalListResponse> {
        SkillProposalsAPI.list(status: "pending")
    }
    private var skillMiningJobsRequest: APIRequest<SkillMiningJobListResponse> {
        SkillProposalsAPI.listMiningJobs(chatId: chatId, limit: 10)
    }
    private var calendarProposalsRequest: APIRequest<CalendarProposalListResponse> {
        CalendarAPI.listProposals(status: "pending", limit: 50, sessionId: chatId)
    }

    var body: some View {
        let store = context.store
        let chatSkillProposals = (store.entry(skillProposalsRequest).data?.proposals ?? [])
            .filter { $0.chatId == nil || $0.chatId == chatId }
        let chatSkillMiningJobs = store.entry(skillMiningJobsRequest).data?.jobs ?? []
        // The section renders nothing until a query answers, and a view with no content never
        // appears, so `.task` would never start the queries that fill it. The stack always appears.
        VStack(alignment: .leading, spacing: 0) {
            ChatProposalsSectionView(
                chatId: chatId,
                approvals: store.entry(approvalsRequest).data?.approvals ?? [],
                connectorApprovals: store.entry(connectorApprovalsRequest).data?.approvals ?? [],
                secretApprovals: store.entry(secretApprovalsRequest).data?.approvals ?? [],
                vmDepRequests: store.entry(vmDependenciesRequest).data?.requests ?? [],
                connectorProposals: store.entry(connectorProposalsRequest).data?.proposals ?? [],
                secretProposals: store.entry(secretProposalsRequest).data?.proposals ?? [],
                personaProposals: store.entry(personaProposalsRequest).data?.proposals ?? [],
                characterProposals: store.entry(characterProposalsRequest).data?.proposals ?? [],
                prGateProposals: store.entry(prGateProposalsRequest).data?.proposals ?? [],
                executionProposals: store.entry(executionProposalsRequest).data?.proposals ?? [],
                execution: store.entry(executionRequest).data,
                skillMiningJobs: chatSkillMiningJobs,
                skillProposals: chatSkillProposals,
                onSkillProposalsChanged: {
                    store.invalidate(QueryInvalidation(resources: ["skill-proposals", "skill-mining-jobs", "active-skills", "inbox"]))
                },
                calendarProposals: store.entry(calendarProposalsRequest).data?.proposals ?? [],
                canvases: canvases
            )
        }
        .task(id: chatId) {
            watch()
        }
        .onDisappear {
            for key in watched { context.store.stopObserving(key) }
            watched = []
        }
    }

    private func watch() {
        let store = context.store
        for key in watched { store.stopObserving(key) }
        var keys: [QueryKey] = []

        func track<V: Sendable>(_ req: APIRequest<V>) {
            store.observe(req)
            store.load(req)
            keys.append(req.key)
        }

        track(approvalsRequest)
        track(connectorApprovalsRequest)
        track(secretApprovalsRequest)
        track(vmDependenciesRequest)
        track(connectorProposalsRequest)
        track(secretProposalsRequest)
        track(personaProposalsRequest)
        track(characterProposalsRequest)
        track(prGateProposalsRequest)
        track(executionProposalsRequest)
        track(executionRequest)
        track(skillProposalsRequest)
        track(skillMiningJobsRequest)
        track(calendarProposalsRequest)
        watched = keys
    }
}

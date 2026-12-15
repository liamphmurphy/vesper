import SwiftUI
import VesperCore

/// Isolated observer for sidebar navigation and inspector chrome state.
/// Keeping these `QueryStore` and `ChatScreenModel` reads outside `ChatScreen.body` ensures
/// clicking right-rail inspector tabs, typing in sidebar search, or receiving background chat-list/cost
/// updates never forces a frame-0 re-evaluation of the chat transcript or composer.
struct ChatChromeBridge: View {
    @Environment(NativeScreenContext.self) private var context

    let chatId: String?
    let model: ChatScreenModel
    let activeWizardMode: OnboardingLogic.WizardMode?
    let session: API.ChatSession?
    let personas: [API.Persona]
    let spaces: [API.ChatSpace]
    let harnessModels: [API.ChatHarnessModels]
    let messages: [API.ChatMessage]
    let onCanvasesChange: @MainActor ([API.ChatCanvasSummary]) -> Void

    @State private var watched: [QueryKey] = []

    private static let scheduledTasksRequest = API.listScheduledTasks()
    private static let activeGoalsRequest = API.listActiveGoalChats()

    private var goalStateRequest: APIRequest<API.GoalStateBundle>? {
        chatId.map { API.getChatGoalState(id: $0) }
    }

    private var chatsRequest: APIRequest<API.ListChatsResponse> {
        API.listChats(
            archived: model.viewMode == .archived ? true : nil,
            personaId: shNavChatListPersonaQuery(selectedPersonaId: model.selectedPersonaId),
            space: model.selectedSpaceId.isEmpty ? nil : model.selectedSpaceId
        )
    }

    private var scheduledChatsRequest: APIRequest<API.ListChatsResponse> {
        API.listChats(
            personaId: shNavChatListPersonaQuery(selectedPersonaId: model.selectedPersonaId),
            space: model.selectedSpaceId.isEmpty ? "all" : model.selectedSpaceId,
            scheduled: true
        )
    }

    private var searchRequest: APIRequest<API.ChatSearchResults>? {
        let trimmed = model.searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count >= 2 else { return nil }
        return API.searchChats(q: trimmed)
    }

    private var codeReviewRequest: APIRequest<API.CodeReviewList>? {
        chatId.map { API.getChatCodeReview(id: $0) }
    }

    private var playgroundRequest: APIRequest<API.ChatPlaygroundState>? {
        chatId.map { API.getChatPlayground(id: $0) }
    }

    private var canvasesRequest: APIRequest<API.ChatCanvases>? {
        chatId.map { API.listChatCanvases(id: $0) }
    }

    private var costsRequest: APIRequest<API.CostReport>? {
        chatId.map { API.getCosts(chat: $0) }
    }

    // A Space conversation opened from history keeps the history navigator.
    private var fromHistory: Bool { context.match.query["history"] == "1" }

    private var watchKey: String {
        let spaceId = session?.space?.id ?? ""
        return "\(fromHistory)|\(chatId ?? "")|\(spaceId)|\(model.viewMode)|\(model.selectedSpaceId)|\(model.selectedPersonaId)|\(model.searchQuery)"
    }

    var body: some View {
        let store = context.store
        let chatsEntry = store.entry(chatsRequest)
        let chats = chatsEntry.data?.chats ?? []
        let scheduledChats = store.entry(scheduledChatsRequest).data?.chats ?? []
        let scheduledTasks = store.entry(Self.scheduledTasksRequest).data?.tasks ?? []
        let searchEntry = searchRequest.map { store.entry($0) }
        let codeReviews = codeReviewRequest.flatMap { store.entry($0).data?.repositories } ?? []
        let playgroundState = playgroundRequest.flatMap { store.entry($0).data }
        let canvases = canvasesRequest.flatMap { store.entry($0).data?.canvases } ?? []
        let costs = costsRequest.flatMap { store.entry($0).data }
        let activeGoalChatIds = Set(store.entry(Self.activeGoalsRequest).data?.chatIds ?? [])
        let goalState = goalStateRequest.flatMap { store.entry($0).data }

        Color.clear
            .frame(width: 0, height: 0)
            .allowsHitTesting(false)
            .onChange(
                of: buildChrome(
                    chats: chats,
                    chatsError: chatsEntry.error?.userMessage,
                    scheduledChats: scheduledChats,
                    scheduledTasks: scheduledTasks,
                    searchEntry: searchEntry,
                    costs: costs,
                    codeReviews: codeReviews,
                    playgroundState: playgroundState,
                    canvases: canvases,
                    activeGoalChatIds: activeGoalChatIds,
                    goalState: goalState
                ),
                initial: true
            ) { _, next in
                context.chrome = next
            }
            .onChange(of: canvases) { _, updated in
                onCanvasesChange(updated)
            }
            .task(id: watchKey) { watch() }
            .onDisappear {
                for key in watched { context.store.stopObserving(key) }
                watched = []
            }
    }

    private func buildChrome(
        chats: [API.ChatSession],
        chatsError: String?,
        scheduledChats: [API.ChatSession],
        scheduledTasks: [API.ScheduledTask],
        searchEntry: QueryEntry<API.ChatSearchResults>?,
        costs: API.CostReport?,
        codeReviews: [API.CodeReview],
        playgroundState: API.ChatPlaygroundState?,
        canvases: [API.ChatCanvasSummary],
        activeGoalChatIds: Set<String>,
        goalState: API.GoalStateBundle?
    ) -> NativeChrome {
        if let activeWizardMode {
            return NativeChrome(
                title: activeWizardMode == .harnessOnly ? "Connect a harness" : "Welcome to Vesper",
                inspector: nil,
                navigator: OnboardingLogic.sidebarNavModel(mode: activeWizardMode, step: model.wizardStep),
                areaOverride: nil
            )
        }
        var input = ChatNav.Input()
        input.chats = chats.map { ChatNav.ChatRow($0, pinned: model.pinnedIds.contains($0.id)) }
        input.scheduledChats = scheduledChats.map { ChatNav.ChatRow($0, pinned: model.pinnedIds.contains($0.id)) }
        input.activeScheduledTaskCount = scheduledTasks.filter(\.enabled).count
        input.activeGoalChatIds = activeGoalChatIds
        input.viewedChatId = chatId
        input.selectedSpaceId = model.selectedSpaceId
        input.selectedPersonaId = model.selectedPersonaId
        input.view = model.viewMode
        input.query = model.searchQuery
        input.error = chatsError

        if !model.selectedPersonaId.isEmpty,
           let matched = personas.first(where: { $0.id == model.selectedPersonaId }) {
            input.filteredToPersona = (matched.id, matched.name)
        }

        let trimmed = model.searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
            if trimmed.count < 2 {
                input.searchState = .short
            } else if let searchEntry {
                if let err = searchEntry.error {
                    input.searchState = .error(message: err.userMessage)
                } else if let data = searchEntry.data {
                    input.searchState = .ready(hits: data.hits.map(ChatNav.SearchHit.init))
                } else {
                    input.searchState = .pending
                }
            }
        }

        let matchedScheduledTask = scheduledTasks.first(where: {
            $0.id == session?.scheduledTask?.id || (chatId != nil && $0.chatId == chatId)
        })
        let coordinatorCounts: (total: Int, waiting: Int) = {
            guard session?.isCoordinator == true, let spaceId = session?.space?.id, !spaceId.isEmpty else {
                return (0, 0)
            }
            let threads = context.store.entry(API.listChatSpaceCoordinatorThreads(spaceId: spaceId)).data?.threads ?? []
            let grouped = SpaceCoordinatorLogic.groupThreads(threads)
            let pendingProposals = (context.store.entry(API.listChatSpaceMemoryProposals(spaceId: spaceId, state: .pending)).data?.proposals ?? [])
                .filter { $0.state == .pending }.count
            return (grouped.activeCount, grouped.waitingOnYou.count + pendingProposals)
        }()
        let inspector = ChatInspectorLogic.buildInspectorModel(ChatInspectorLogic.Input(
            chatId: chatId,
            session: session,
            messages: messages,
            harnessModels: harnessModels,
            costs: costs,
            codeReviews: codeReviews,
            playgroundState: playgroundState,
            canvases: canvases,
            liveActivity: ChatLiveTurn.activity(store: context.store, session: session, messages: messages),
            open: model.inspectorOpen,
            activeTabId: model.inspectorTabId,
            activeDesignId: model.activeDesignId,
            activeCanvasId: model.activeCanvasId,
            designReviewing: model.designReviewing,
            threadMessageId: model.threadMessageId,
            forceShowCode: model.forceShowCode,
            startingPlayground: model.startingPlayground,
            scheduledTask: matchedScheduledTask,
            coordinatorThreadCount: coordinatorCounts.total,
            coordinatorWaitingCount: coordinatorCounts.waiting,
            goalState: goalState
        ))

        let navigator: NavModel
        let areaOverride: AreaId?
        if !fromHistory, let spaceId = session?.space?.id, session?.scheduledTask?.isPersistentThread != true {
            let spaceChats = context.store.entry(SpacesLogic.spaceChatsRequest(spaceId: spaceId)).data?.chats ?? []
            let allSpaceChats = context.store.entry(SpacesLogic.allSpaceChatsRequest).data?.chats ?? []
            navigator = SpacesLogic.navModel(
                spaces: spaces,
                activeSpaceId: spaceId,
                chats: spaceChats,
                allSpaceChats: allSpaceChats,
                viewedChatId: chatId,
                personas: personas,
                origin: context.baseURL(),
                activeGoalChatIds: activeGoalChatIds
            )
            areaOverride = .spaces
        } else {
            navigator = ChatNav.model(input)
            areaOverride = nil
        }

        let goalNeedsYou = goalState?.goal.map { $0.status == "paused_needs_you" || $0.status == "awaiting_approval" } ?? false
        let hasPendingApprovals = goalNeedsYou || (chatId.map { id in
            ChatCardDisplay.hasPendingChatApprovals(
                toolApprovals: context.store.entry(API.listChatToolApprovals(id: id)).data?.approvals ?? [],
                connectorApprovals: context.store.entry(API.listConnectorApprovals(id: id)).data?.approvals ?? [],
                secretApprovals: context.store.entry(API.listApiSecretApprovals(id: id)).data?.approvals ?? [],
                vmDepRequests: context.store.entry(API.listChatVMDependencies(id: id)).data?.requests ?? []
            ) || (context.store.entry(API.listChatWorkflowRuns(id: id)).data?.runs.contains { $0.state == .waiting } ?? false)
        } ?? false)
        let tabActivity = TabStripLogic.chatTabActivity(
            state: session?.state,
            unread: session?.unread ?? 0,
            hasPendingAttention: hasPendingApprovals,
            isActiveTab: context.isActiveTab
        )

        return NativeChrome(
            title: session.map { shNavChatTitle(raw: $0.title) } ?? "Chat",
            inspector: inspector,
            navigator: navigator,
            areaOverride: areaOverride,
            tabActivity: tabActivity
        )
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

        track(chatsRequest)
        track(scheduledChatsRequest)
        track(Self.scheduledTasksRequest)
        track(Self.activeGoalsRequest)
        if let goalStateRequest { track(goalStateRequest) }
        if !fromHistory, let spaceId = session?.space?.id, session?.scheduledTask?.isPersistentThread != true {
            track(SpacesLogic.spaceChatsRequest(spaceId: spaceId))
            track(SpacesLogic.allSpaceChatsRequest)
        }
        if let codeReviewRequest { track(codeReviewRequest) }
        if let playgroundRequest { track(playgroundRequest) }
        if let canvasesRequest { track(canvasesRequest) }
        if let costsRequest { track(costsRequest) }
        if let searchRequest { track(searchRequest) }
        watched = keys
    }
}

/// Interactive conversation title in `ChatScreen.headerBar`: double-click to rename inline,
/// Return to save, Escape to cancel.
struct ChatHeaderTitleView: View {
    @Environment(\.vesperTheme) private var theme

    let session: API.ChatSession
    let isEditing: Bool
    let isSaving: Bool
    @Binding var draft: String
    let onBeginEdit: () -> Void
    let onCommit: () -> Void
    let onCancel: () -> Void

    @State private var isHovered = false
    @FocusState private var fieldFocused: Bool

    var body: some View {
        let p = theme.palette
        if isEditing {
            TextField("Conversation title", text: $draft)
                .textFieldStyle(.plain)
                .font(.system(size: theme.pointSize(.body), weight: .semibold))
                .foregroundStyle(p.text)
                .padding(.horizontal, 7)
                .padding(.vertical, 3)
                .frame(minWidth: 140, maxWidth: 360)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.accent.opacity(0.65), lineWidth: 1))
                .focused($fieldFocused)
                .onSubmit { onCommit() }
                .onExitCommand { onCancel() }
                .onAppear {
                    DispatchQueue.main.async { fieldFocused = true }
                }
                .onChange(of: fieldFocused) { wasFocused, nowFocused in
                    if wasFocused && !nowFocused && isEditing {
                        onCommit()
                    }
                }
        } else {
            HStack(spacing: 5) {
                Text(shNavChatTitle(raw: session.title))
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                if isSaving {
                    ProgressView()
                        .controlSize(.mini)
                } else if isHovered {
                    Image(systemName: "pencil")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(p.tertiaryText)
                }
            }
            .padding(.horizontal, 6)
            .padding(.vertical, 3)
            .background(isHovered ? p.hover : .clear, in: RoundedRectangle(cornerRadius: 6))
            .contentShape(RoundedRectangle(cornerRadius: 6))
            .onHover { isHovered = $0 }
            .onTapGesture(count: 2) {
                guard !isSaving else { return }
                onBeginEdit()
            }
            .help("Double-click to rename conversation")
        }
    }
}

/// Tactile hover surface + accent border lift for interactive cards (suggestions, spaces, starters).
struct VesperHoverCardModifier: ViewModifier {
    @Environment(\.vesperTheme) private var theme
    var cornerRadius: CGFloat = 10
    @State private var isHovered = false

    func body(content: Content) -> some View {
        let p = theme.palette
        content
            .background(
                isHovered ? theme.swiftUIColor("surface-raised", fallback: p.hover) : p.surface,
                in: RoundedRectangle(cornerRadius: cornerRadius)
            )
            .overlay(
                RoundedRectangle(cornerRadius: cornerRadius)
                    .stroke(isHovered ? p.accent.opacity(0.45) : p.border, lineWidth: 1)
            )
            .contentShape(RoundedRectangle(cornerRadius: cornerRadius))
            .onHover { isHovered = $0 }
            .animation(.easeOut(duration: 0.14), value: isHovered)
    }
}

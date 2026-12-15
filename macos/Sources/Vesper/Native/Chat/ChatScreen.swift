import SwiftUI
import VesperCore

@MainActor
@Observable
final class ChatScreenModel {
    private static let pinnedDefaultsKey = "VesperNativeChatPinnedIds"

    var viewMode: ChatNav.ViewMode = .active
    var searchQuery = ""
    var selectedSpaceId = ""
    var selectedPersonaId = ""
    var newChatPersonaId: String?
    var selectedHarness: API.Harness?
    var selectedModel: String?
    var selectedEffort: API.ChatEffort?
    var selectedRepoUrl: String?
    var temporaryMode = false
    var pinnedIds: Set<String> {
        didSet {
            UserDefaults.standard.set(Array(pinnedIds).sorted(), forKey: Self.pinnedDefaultsKey)
        }
    }

    var renameTargetId: String?
    var renameDraft = ""
    var inlineRenamingChatId: String?
    var inlineRenameDraft = ""
    var inlineRenameSaving = false
    var deleteTargetId: String?
    var forkTarget: API.ChatMessage?
    var saveWikiTarget: API.ChatMessage?
    var saveWikiBodyOverride: String?
    struct ScheduleSheetItem: Identifiable {
        let id = UUID()
        let mode: ChatScheduleSheet.Mode
    }

    var saveTemplateBody: String?
    var scheduleSheet: ScheduleSheetItem?
    var composerPrefill: ChatComposerPrefill?
    @ObservationIgnored var prefillToken = 0
    var editLastUserMessageToken = 0

    var changeTarget: ChatChangeTarget?
    var inspectorOpen = false {
        // A focus is a one-off request; reopening the Turn tab later should show the latest turn.
        didSet { if !inspectorOpen { focusedScriptId = nil; changeTarget = nil } }
    }
    var inspectorTabId = "" {
        didSet { if inspectorTabId != ChatInspectorLogic.turnTabId { changeTarget = nil } }
    }
    /// The `run_script` call the Turn Inspector expands and scrolls to.
    var focusedScriptId: String?
    var activeDesignId: String?
    var activeCanvasId: String?
    var designReviewing = false
    var threadMessageId: String?
    var threadInitialDraft: String?
    var forceShowCode = false
    var workbenchInitialMode: ChatInspectorLogic.WorkbenchMode? = nil
    var startingPlayground = false
    var openingInDesktop = false
    var stoppingChatId: String? = nil
    var submittingChatId: String? = nil
    var mutatingScheduleTaskId: String? = nil
    var decidingBudget = false
    var scrollToMessageRequest: ChatScrollMessageRequest?
    var focusedTurnMessageId: String?
    var contextPopoverToken = 0
    var replyVariants = ChatReplyVariantStore()
    @ObservationIgnored var scrollToken = 0
    var theme: ThemeTokens = ThemeTokens(mode: .light)
    var colorScheme: ColorScheme = .light
    var wizardStep: OnboardingLogic.WizardStep = .greeting
    var wizardDismissed = false

    func resetComposerOverrides() {
        selectedHarness = nil
        selectedModel = nil
        selectedEffort = nil
        selectedRepoUrl = nil
    }

    func resetForChatSwitch(from oldId: String? = nil) {
        resetComposerOverrides()
        resetInspectorForChatSwitch()
        inlineRenamingChatId = nil
        inlineRenameDraft = ""
        if let oldId, stoppingChatId == oldId {
            stoppingChatId = nil
        }
    }

    func resetInspectorForChatSwitch() {
        inspectorTabId = ""
        activeDesignId = nil
        activeCanvasId = nil
        designReviewing = false
        threadMessageId = nil
        threadInitialDraft = nil
        forceShowCode = false
        workbenchInitialMode = nil
        startingPlayground = false
        scrollToMessageRequest = nil
        focusedTurnMessageId = nil
        focusedScriptId = nil
    }

    func openScriptInspector(scriptId: String) {
        changeTarget = nil
        focusedScriptId = scriptId
        inspectorTabId = ChatInspectorLogic.turnTabId
        inspectorOpen = true
    }

    init() {
        let saved = UserDefaults.standard.stringArray(forKey: Self.pinnedDefaultsKey) ?? []
        self.pinnedIds = Set(saved)
    }

    func togglePin(_ id: String, pinned: Bool) {
        if pinned { pinnedIds.insert(id) } else { pinnedIds.remove(id) }
    }
}

/// Native `/chat` and `/chat/:id` screen.
/// Publishes `ChatNav` to the shell sidebar, hosts the conversation header, `ChatTranscriptView`,
/// and `ChatComposerSlot` (full native glass composer).
struct ChatScreen: View {
    @Environment(NativeScreenContext.self) var context
    @Environment(\.vesperTheme) var theme
    @Environment(\.colorScheme) var colorScheme
    @Environment(\.vesperWindowVisible) var windowVisible
    @AppStorage(ChatLiveThinkingPreference.defaultsKey) var showLiveThinking = false

    @State var model = ChatScreenModel()
    @State private var watched: [QueryKey] = []
    /// Live Voice: the persona takes over the chat while the person talks with it out loud.
    @State var liveVoiceOpen = false
    @State var narrowHeader = false
    @State private var messageReader = ChatMessageReader()
    @State private var lastDockFetch = Date()
    @State var keyMonitor: Any? = nil
    @State var rollbackSheetTarget: ChatRollbackTarget? = nil

    private static let bootRequest = API.getBootstrap()
    private static let personasRequest = API.listPersonas()
    private static let spacesRequest = API.listChatSpaces()
    private static let modelsRequest = API.listChatModels()
    private static let suggestionsRequest = API.listChatSuggestions()
    private static let dockRequest = API.getPersonaDock()
    private static let dockPollInterval: Duration = .seconds(180)
    private static let dockStaleAfter: TimeInterval = 60
    private static let longTurnUsageRefreshIntervalMs = ChatTurnActivity.longTurnUsageRefreshIntervalMs
    private static let workflowsRequest = API.listWorkflows()
    private static let repositoriesRequest = API.searchRepositories()
    private static let promptTemplatesRequest = API.listPromptTemplates()
    static let scheduledTasksRequest = API.listScheduledTasks()

    var chatId: String? {
        context.match.params["id"]
    }

    /// The chat's companion state; a chat not created yet shares one until it has an id.
    var companion: ChatCompanion {
        ChatCompanions.companion(for: chatId ?? "new")
    }

    var canvasesRequest: APIRequest<API.ChatCanvases>? {
        chatId.map { API.listChatCanvases(id: $0) }
    }

    var messagesRequest: APIRequest<API.ListChatMessagesResponse>? {
        chatId.map { API.listChatMessages(id: $0, limit: 200) }
    }

    var chatsRequest: APIRequest<API.ListChatsResponse> {
        API.listChats(
            archived: model.viewMode == .archived ? true : nil,
            personaId: shNavChatListPersonaQuery(selectedPersonaId: model.selectedPersonaId),
            space: model.selectedSpaceId.isEmpty ? nil : model.selectedSpaceId
        )
    }

    var scheduledChatsRequest: APIRequest<API.ListChatsResponse> {
        API.listChats(
            personaId: shNavChatListPersonaQuery(selectedPersonaId: model.selectedPersonaId),
            space: model.selectedSpaceId.isEmpty ? "all" : model.selectedSpaceId,
            scheduled: true
        )
    }

    private var sessionRequest: APIRequest<API.ChatSession>? {
        chatId.map { API.getChat(id: $0) }
    }

    var body: some View {
        let store = context.store
        let boot = store.entry(Self.bootRequest).data
        let personas = store.entry(Self.personasRequest).data?.personas ?? []
        let spaces = store.entry(Self.spacesRequest).data?.spaces ?? []
        let harnessModels = store.entry(Self.modelsRequest).data ?? []
        let suggestions = store.entry(Self.suggestionsRequest).data?.suggestions ?? []
        let harnesses = store.entry(Self.dockRequest).data?.harnesses ?? []
        let workflows = store.entry(Self.workflowsRequest).data?.workflows ?? []
        let repositories = store.entry(Self.repositoriesRequest).data ?? []
        let promptTemplates = store.entry(Self.promptTemplatesRequest).data?.templates ?? []
        let session = sessionRequest.flatMap { store.entry($0).data }
        let activePersona = resolvedPersona(session: session, personas: personas)
        let messagesEntry = messagesRequest.map { store.entry($0) }
        let messages = messagesEntry?.data?.messages ?? []
        let messagesReady = messagesEntry.map {
            $0.hasData && !$0.isFromCache && !$0.isInvalidated && !$0.isFetching
        } ?? false
        let forceSetup = context.match.query["setup"] != nil
        let wizardMode = OnboardingLogic.wizardMode(me: boot?.me, forceSetup: forceSetup)
        let activeWizardMode: OnboardingLogic.WizardMode? = (chatId == nil && !model.wizardDismissed && boot != nil) ? wizardMode : nil
        let liveSince = ChatTurnActivity.runningSince(for: messages)
        // Live run events are read only by leaf views (`ChatLiveTurn`): they refetch every event flush.
        let livePlan = ChatLivePlanSource(session: session, chatId: chatId, liveSince: liveSince)
        let longTurnUsageRefreshKey: String = {
            guard session?.state == .running, windowVisible, AppPowerState.shared.isActive else { return "" }
            return "\(chatId ?? "")|\(session?.currentRunId ?? "")|\(liveSince ?? "")"
        }()

        let content = VStack(spacing: 0) {
            if let activeWizardMode {
                WelcomeWizardView(
                    mode: activeWizardMode,
                    step: $model.wizardStep,
                    onDone: { personaId in
                        model.wizardDismissed = true
                        if let personaId, !personaId.isEmpty {
                            model.newChatPersonaId = personaId
                            let encoded = personaId.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? personaId
                            context.navigate("/chat?new&persona=\(encoded)", replace: true)
                        } else {
                            context.navigate("/chat?new", replace: true)
                        }
                    }
                )
            } else {
                headerBar(
                    session: session,
                    personas: personas,
                    activePersona: activePersona,
                    messages: messages,
                    pinnedCount: messages.filter { $0.bookmarked == true }.count
                )
                Rectangle()
                    .fill(theme.swiftUIColor("border-subtle", fallback: theme.palette.border).opacity(0.65))
                    .frame(height: 1)

                if messageReader.isActive {
                    ChatReadAloudMiniBarView(reader: messageReader) { msgId in
                        model.scrollToken += 1
                        model.scrollToMessageRequest = ChatScrollMessageRequest(token: model.scrollToken, messageId: msgId)
                    }
                }

                if let chatId,
                   let activeWorkflowRun = WorkflowsLogic.bannerRun(
                       in: store.entry(API.listChatWorkflowRuns(id: chatId)).data?.runs ?? []
                   ) {
                    ChatActiveWorkflowBannerView(run: activeWorkflowRun) {
                        let targetId: String = {
                            if let msgId = activeWorkflowRun.messageId, !msgId.isEmpty {
                                return msgId
                            }
                            return "workflow-run-\(activeWorkflowRun.id)"
                        }()
                        model.scrollToken += 1
                        model.scrollToMessageRequest = ChatScrollMessageRequest(token: model.scrollToken, messageId: targetId)
                    }
                }

                if let chatId {
                    ChatGoalBannerView(chatId: chatId) {
                        model.inspectorTabId = ChatInspectorLogic.goalTabId
                        model.inspectorOpen = true
                    }
                }

                Group {
                    if let chatId {
                        transcriptSection(
                            chatId: chatId,
                            session: session,
                            personas: personas,
                            activePersona: activePersona,
                            harnessModels: harnessModels
                        )
                    } else {
                        emptyChatView(
                            personas: personas,
                            activePersona: activePersona,
                            suggestions: suggestions,
                            spaces: spaces
                        )
                    }
                }
                .safeAreaInset(edge: .bottom, spacing: 0) {
                    VStack(spacing: 0) {
                        if let chatId {
                            let allSteers = store.entry(API.listChatSteers(id: chatId)).data?.steers ?? []
                            let pendingSteers = ChatInspectorLogic.pendingSteers(from: allSteers)
                            if !pendingSteers.isEmpty {
                                queuedSteersBanner(chatId: chatId, steers: pendingSteers)
                            }
                        }
                        if let session,
                           session.parentCoordinatorChatId != nil,
                           session.coordinatorState == .pausedBudget,
                           let spaceId = session.space?.id {
                            coordinatorPausedBudgetBanner(session: session, spaceId: spaceId)
                        }
                        ChatComposerSlot(
                        chatId: chatId,
                        session: session,
                        personas: personas,
                        activePersona: activePersona,
                        harnessModels: harnessModels,
                        harnesses: harnesses,
                        workflows: workflows,
                        repositories: repositories,
                        promptTemplates: promptTemplates,
                        spaces: spaces,
                        selectedHarness: $model.selectedHarness,
                        selectedModel: $model.selectedModel,
                        selectedEffort: $model.selectedEffort,
                        selectedRepoUrl: $model.selectedRepoUrl,
                        onSelectNewChatPersona: { id in model.newChatPersonaId = id },
                        onSend: { submission in
                            await submitFromComposer(submission, activePersona: activePersona)
                        },
                        onCancel: {
                            await cancelActiveTurn()
                        },
                        onSetRepository: { repoUrl in
                            await setChatRepository(repoUrl)
                        },
                        onCompact: { focus in
                            await compactChat(focus: focus)
                        },
                        onStartWorkflow: { workflowId, input in
                            await startChatWorkflow(workflowId: workflowId, input: input)
                        },
                        onStartMusic: { prompt in
                            await startChatMusic(prompt: prompt)
                        },
                        onCompare: { option, question in
                            await startCompareAside(option: option, question: question)
                        },
                        onStartLiveVoice: {
                            liveVoiceOpen = true
                        },
                        onOpenOutline: {
                            model.inspectorTabId = ChatInspectorLogic.outlineTabId
                            model.inspectorOpen = true
                        },
                        onOpenSchedule: { seed in
                            if let existing = session?.scheduledTask {
                                openScheduleEditor(taskId: existing.id)
                            } else {
                                openScheduleEditor(
                                    taskId: nil,
                                    seedPrompt: seed,
                                    attachChatId: chatId,
                                    defaultPersonaId: activePersona?.id ?? session?.persona?.id,
                                    defaultSpaceId: session?.space?.id
                                )
                            }
                        },
                        onOpenRollback: { turnArg in
                            if let chatId {
                                rollbackSheetTarget = ChatRollbackTarget(chatId: chatId, turnArg: turnArg)
                            }
                        },
                        onStartTemporaryChat: {
                            model.temporaryMode = true
                            context.navigate("/chat?temporary=1")
                        },
                        onEditLastUserMessage: {
                            guard chatId != nil,
                                  session?.state != .running,
                                  session?.archived != true,
                                  messages.contains(where: { $0.role == .user }) else {
                                return false
                            }
                            model.editLastUserMessageToken += 1
                            return true
                        },
                        prefill: model.composerPrefill,
                        onPrefillApplied: { token in
                            if model.composerPrefill?.token == token {
                                model.composerPrefill = nil
                            }
                        },
                        livePlan: livePlan
                    )
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .overlay {
            if liveVoiceOpen {
                LiveVoiceView(
                    companion: companion,
                    persona: activePersona,
                    lastReply: messages.last { $0.role == .assistant },
                    turnRunning: session?.state == .running,
                    syncCompanion: {
                        companion.observe(
                            chatId: chatId,
                            messages: messages,
                            personas: personas,
                            hostPersonaId: activePersona?.id,
                            messagesReady: messagesReady,
                            alreadyStreamed: false
                        )
                    },
                    onSend: { body in await sendMessage(body, activePersona: activePersona, voice: true) },
                    onClose: { liveVoiceOpen = false }
                )
                .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.25), value: liveVoiceOpen)
        let observed = companionObservers(
            content,
            session: session,
            personas: personas,
            spaces: spaces,
            harnessModels: harnessModels,
            messages: messages,
            messagesReady: messagesReady,
            activePersona: activePersona,
            activeWizardMode: activeWizardMode
        )
        let switched = chatSwitchObservers(observed, session: session, activeWizardMode: activeWizardMode)
        let tasked = backgroundTasks(
            switched,
            session: session,
            liveSince: liveSince,
            longTurnUsageRefreshKey: longTurnUsageRefreshKey
        )
        let lifecycle = lifecycleHandlers(tasked, session: session)
        let presented = sheets(lifecycle, session: session, personas: personas, spaces: spaces, activePersona: activePersona)
        deleteAlert(presented)
    }

    // MARK: - Body pieces

    private var dockPollingActive: Bool {
        windowVisible && AppPowerState.shared.isActive
    }

    private func companionObserveKey(messages: [API.ChatMessage], personas: [API.Persona], messagesReady: Bool) -> String {
        let lastMessageId: String = messages.last?.id ?? ""
        return "\(chatId ?? "")|\(lastMessageId)|\(personas.count)|\(messagesReady)"
    }

    private func markReadKey(session: API.ChatSession?) -> String {
        let unread: Int = session?.unread ?? 0
        let messageCount: Int = session?.messageCount ?? 0
        return "\(chatId ?? "")|\(unread)|\(messageCount)|\(context.isActiveTab)|\(windowVisible)"
    }

    private func coordinatorKey(session: API.ChatSession?) -> String {
        let coordinator: String = session?.isCoordinator == true ? "1" : "0"
        let spaceId: String = session?.space?.id ?? ""
        return "\(chatId ?? "")|\(coordinator)|\(spaceId)"
    }

    private var renameSheetPresented: Binding<Bool> {
        Binding<Bool>(
            get: { model.renameTargetId != nil },
            set: { if !$0 { model.renameTargetId = nil } }
        )
    }

    private var forkSheetTarget: Binding<MessageSheetTarget?> {
        Binding<MessageSheetTarget?>(
            get: { model.forkTarget.map { MessageSheetTarget(message: $0) } },
            set: { if $0 == nil { model.forkTarget = nil } }
        )
    }

    private var saveWikiSheetTarget: Binding<MessageSheetTarget?> {
        Binding<MessageSheetTarget?>(
            get: { model.saveWikiTarget.map { MessageSheetTarget(message: $0) } },
            set: { if $0 == nil { model.saveWikiTarget = nil } }
        )
    }

    private var saveTemplateSheetPresented: Binding<Bool> {
        Binding<Bool>(
            get: { model.saveTemplateBody != nil },
            set: { if !$0 { model.saveTemplateBody = nil } }
        )
    }

    private var deleteAlertPresented: Binding<Bool> {
        Binding<Bool>(
            get: { model.deleteTargetId != nil },
            set: { if !$0 { model.deleteTargetId = nil } }
        )
    }

    private func companionObservers<Content: View>(
        _ content: Content,
        session: API.ChatSession?,
        personas: [API.Persona],
        spaces: [API.ChatSpace],
        harnessModels: [API.ChatHarnessModels],
        messages: [API.ChatMessage],
        messagesReady: Bool,
        activePersona: API.Persona?,
        activeWizardMode: OnboardingLogic.WizardMode?
    ) -> some View {
        content
        // Replies that arrive while the chat is open reveal at the persona's pace unless they
        // already streamed live into the transcript.
        .onChange(of: companionObserveKey(messages: messages, personas: personas, messagesReady: messagesReady), initial: true) { _, _ in
            let alreadyStreamed = chatId.flatMap { id in
                messages.last(where: { $0.role == .assistant }).map {
                    context.chatStreams.wasStreamed(chatId: id, message: $0)
                }
            } ?? false
            companion.observe(
                chatId: chatId,
                messages: messages,
                personas: personas,
                hostPersonaId: activePersona?.id,
                messagesReady: messagesReady,
                alreadyStreamed: alreadyStreamed
            )
        }
        .onChange(of: chatId) { oldId, _ in
            if let oldId {
                ChatCompanions.companion(for: oldId).leaveChat()
            }
            messageReader.stop()
            // Live Voice in a new chat carries on into the chat its first message created.
            if oldId != nil { liveVoiceOpen = false }
        }
        .background {
            // Isolate sidebar/inspector chrome publishing so toggling right-rail tabs or filtering
            // the sidebar does not re-evaluate ChatScreen.body, the transcript, or the composer.
            ChatChromeBridge(
                chatId: chatId,
                model: model,
                activeWizardMode: activeWizardMode,
                session: session,
                personas: personas,
                spaces: spaces,
                harnessModels: harnessModels,
                messages: messages,
                onCanvasesChange: { updatedCanvases in
                    if let canvasQuery = context.match.query["canvas"], !canvasQuery.isEmpty, canvasQuery != "none" {
                        applyInspectorQuery(context.match.query, canvases: updatedCanvases)
                    }
                }
            )
        }
    }

    private func chatSwitchObservers<Content: View>(
        _ content: Content,
        session: API.ChatSession?,
        activeWizardMode: OnboardingLogic.WizardMode?
    ) -> some View {
        content
        .onChange(of: activeWizardMode, initial: true) { oldMode, newMode in
            if let newMode, (oldMode != newMode || (newMode == .harnessOnly && model.wizardStep != .connectHarness)) {
                model.wizardStep = OnboardingLogic.initialStep(for: newMode)
            }
        }
        .onChange(of: chatId) { oldId, newId in
            if oldId != newId {
                model.resetForChatSwitch(from: oldId)
                applyInspectorQuery(context.match.query, canvases: currentCanvases())
            }
        }
        .onChange(of: session?.state) { _, state in
            if state != .running, model.stoppingChatId == chatId {
                model.stoppingChatId = nil
            }
        }
        .onChange(of: context.match.query, initial: true) { _, query in
            if query["setup"] != nil {
                model.wizardDismissed = false
                model.wizardStep = .greeting
            }
            if let personaQuery = query["persona"], !personaQuery.isEmpty {
                model.newChatPersonaId = personaQuery
            }
            if chatId == nil, query["temporary"] == "1" {
                model.temporaryMode = true
            }
            applyInspectorQuery(query, canvases: currentCanvases())
        }
    }

    private func backgroundTasks<Content: View>(
        _ content: Content,
        session: API.ChatSession?,
        liveSince: String?,
        longTurnUsageRefreshKey: String
    ) -> some View {
        content
        .task(id: watchKey(session: session, liveSince: liveSince)) { watch(session: session, liveSince: liveSince) }
        .task(id: dockPollingActive) {
            // Usage readings land in the background with no SSE event, so keep the composer's
            // harness usage popover fresh only while Chat is visible and Vesper is active.
            guard windowVisible && AppPowerState.shared.isActive else { return }
            if Date().timeIntervalSince(lastDockFetch) >= Self.dockStaleAfter {
                lastDockFetch = Date()
                _ = await context.store.refetch(Self.dockRequest)
            }
            while !Task.isCancelled {
                try? await Task.sleep(for: Self.dockPollInterval)
                guard !Task.isCancelled else { return }
                lastDockFetch = Date()
                _ = await context.store.refetch(Self.dockRequest)
            }
        }
        .task(id: longTurnUsageRefreshKey) {
            // While a turn runs past 60s, refresh harness usage/quota every 60s so popovers stay
            // fresh mid-turn; SwiftUI cancels this task immediately when the turn ends or view leaves.
            guard !longTurnUsageRefreshKey.isEmpty else { return }
            let sinceMs = liveSince.map { Int((APIDate.epoch($0) * 1000).rounded()) }
            let nowMs = Int((Date().timeIntervalSince1970 * 1000).rounded())
            var initialDelayMs = ChatTurnActivity.longTurnUsageRefreshDelayMs(
                sinceEpochMs: sinceMs,
                nowEpochMs: nowMs,
                intervalMs: Self.longTurnUsageRefreshIntervalMs
            )
            if initialDelayMs == 0 {
                let sinceLastFetchMs = Int((Date().timeIntervalSince(lastDockFetch) * 1000).rounded())
                if sinceLastFetchMs < Self.longTurnUsageRefreshIntervalMs {
                    initialDelayMs = max(0, Self.longTurnUsageRefreshIntervalMs - sinceLastFetchMs)
                }
            }
            if initialDelayMs > 0 {
                try? await Task.sleep(for: .milliseconds(initialDelayMs))
            }
            while !Task.isCancelled {
                lastDockFetch = Date()
                _ = await context.store.refetch(Self.dockRequest)
                try? await Task.sleep(for: .milliseconds(Self.longTurnUsageRefreshIntervalMs))
            }
        }
        .task(id: markReadKey(session: session)) {
            await markReadIfNeeded(session: session)
        }
    }

    private func lifecycleHandlers<Content: View>(
        _ content: Content,
        session: API.ChatSession?
    ) -> some View {
        content
        .onAppear {
            model.theme = theme
            model.colorScheme = colorScheme
            if context.match.query["view"] == "archived" {
                model.viewMode = .archived
            }
            if chatId == nil, context.match.query["temporary"] == "1" {
                model.temporaryMode = true
            }
            applyInspectorQuery(context.match.query, canvases: currentCanvases())
            installCommandHandler()
            installInspectorView()
            installKeyboardMonitor()
        }
        .onChange(of: theme) { _, next in model.theme = next }
        .onChange(of: colorScheme) { _, next in model.colorScheme = next }
        .onChange(of: coordinatorKey(session: session)) { _, _ in
            guard session?.isCoordinator == true, let spaceId = session?.space?.id, !spaceId.isEmpty else { return }
            context.store.load(API.listChatSpaceCoordinatorThreads(spaceId: spaceId))
            context.store.load(API.listChatSpaceMemoryProposals(spaceId: spaceId, state: .pending))
            if model.inspectorTabId.isEmpty {
                model.inspectorTabId = ChatInspectorLogic.coordinatorTabId
                model.inspectorOpen = true
            }
        }
        .onDisappear {
            if let chatId {
                ChatCompanions.companion(for: chatId).leaveChat()
            }
            removeKeyboardMonitor()
            messageReader.stop()
            ChatSelectionPopoverPresenter.shared.dismiss()
            context.inspectorView = nil
            for key in watched { context.store.stopObserving(key) }
            watched = []
        }
    }

    private func sheets<Content: View>(
        _ content: Content,
        session: API.ChatSession?,
        personas: [API.Persona],
        spaces: [API.ChatSpace],
        activePersona: API.Persona?
    ) -> some View {
        content
        .sheet(isPresented: renameSheetPresented) {
            renameSheet()
        }
        .sheet(item: forkSheetTarget) { item in
            forkSheet(session: session, message: item.message)
        }
        .sheet(item: saveWikiSheetTarget) { item in
            saveWikiSheet(session: session, message: item.message)
        }
        .sheet(isPresented: saveTemplateSheetPresented) {
            if let templateBody = model.saveTemplateBody {
                ChatSaveTemplateSheetView(
                    initialBody: templateBody,
                    activePersonaId: activePersona?.id ?? session?.persona?.id,
                    activePersonaName: activePersona?.name ?? session?.persona?.name,
                    activeSpaceId: session?.space?.id,
                    activeSpaceName: session?.space?.name,
                    onClose: { model.saveTemplateBody = nil }
                )
            }
        }
        .modifier(ChatRollbackPresenter(chatId: chatId, target: $rollbackSheetTarget))
        .sheet(item: $model.scheduleSheet) { item in
            let tasks = context.store.entry(Self.scheduledTasksRequest).data?.tasks ?? []
            ChatScheduleSheet(
                mode: item.mode,
                personas: personas,
                spaces: spaces,
                tasks: tasks,
                onSaved: { saved, isNew in
                    context.showToast(ToastItemModel(
                        id: "sched.saved.\(saved.id)",
                        title: isNew ? "Scheduled chat created" : "Schedule updated",
                        tone: .success
                    ))
                    if isNew, let targetChatId = saved.chatId, !targetChatId.isEmpty, targetChatId != chatId {
                        context.navigate("/chat/\(targetChatId)")
                    }
                },
                onDeleted: { deletedId in
                    context.showToast(ToastItemModel(
                        id: "sched.deleted.\(deletedId)",
                        title: "Schedule deleted",
                        tone: .neutral
                    ))
                },
                onClose: { model.scheduleSheet = nil }
            )
            .environment(context)
            .environment(\.vesperTheme, theme)
            .environment(\.colorScheme, colorScheme)
        }
    }

    private func deleteAlert<Content: View>(
        _ content: Content
    ) -> some View {
        content
        .alert(
            "Delete conversation?",
            isPresented: deleteAlertPresented
        ) {
            Button("Delete", role: .destructive) {
                if let id = model.deleteTargetId {
                    model.deleteTargetId = nil
                    deleteChat(id: id)
                }
            }
            Button("Cancel", role: .cancel) { model.deleteTargetId = nil }
        } message: {
            Text("This permanently deletes the conversation and its messages.")
        }
    }

    // MARK: - Transcript & Sheets

    private struct MessageSheetTarget: Identifiable {
        let message: API.ChatMessage
        var id: String { message.id }
    }

    private func transcriptSection(
        chatId: String,
        session: API.ChatSession?,
        personas: [API.Persona],
        activePersona: API.Persona?,
        harnessModels: [API.ChatHarnessModels]
    ) -> some View {
        ChatTranscriptView(
            chatId: chatId,
            session: session,
            knownPersonaNames: personas.map(\.name),
            personas: personas,
            harnessModels: harnessModels,
            scrollToMessageRequest: model.scrollToMessageRequest,
            editLastUserMessageToken: model.editLastUserMessageToken,
            isStopping: model.stoppingChatId == chatId,
            isSendingMessage: model.submittingChatId == chatId,
            pinsPlanBar: true,
            dockActions: ChatDockActions(
                stop: { await cancelActiveTurn() },
                model: model,
                inspect: {
                    model.changeTarget = nil
                    model.workbenchInitialMode = .live
                    model.inspectorTabId = ChatInspectorLogic.turnTabId
                    model.inspectorOpen = true
                }
            ),
            onSendReply: { body in
                await sendMessage(body, activePersona: activePersona)
            },
            onPrefillComposer: { text in
                model.prefillToken += 1
                model.composerPrefill = ChatComposerPrefill(token: model.prefillToken, text: text)
            },
            onQuoteMessage: { body, mention in
                let hostName = activePersona?.name ?? session?.persona?.name
                let tag = (mention != nil && mention != hostName) ? mention : nil
                let text = ccChatQuoteForComposer(body: body, mention: tag)
                model.prefillToken += 1
                model.composerPrefill = ChatComposerPrefill(token: model.prefillToken, text: text)
            },
            onOpenThread: { messageId in
                model.threadMessageId = messageId
                model.inspectorTabId = ChatInspectorLogic.threadTabId
                model.inspectorOpen = true
            },
            onForkMessage: { msg in
                model.forkTarget = msg
            },
            onSaveWiki: { msg in
                model.saveWikiBodyOverride = nil
                model.saveWikiTarget = msg
            },
            onSecondOpinion: { msg, harness, modelId in
                Task {
                    do {
                        _ = try await context.store.mutate(
                            API.startChatAside(id: chatId, body: API.ChatAsideStart(
                                anchorMessageId: msg.id,
                                body: "",
                                harness: harness,
                                model: modelId,
                                secondOpinion: true
                            )),
                            invalidating: QueryInvalidation(resources: ["chats"])
                        )
                    } catch {
                        vlog("chat: startChatAside(secondOpinion) failed for \(chatId): \(error)")
                        let errMsg = (error as? APIError)?.userMessage ?? error.localizedDescription
                        context.showToast(ToastItemModel(id: "chat.second-opinion.err", title: "Couldn\u{2019}t ask for a second opinion", description: errMsg, tone: .error))
                    }
                }
            },
            replyVariants: model.replyVariants,
            onSelectReplyVariant: { userMessageId, index in
                model.replyVariants.select(chatId: chatId, userMessageId: userMessageId, index: index)
            },
            onEditLastUserMessage: { newBody in
                await editLastMessage(chatId: chatId, body: newBody)
            },
            onRegenerateMessage: { replyMsg, userMsgId, userBody, harness, modelId in
                model.replyVariants.archiveBeforeRegenerate(
                    chatId: chatId,
                    userMessageId: userMsgId,
                    reply: ChatReplyVariant(
                        id: replyMsg.id,
                        bodyMd: replyMsg.bodyMd,
                        model: replyMsg.model,
                        harness: replyMsg.harness?.rawValue,
                        createdAt: replyMsg.createdAt
                    )
                )
                return await editLastMessage(
                    chatId: chatId,
                    body: userBody,
                    harness: harness,
                    modelId: modelId
                )
            },
            readingMessageId: messageReader.activeMessageId,
            onToggleReadAloud: { msg, personaId, speakerName, bodyMd in
                companion.stopVoice()
                messageReader.toggle(
                    chatId: chatId,
                    messageId: msg.id,
                    personaId: personaId,
                    speakerName: speakerName,
                    bodyMd: bodyMd
                )
            },
            onSelectionAction: { msg, speaker, action, excerpt in
                let hostName = activePersona?.name ?? session?.persona?.name
                switch action {
                case .quote:
                    let text = ccChatSelectionQuotePrompt(selection: excerpt, speakerName: speaker, hostName: hostName)
                    model.prefillToken += 1
                    model.composerPrefill = ChatComposerPrefill(token: model.prefillToken, text: text)
                case .thread:
                    model.threadMessageId = msg.id
                    model.threadInitialDraft = ccChatSelectionThreadPrefill(selection: excerpt)
                    model.inspectorTabId = ChatInspectorLogic.threadTabId
                    model.inspectorOpen = true
                case .explain:
                    let text = ccChatSelectionExplainPrompt(selection: excerpt)
                    model.prefillToken += 1
                    model.composerPrefill = ChatComposerPrefill(token: model.prefillToken, text: text)
                case .clipToKnowledge:
                    model.saveWikiBodyOverride = excerpt
                    model.saveWikiTarget = msg
                }
            },
            onSaveAsTemplate: { body in
                model.saveTemplateBody = body
            },
            onEditSchedulePrompt: session?.scheduledTask.map { sched in
                { @MainActor in openScheduleEditor(taskId: sched.id) }
            },
            onMakeRecurring: session?.scheduledTask == nil ? { @MainActor body in
                openScheduleEditor(
                    taskId: nil,
                    seedPrompt: body,
                    attachChatId: chatId,
                    defaultPersonaId: activePersona?.id ?? session?.persona?.id,
                    defaultSpaceId: session?.space?.id
                )
            } : nil
        )
        .environment(\.chatOpenScriptInspector, { scriptId in
            model.openScriptInspector(scriptId: scriptId)
        })
    }

    @ViewBuilder
    private func forkSheet(session: API.ChatSession?, message: API.ChatMessage) -> some View {
        if let chatId {
            ChatForkSheetView(
                chatId: chatId,
                defaultTitle: session?.title ?? "",
                hasRepo: !(session?.repoUrl ?? "").isEmpty,
                message: message,
                onClose: { model.forkTarget = nil }
            )
        }
    }

    @ViewBuilder
    private func saveWikiSheet(session: API.ChatSession?, message: API.ChatMessage) -> some View {
        if let chatId {
            ChatSaveWikiSheetView(
                chatId: chatId,
                chatTitle: session?.title ?? "",
                bodyMd: model.saveWikiBodyOverride ?? message.bodyMd,
                onClose: {
                    model.saveWikiTarget = nil
                    model.saveWikiBodyOverride = nil
                }
            )
        }
    }

    // MARK: - Empty / Start State

    private func emptyChatView(
        personas: [API.Persona],
        activePersona: API.Persona?,
        suggestions: [API.ChatSuggestion],
        spaces: [API.ChatSpace]
    ) -> some View {
        let p = theme.palette
        return ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 10) {
                        if let persona = activePersona {
                            WorkPersonaAvatarView(id: persona.id, handle: nil, name: persona.name, size: 36, state: .idle, active: true, preferCharacter: true)
                        }
                        VStack(alignment: .leading, spacing: 2) {
                            Text(model.temporaryMode ? "Start a temporary conversation" : "Start a conversation")
                                .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                            if let persona = activePersona {
                                Text(model.temporaryMode
                                     ? "Off the record with \(persona.name) — no memory reads or writes, auto-pruned after 24h."
                                     : "Chatting with \(persona.name)")
                                    .font(.system(size: theme.pointSize(.body)))
                                    .foregroundStyle(p.secondaryText)
                            }
                        }
                    }
                }

                if !suggestions.isEmpty {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Suggestions")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(p.secondaryText)
                        ForEach(Array(suggestions.prefix(6).enumerated()), id: \.offset) { _, item in
                            Button {
                                Task { _ = await sendMessage(item.prompt, activePersona: activePersona) }
                            } label: {
                                HStack(spacing: 8) {
                                    Image(systemName: "sparkles")
                                        .foregroundStyle(p.accent)
                                    Text(item.title)
                                        .font(.system(size: theme.pointSize(.body)))
                                        .foregroundStyle(p.text)
                                        .lineLimit(2)
                                    Spacer(minLength: 4)
                                }
                                .padding(.horizontal, 12)
                                .padding(.vertical, 10)
                                .modifier(VesperHoverCardModifier(cornerRadius: 10))
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }

                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text("Spaces")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(p.secondaryText)
                        Spacer()
                        Button {
                            context.navigate("/spaces/new")
                        } label: {
                            Label("New Space", systemImage: "plus")
                                .font(.system(size: theme.pointSize(.small)))
                                .foregroundStyle(p.secondaryText)
                        }
                        .buttonStyle(.plain)
                    }
                    if spaces.isEmpty {
                        Button {
                            context.navigate("/spaces/new")
                        } label: {
                            HStack(spacing: 8) {
                                Image(systemName: "square.stack.3d.up")
                                    .foregroundStyle(p.accent)
                                Text("Create your first Space for focused work, repos, and Knowledge")
                                    .font(.system(size: theme.pointSize(.small)))
                                    .foregroundStyle(p.secondaryText)
                                Spacer()
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 10)
                            .modifier(VesperHoverCardModifier(cornerRadius: 10))
                        }
                        .buttonStyle(.plain)
                    } else {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 8) {
                                ForEach(spaces, id: \.id) { space in
                                    Button {
                                        context.navigate("/spaces/\(space.id)")
                                    } label: {
                                        HStack(spacing: 8) {
                                            Circle()
                                                .fill(Color(cssHex: SpacesLogic.colorHex(for: space.color)) ?? .green)
                                                .frame(width: 8, height: 8)
                                            VStack(alignment: .leading, spacing: 1) {
                                                Text(space.name)
                                                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                                    .foregroundStyle(p.text)
                                                    .lineLimit(1)
                                                let rc = space.repoCount ?? 0
                                                let kc = space.knowledgeCount ?? 0
                                                let tc = space.openTaskCount ?? 0
                                                let meta = [
                                                    rc > 0 ? "\(rc) repo\(rc == 1 ? "" : "s")" : nil,
                                                    kc > 0 ? "\(kc) Knowledge" : nil,
                                                    tc > 0 ? "\(tc) task\(tc == 1 ? "" : "s")" : nil,
                                                ].compactMap { $0 }.joined(separator: " · ")
                                                if !meta.isEmpty {
                                                    Text(meta)
                                                        .font(.system(size: theme.pointSize(.micro)))
                                                        .foregroundStyle(p.tertiaryText)
                                                        .lineLimit(1)
                                                }
                                            }
                                        }
                                        .padding(.horizontal, 12)
                                        .padding(.vertical, 8)
                                        .modifier(VesperHoverCardModifier(cornerRadius: 10))
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                        }
                    }
                }
            }
            .padding(28)
            .frame(maxWidth: 720, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }

    // MARK: - Observation

    private func watchKey(session: API.ChatSession?, liveSince: String?) -> String {
        let activeRunId = session?.state == .running ? (session?.currentRunId ?? "") : ""
        let activeSince = session?.state == .running ? (liveSince ?? "") : ""
        return "\(chatId ?? "")|\(activeRunId)|\(activeSince)"
    }

    private func watch(session: API.ChatSession?, liveSince: String?) {
        let store = context.store
        for key in watched { store.stopObserving(key) }
        var keys: [QueryKey] = []

        func track<V: Sendable>(_ req: APIRequest<V>) {
            store.observe(req)
            store.load(req)
            keys.append(req.key)
        }

        track(Self.bootRequest)
        track(Self.personasRequest)
        track(Self.spacesRequest)
        track(Self.modelsRequest)
        track(Self.suggestionsRequest)
        track(Self.dockRequest)
        track(Self.workflowsRequest)
        track(Self.repositoriesRequest)
        track(Self.promptTemplatesRequest)
        track(Self.scheduledTasksRequest)
        if let sessionRequest { track(sessionRequest) }
        if let messagesRequest { track(messagesRequest) }
        if let chatId { track(API.listChatSteers(id: chatId)) }
        if session?.state == .running, let runId = session?.currentRunId, !runId.isEmpty {
            track(ChatTurnActivity.liveEventsRequest(runId: runId, since: liveSince))
        }
        watched = keys
    }
}

import AppKit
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

    var inspectorOpen = false {
        // A focus is a one-off request; reopening the Turn tab later should show the latest turn.
        didSet { if !inspectorOpen { focusedScriptId = nil } }
    }
    var inspectorTabId = ""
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
    var steppingIntoRun = false
    var handingBackDevSession = false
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
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.vesperWindowVisible) private var windowVisible
    @AppStorage(ChatLiveThinkingPreference.defaultsKey) private var showLiveThinking = false

    @State private var model = ChatScreenModel()
    @State private var watched: [QueryKey] = []
    /// Live Voice: the persona takes over the chat while the person talks with it out loud.
    @State private var liveVoiceOpen = false
    @State private var messageReader = ChatMessageReader()
    @State private var lastDockFetch = Date()
    @State private var keyMonitor: Any?
    @State private var rollbackSheetTarget: ChatRollbackTarget?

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
    private static let scheduledTasksRequest = API.listScheduledTasks()

    private var chatId: String? {
        context.match.params["id"]
    }

    /// The chat's companion state; a chat not created yet shares one until it has an id.
    private var companion: ChatCompanion {
        ChatCompanions.companion(for: chatId ?? "new")
    }

    private var canvasesRequest: APIRequest<API.ChatCanvases>? {
        chatId.map { API.listChatCanvases(id: $0) }
    }

    private var messagesRequest: APIRequest<API.ListChatMessagesResponse>? {
        chatId.map { API.listChatMessages(id: $0, limit: 200) }
    }

    private var chatsRequest: APIRequest<API.ListChatsResponse> {
        API.listChats(
            archived: model.viewMode == .archived ? true : nil,
            personaId: ChatNav.listPersonaQuery(model.selectedPersonaId),
            space: model.selectedSpaceId.isEmpty ? nil : model.selectedSpaceId
        )
    }

    private var scheduledChatsRequest: APIRequest<API.ListChatsResponse> {
        API.listChats(
            personaId: ChatNav.listPersonaQuery(model.selectedPersonaId),
            space: model.selectedSpaceId.isEmpty ? "all" : model.selectedSpaceId,
            scheduled: true
        )
    }

    private var sessionRequest: APIRequest<API.ChatSession>? {
        chatId.map { API.getChat(id: $0) }
    }

    private var devSessionRequest: APIRequest<API.ChatDevSession>? {
        chatId.map { API.getChatDevSession(id: $0) }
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
        let devSession = devSessionRequest.flatMap { store.entry($0).data }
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

        VStack(spacing: 0) {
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
                    devSession: devSession,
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
                        if let chatId, let devSession,
                           DevTerminalLogic.isChatSessionActive(devSession) || devSession.state == .error {
                            stepIntoRunBanner(chatId: chatId, devSession: devSession)
                        }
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
        // Replies that arrive while the chat is open reveal at the persona's pace unless they
        // already streamed live into the transcript.
        .onChange(of: "\(chatId ?? "")|\(messages.last?.id ?? "")|\(personas.count)|\(messagesReady)", initial: true) { _, _ in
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
        .onChange(of: activeWizardMode, initial: true) { oldMode, newMode in
            if let newMode, (oldMode != newMode || (newMode == .harnessOnly && model.wizardStep != .connectHarness)) {
                model.wizardStep = OnboardingLogic.initialStep(for: newMode)
            }
        }
        .onChange(of: chatId) { oldId, newId in
            if oldId != newId {
                model.resetInspectorForChatSwitch()
                model.inlineRenamingChatId = nil
                model.inlineRenameDraft = ""
                if model.stoppingChatId == oldId { model.stoppingChatId = nil }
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
        .task(id: watchKey(session: session, liveSince: liveSince)) { watch(session: session, liveSince: liveSince) }
        .task(id: "\(chatId ?? "")|\(devSession?.state.rawValue ?? "")|\(devSession?.action?.value?.rawValue ?? "")|\(windowVisible && AppPowerState.shared.isActive)") {
            guard windowVisible && AppPowerState.shared.isActive,
                  let devReq = devSessionRequest,
                  let devSession else { return }
            if DevTerminalLogic.isChatSessionBusy(devSession) {
                while !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(1.5))
                    if Task.isCancelled { return }
                    _ = await context.store.refetch(devReq)
                }
            } else if devSession.state == .attached {
                while !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(5))
                    if Task.isCancelled { return }
                    _ = await context.store.refetch(devReq)
                }
            }
        }
        .task(id: windowVisible && AppPowerState.shared.isActive) {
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
        .task(id: "\(chatId ?? "")|\(session?.unread ?? 0)|\(session?.messageCount ?? 0)|\(context.isActiveTab)|\(windowVisible)") {
            await markReadIfNeeded(session: session)
        }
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
        .onChange(of: "\(chatId ?? "")|\(session?.isCoordinator == true ? "1" : "0")|\(session?.space?.id ?? "")") { _, _ in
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
        .sheet(isPresented: Binding(
            get: { model.renameTargetId != nil },
            set: { if !$0 { model.renameTargetId = nil } }
        )) {
            renameSheet()
        }
        .sheet(item: Binding(
            get: { model.forkTarget.map { MessageSheetTarget(message: $0) } },
            set: { if $0 == nil { model.forkTarget = nil } }
        )) { item in
            forkSheet(session: session, message: item.message)
        }
        .sheet(item: Binding(
            get: { model.saveWikiTarget.map { MessageSheetTarget(message: $0) } },
            set: { if $0 == nil { model.saveWikiTarget = nil } }
        )) { item in
            saveWikiSheet(session: session, message: item.message)
        }
        .sheet(isPresented: Binding(
            get: { model.saveTemplateBody != nil },
            set: { if !$0 { model.saveTemplateBody = nil } }
        )) {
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
            let tasks = store.entry(Self.scheduledTasksRequest).data?.tasks ?? []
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
        .alert(
            "Delete conversation?",
            isPresented: Binding(
                get: { model.deleteTargetId != nil },
                set: { if !$0 { model.deleteTargetId = nil } }
            )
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

    // MARK: - Header Bar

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
                let text = ChatQuoteLogic.quoteForComposer(body, mention: tag)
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
                    _ = try? await context.store.mutate(
                        API.startChatAside(id: chatId, body: API.ChatAsideStart(
                            anchorMessageId: msg.id,
                            body: "",
                            harness: harness,
                            model: modelId,
                            secondOpinion: true
                        )),
                        invalidating: QueryInvalidation(resources: ["chats"])
                    )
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
                    let text = ChatSelectionLogic.quotePrompt(selection: excerpt, speakerName: speaker, hostName: hostName)
                    model.prefillToken += 1
                    model.composerPrefill = ChatComposerPrefill(token: model.prefillToken, text: text)
                case .thread:
                    model.threadMessageId = msg.id
                    model.threadInitialDraft = ChatSelectionLogic.threadPrefill(selection: excerpt)
                    model.inspectorTabId = ChatInspectorLogic.threadTabId
                    model.inspectorOpen = true
                case .explain:
                    let text = ChatSelectionLogic.explainPrompt(selection: excerpt)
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
                projectKey: session?.project,
                bodyMd: model.saveWikiBodyOverride ?? message.bodyMd,
                onClose: {
                    model.saveWikiTarget = nil
                    model.saveWikiBodyOverride = nil
                }
            )
        }
    }

    private func headerBar(
        session: API.ChatSession?,
        devSession: API.ChatDevSession?,
        personas: [API.Persona],
        activePersona: API.Persona?,
        messages: [API.ChatMessage],
        pinnedCount: Int
    ) -> some View {
        let p = theme.palette
        let participants = session?.participants ?? []

        return HStack(spacing: 10) {
            if let session {
                if let parentId = session.parentCoordinatorChatId, !parentId.isEmpty {
                    coordinatorChildBreadcrumb(session: session, parentCoordinatorChatId: parentId)
                } else if session.isCoordinator == true {
                    coordinatorHeaderPill(session: session)
                }

                WorkPersonaAvatarView(
                    id: session.persona?.id,
                    handle: nil,
                    name: session.persona?.name ?? session.agent.name,
                    size: 22,
                    state: session.state == .running ? .working : .idle,
                    active: session.state == .running,
                    preferCharacter: true
                )
                ChatHeaderTitleView(
                    session: session,
                    isEditing: model.inlineRenamingChatId == session.id,
                    isSaving: model.inlineRenameSaving,
                    draft: $model.inlineRenameDraft,
                    onBeginEdit: {
                        model.inlineRenameDraft = session.title
                        model.inlineRenamingChatId = session.id
                    },
                    onCommit: { commitInlineRename(session: session) },
                    onCancel: {
                        model.inlineRenamingChatId = nil
                        model.inlineRenameDraft = ""
                    }
                )

                if session.temporary == true {
                    HStack(spacing: 4) {
                        Image(systemName: "eye.slash")
                            .imageScale(.small)
                        Text("Temporary")
                    }
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(p.surface, in: Capsule())
                    .overlay(Capsule().strokeBorder(p.border, style: StrokeStyle(lineWidth: 1, dash: [3, 2])))
                    .help("Temporary chat: no memory reads or writes, excluded from search, auto-deleted after 24h idle.")
                }

                if let vmDepsResp = context.store.entry(API.listChatVMDependencies(id: session.id)).data,
                   let vmPill = VMDepsDisplay.headerPillSummary(response: vmDepsResp) {
                    ChatVMHeaderPillView(response: vmDepsResp, summary: vmPill)
                }

                if let sched = session.scheduledTask {
                    ChatScheduleHeaderPill(
                        summary: sched,
                        isRunning: session.state == .running || sched.lastRunState == .running,
                        isMutating: model.mutatingScheduleTaskId == sched.id,
                        onToggleEnabled: { enabled in
                            toggleScheduledTaskEnabled(taskId: sched.id, enabled: enabled)
                        },
                        onRunNow: {
                            runScheduledTaskNow(taskId: sched.id, name: sched.name)
                        },
                        onEditSchedule: {
                            openScheduleEditor(taskId: sched.id)
                        },
                        onOpenAllSchedules: {
                            context.navigate("/scheduled")
                        }
                    )
                    if let space = session.space {
                        ChatSpaceHeaderChip(space: space) {
                            context.navigate("/spaces/\(space.id)")
                        }
                    }
                }

                if personas.count > 1 || participants.count > 1 {
                    ChatParticipantsPopoverView(
                        session: session,
                        allPersonas: personas,
                        onSendRoundtable: { prompt in
                            await sendMessage(prompt, activePersona: activePersona)
                        }
                    )
                }
            } else {
                Text("New conversation")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                if !personas.isEmpty {
                    Picker("Persona", selection: Binding(
                        get: { model.newChatPersonaId ?? activePersona?.id ?? "" },
                        set: { model.newChatPersonaId = $0.isEmpty ? nil : $0 }
                    )) {
                        ForEach(personas, id: \.id) { persona in
                            Text(persona.name).tag(persona.id)
                        }
                    }
                    .frame(maxWidth: 170)
                }

                Button {
                    model.temporaryMode.toggle()
                } label: {
                    HStack(spacing: 4) {
                        Image(systemName: model.temporaryMode ? "eye.slash.fill" : "eye.slash")
                            .imageScale(.small)
                        Text("Temporary")
                            .lineLimit(1)
                    }
                    .font(.system(size: theme.pointSize(.small), weight: model.temporaryMode ? .semibold : .regular))
                    .foregroundStyle(model.temporaryMode ? p.accent : p.secondaryText)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(model.temporaryMode ? p.selected : p.surface, in: Capsule())
                    .overlay(
                        Capsule().strokeBorder(
                            model.temporaryMode ? p.accent.opacity(0.7) : p.border,
                            style: StrokeStyle(lineWidth: 1, dash: model.temporaryMode ? [4, 2] : [])
                        )
                    )
                }
                .buttonStyle(.plain)
                .help("Temporary chat (/temp): no memory reads or writes, excluded from search, auto-deleted after 24h idle.")
                .accessibilityLabel(model.temporaryMode ? "Disable temporary chat" : "Enable temporary chat")
            }

            Spacer(minLength: 8)

            if let session, let sched = session.scheduledTask {
                ChatFreshContextHeaderBadge(freshPerRun: sched.freshContextPerRun)
                ChatRunNowHeaderButton(
                    isRunning: session.state == .running || sched.lastRunState == .running,
                    disabled: model.mutatingScheduleTaskId == sched.id
                ) {
                    runScheduledTaskNow(taskId: sched.id, name: sched.name)
                }
            }

            if let session,
               (devSession?.available == true || !(session.repoUrl ?? "").isEmpty || session.currentRunId != nil) {
                let isSteppedIn = devSession.map(DevTerminalLogic.isChatSessionActive) ?? false
                Button {
                    stepIntoRun(chatId: session.id, devSession: devSession)
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: isSteppedIn ? "terminal.fill" : "terminal")
                            .imageScale(.small)
                        Text(isSteppedIn ? "Stepped In · /dev" : "Step Into Run")
                            .lineLimit(1)
                    }
                    .font(.system(size: theme.pointSize(.small), weight: isSteppedIn ? .semibold : .medium))
                    .foregroundStyle(isSteppedIn ? p.accent : p.text)
                    .padding(.horizontal, 9)
                    .padding(.vertical, 4)
                    .background(isSteppedIn ? p.accent.opacity(0.14) : p.surface, in: Capsule())
                    .overlay(Capsule().stroke(isSteppedIn ? p.accent.opacity(0.55) : p.border, lineWidth: 1))
                    .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                .disabled(model.steppingIntoRun)
                .help(isSteppedIn
                      ? "Focus the /dev split pane attached to this chat\u{2019}s microVM"
                      : "Pause the turn and attach LazyVim + tmux directly into this chat run\u{2019}s microVM")
            }

            if let session {
                ChatContextMeterView(
                    session: session,
                    messages: messages,
                    pinnedCount: pinnedCount,
                    openRequestToken: model.contextPopoverToken,
                    onCompact: { focus in await compactChat(focus: focus) }
                )
            }

            Button {
                showLiveThinking.toggle()
            } label: {
                HStack(spacing: 4) {
                    Image(systemName: "brain.head.profile")
                        .imageScale(.small)
                    Text("Thinking")
                        .lineLimit(1)
                }
                .font(.system(size: theme.pointSize(.small), weight: showLiveThinking ? .semibold : .regular))
                .foregroundStyle(showLiveThinking ? p.accent : p.secondaryText)
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .background(showLiveThinking ? p.selected : Color.clear, in: Capsule())
                .overlay(Capsule().stroke(showLiveThinking ? p.accent.opacity(0.45) : Color.clear))
                .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .help(showLiveThinking ? "Hide live thinking blocks (/thinking off)" : "Stream live thinking blocks inline (/thinking on)")
            .accessibilityLabel(showLiveThinking ? "Hide live thinking" : "Show live thinking")

            if let session, !messages.isEmpty {
                exportChatMenu(session: session, activePersona: activePersona, messages: messages)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .background(p.background)
    }

    // MARK: - Space Coordinator Chrome

    private func coordinatorHeaderPill(session: API.ChatSession) -> some View {
        let p = theme.palette
        return HStack(spacing: 6) {
            HStack(spacing: 4) {
                Image(systemName: "sparkles")
                    .font(.system(size: 10, weight: .semibold))
                Text("Coordinator")
            }
            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
            .foregroundStyle(p.accent)
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(p.accent.opacity(0.14), in: Capsule())

            if let space = session.space {
                ChatSpaceHeaderChip(space: space) {
                    context.navigate("/spaces/\(space.id)")
                }
            }
        }
    }

    private func coordinatorChildBreadcrumb(session: API.ChatSession, parentCoordinatorChatId: String) -> some View {
        let p = theme.palette
        let spaceName = session.space?.name ?? "Space"
        let stateColor: Color = switch session.coordinatorState {
        case .working: theme.swiftUIColor("state-done", fallback: .green)
        case .waitingOnYou, .pausedBudget: theme.swiftUIColor("state-waiting", fallback: .orange)
        case .readyForReview: p.accent
        default: p.secondaryText
        }

        return HStack(spacing: 6) {
            Button {
                context.navigate("/chat/\(parentCoordinatorChatId)")
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: "arrow.left")
                        .font(.system(size: 10, weight: .semibold))
                    Text("Coordinator \u{00B7} \(spaceName)")
                        .lineLimit(1)
                }
                .font(.system(size: theme.pointSize(.small), weight: .medium))
                .foregroundStyle(p.text)
                .padding(.horizontal, 9)
                .padding(.vertical, 4)
                .background(p.surface, in: Capsule())
                .overlay(Capsule().stroke(p.border, lineWidth: 1))
                .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .help("Back to \(spaceName) Coordinator")

            if let state = session.coordinatorState {
                HStack(spacing: 4) {
                    Circle().fill(stateColor).frame(width: 6, height: 6)
                    Text(SpaceCoordinatorLogic.stateLabel(state))
                }
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .foregroundStyle(stateColor)
                .padding(.horizontal, 7)
                .padding(.vertical, 3)
                .background(stateColor.opacity(0.12), in: Capsule())
            }

            if let tier = session.coordinatorTier {
                Text(SpaceCoordinatorLogic.tierLabel(tier))
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(p.surface, in: Capsule())
                    .overlay(Capsule().stroke(p.border, lineWidth: 1))
            }

            if session.tokenBudgetCap != nil || (session.tokensUsed ?? 0) > 0 {
                Text(SpaceCoordinatorLogic.budgetLabel(used: session.tokensUsed ?? 0, cap: session.tokenBudgetCap))
                    .font(.system(size: theme.pointSize(.micro)).monospacedDigit())
                    .foregroundStyle(p.tertiaryText)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(p.surface, in: Capsule())
                    .overlay(Capsule().stroke(p.border, lineWidth: 1))
                    .help("Thread token spend vs. budget cap")
            }
        }
    }

    private func coordinatorPausedBudgetBanner(session: API.ChatSession, spaceId: String) -> some View {
        let p = theme.palette
        let warn = theme.swiftUIColor("state-waiting", fallback: .orange)
        let reasonText = session.budgetPausedReason == .rateLimit
            ? "Paused after hitting a provider rate limit."
            : "Paused after reaching its token budget cap (\(SpaceCoordinatorLogic.budgetLabel(used: session.tokensUsed ?? 0, cap: session.tokenBudgetCap)))."

        return HStack(spacing: 10) {
            Image(systemName: "pause.circle.fill")
                .foregroundStyle(warn)
            VStack(alignment: .leading, spacing: 2) {
                Text("Child thread paused")
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(p.text)
                Text(reasonText)
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.secondaryText)
            }
            Spacer(minLength: 8)
            Button("Continue (+\(SpacesLogic.formatTokens(SpaceCoordinatorLogic.defaultContinueTokens)))") {
                decideChildBudget(
                    spaceId: spaceId,
                    chatId: session.id,
                    body: API.SpaceThreadBudgetDecision(
                        action: .`continue`,
                        addTokens: SpaceCoordinatorLogic.defaultContinueTokens
                    )
                )
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)

            Button("Uncap") {
                decideChildBudget(
                    spaceId: spaceId,
                    chatId: session.id,
                    body: API.SpaceThreadBudgetDecision(action: .`continue`, uncap: true)
                )
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            Button("Stop & summarize") {
                decideChildBudget(
                    spaceId: spaceId,
                    chatId: session.id,
                    body: API.SpaceThreadBudgetDecision(action: .stop)
                )
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            if model.decidingBudget {
                ProgressView().controlSize(.mini)
            }
        }
        .disabled(model.decidingBudget)
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(warn.opacity(0.10))
        .overlay(alignment: .top) {
            Rectangle().fill(warn.opacity(0.35)).frame(height: 1)
        }
    }

    private func decideChildBudget(spaceId: String, chatId: String, body: API.SpaceThreadBudgetDecision) {
        guard !model.decidingBudget else { return }
        model.decidingBudget = true
        Task {
            defer { model.decidingBudget = false }
            do {
                _ = try await context.store.mutate(
                    API.decideSpaceThreadBudget(spaceId: spaceId, chatId: chatId, body: body),
                    invalidating: QueryInvalidation(resources: ["chats", "chat-spaces", "spaces", "inbox"])
                )
            } catch {
                context.showToast(ToastItemModel(
                    id: "chat.budget.decide",
                    title: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                ))
            }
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

    // MARK: - Chrome & Sidebar

    private func currentCanvases() -> [API.ChatCanvasSummary] {
        canvasesRequest.flatMap { context.store.entry($0).data?.canvases } ?? []
    }

    private func applyInspectorQuery(_ query: [String: String], canvases: [API.ChatCanvasSummary]) {
        guard chatId != nil else { return }
        if let canvasId = query["canvas"], !canvasId.isEmpty, canvasId != "none" {
            let isDesign = canvases.first(where: { $0.id == canvasId })?.kind == .design
            if isDesign {
                model.activeDesignId = canvasId
                model.inspectorTabId = ChatInspectorLogic.designTabId
            } else {
                model.activeCanvasId = canvasId
                model.inspectorTabId = ChatInspectorLogic.canvasTabId
            }
            model.inspectorOpen = true
        }
        if let code = query["code"], code == "open" || code == "full" {
            model.forceShowCode = true
            model.workbenchInitialMode = .branch
            model.inspectorTabId = ChatInspectorLogic.turnTabId
            model.inspectorOpen = true
        }
        if let pg = query["playground"], pg == "open" || pg == "full" {
            model.workbenchInitialMode = .visual
            model.inspectorTabId = ChatInspectorLogic.turnTabId
            model.inspectorOpen = true
        }
        if let thread = query["thread"], !thread.isEmpty {
            model.threadMessageId = thread
            model.inspectorTabId = ChatInspectorLogic.threadTabId
            model.inspectorOpen = true
        }
        if let panel = query["panel"] {
            if let wbMode = ChatInspectorLogic.workbenchMode(forLegacyPanel: panel) {
                if wbMode == .branch { model.forceShowCode = true }
                model.workbenchInitialMode = wbMode
                model.inspectorTabId = ChatInspectorLogic.turnTabId
                model.inspectorOpen = true
            } else if [
                ChatInspectorLogic.runsTabId,
                ChatInspectorLogic.designTabId,
                ChatInspectorLogic.canvasTabId,
                ChatInspectorLogic.threadTabId,
                ChatInspectorLogic.outlineTabId,
                ChatInspectorLogic.relatedTabId,
            ].contains(panel) {
                model.inspectorTabId = panel
                model.inspectorOpen = true
            }
        }
    }

    private func installInspectorView() {
        let model = model
        let context = context
        context.inspectorView = { tabId in
            if tabId == ChatInspectorLogic.coordinatorTabId,
               let currentChatId = context.match.params["id"],
               let spaceId = context.store.entry(API.getChat(id: currentChatId)).data?.space?.id,
               !spaceId.isEmpty {
                return AnyView(
                    SpaceCoordinatorRailView(spaceId: spaceId, compact: true)
                        .id("coordinator:\(spaceId)")
                        .environment(context)
                        .environment(\.vesperTheme, model.theme)
                        .environment(\.colorScheme, model.colorScheme)
                )
            }
            if tabId == ChatInspectorLogic.runsTabId,
               let currentChatId = context.match.params["id"] {
                return AnyView(
                    ChatRunsInspectorView(
                        chatId: currentChatId,
                        isMutating: model.mutatingScheduleTaskId != nil,
                        onJumpToMessage: { messageId in
                            model.scrollToken += 1
                            model.scrollToMessageRequest = ChatScrollMessageRequest(token: model.scrollToken, messageId: messageId)
                        },
                        onRunNow: { taskId, name in
                            runScheduledTaskNow(taskId: taskId, name: name)
                        },
                        onToggleEnabled: { taskId, enabled in
                            toggleScheduledTaskEnabled(taskId: taskId, enabled: enabled)
                        },
                        onEditSchedule: { taskId in
                            openScheduleEditor(taskId: taskId)
                        }
                    )
                    .id("runs:\(currentChatId)")
                    .environment(context)
                    .environment(\.vesperTheme, model.theme)
                    .environment(\.colorScheme, model.colorScheme)
                )
            }
            if tabId == ChatInspectorLogic.turnTabId,
               let currentChatId = context.match.params["id"] {
                return AnyView(
                    ChatTurnInspectorView(
                        chatId: currentChatId,
                        forceShowCode: model.forceShowCode,
                        initialMode: model.workbenchInitialMode,
                        onConsumeInitialMode: {
                            model.workbenchInitialMode = nil
                        },
                        onOpenDesign: { designId in
                            model.activeDesignId = designId
                            model.inspectorTabId = ChatInspectorLogic.designTabId
                            model.inspectorOpen = true
                        },
                        onOpenCanvas: { canvasId in
                            model.activeCanvasId = canvasId
                            model.inspectorTabId = ChatInspectorLogic.canvasTabId
                            model.inspectorOpen = true
                        },
                        onOpenRollback: {
                            rollbackSheetTarget = ChatRollbackTarget(chatId: currentChatId, turnArg: nil)
                        },
                        onStepIntoRun: {
                            let currentDev = context.store.entry(API.getChatDevSession(id: currentChatId)).data
                            stepIntoRun(chatId: currentChatId, devSession: currentDev)
                        },
                        onOpenPlaygroundURL: { url in
                            NSWorkspace.shared.open(url)
                        },
                        focusScriptId: model.focusedScriptId
                    )
                    .id("turn:\(currentChatId)")
                    .environment(context)
                    .environment(\.vesperTheme, model.theme)
                    .environment(\.colorScheme, model.colorScheme)
                )
            }
            if tabId == ChatInspectorLogic.threadTabId,
               let currentChatId = context.match.params["id"],
               let msgId = model.threadMessageId, !msgId.isEmpty {
                return AnyView(
                    ChatThreadInspectorView(
                        chatId: currentChatId,
                        messageId: msgId,
                        initialDraft: model.threadInitialDraft
                    )
                        .id("\(currentChatId):\(msgId)")
                        .environment(context)
                        .environment(\.vesperTheme, model.theme)
                        .environment(\.colorScheme, model.colorScheme)
                )
            }
            if tabId == ChatInspectorLogic.outlineTabId,
               let currentChatId = context.match.params["id"] {
                return AnyView(
                    ChatOutlineInspectorView(chatId: currentChatId) { messageId in
                        model.scrollToken += 1
                        model.scrollToMessageRequest = ChatScrollMessageRequest(token: model.scrollToken, messageId: messageId)
                    }
                    .id("outline:\(currentChatId)")
                    .environment(context)
                    .environment(\.vesperTheme, model.theme)
                    .environment(\.colorScheme, model.colorScheme)
                )
            }
            if tabId == ChatInspectorLogic.relatedTabId,
               let currentChatId = context.match.params["id"] {
                return AnyView(
                    RelatedContextInspectorView(kind: "chat", sourceId: currentChatId)
                        .id("related:\(currentChatId)")
                        .environment(context)
                        .environment(\.vesperTheme, model.theme)
                        .environment(\.colorScheme, model.colorScheme)
                )
            }
            return nil
        }
    }

    private func installCommandHandler() {
        let model = model
        let context = context
        context.onCommand = { command in
            switch command {
            case .inspectorVisibility(let open):
                model.inspectorOpen = open
                return
            case .inspectorSelectTab(let tabId):
                model.inspectorTabId = tabId
                model.inspectorOpen = true
                return
            case .inspectorAction(let tabId, let actionId, let itemId, _):
                if tabId == ChatInspectorLogic.turnTabId,
                   actionId == ChatInspectorLogic.jumpTurnActionId,
                   let itemId {
                    model.scrollToken += 1
                    model.scrollToMessageRequest = ChatScrollMessageRequest(token: model.scrollToken, messageId: itemId)
                } else if tabId == ChatInspectorLogic.threadTabId,
                          actionId == ChatInspectorLogic.closeActionId {
                    model.threadMessageId = nil
                    if model.inspectorTabId == ChatInspectorLogic.threadTabId {
                        model.inspectorTabId = ChatInspectorLogic.turnTabId
                        model.inspectorOpen = false
                    }
                } else if tabId == ChatInspectorLogic.designTabId,
                          actionId == ChatInspectorLogic.reviewActionId {
                    model.designReviewing.toggle()
                }
                return
            case .panelEvent(let tabId, let event, let payloadJson):
                if event == "close" {
                    if tabId == ChatInspectorLogic.threadTabId {
                        model.threadMessageId = nil
                        model.inspectorTabId = ChatInspectorLogic.turnTabId
                    }
                    model.inspectorOpen = false
                } else if tabId == ChatInspectorLogic.designTabId, event == "review",
                          let on = ChatInspectorLogic.parseDesignReviewToggle(from: payloadJson) {
                    model.designReviewing = on
                }
                return
            default:
                break
            }
            if let targetStep = OnboardingLogic.stepFromNavCommand(command) {
                if targetStep.rawValue < model.wizardStep.rawValue {
                    model.wizardStep = targetStep
                }
                return
            }
            if let spaceAction = SpacesLogic.navAction(for: command) {
                switch spaceAction {
                case .newSpace:
                    context.navigate("/spaces/new")
                case .openSpace(let id, let newTab):
                    let path = "/spaces/\(id)"
                    if newTab { context.openInNewTab(path) } else { context.navigate(path) }
                case .openChat(let id, let newTab):
                    let path = "/chat/\(id)"
                    if newTab { context.openInNewTab(path) } else { context.navigate(path) }
                }
                return
            }
            guard let action = ChatNav.action(for: command) else { return }
            switch action {
            case .newChat(let personaId):
                model.newChatPersonaId = personaId
                context.navigate("/chat")
            case .newSpace:
                context.navigate("/spaces")
            case .newScheduledChat:
                openScheduleEditor(taskId: nil)
            case .openAllSchedules(let newTab):
                if newTab { context.openInNewTab("/scheduled") } else { context.navigate("/scheduled") }
            case .selectChat(let id, let newTab):
                let suffix = model.viewMode == .archived ? "?view=archived" : ""
                let path = "/chat/\(id)\(suffix)"
                if newTab { context.openInNewTab(path) } else { context.navigate(path) }
            case .selectSearchHit(let messageId, let newTab):
                let trimmed = model.searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
                if trimmed.count >= 2,
                   let hit = context.store.entry(API.searchChats(q: trimmed)).data?.hits.first(where: { $0.messageId == messageId }) {
                    let path = "/chat/\(hit.chatId)?message=\(hit.messageId)"
                    if newTab { context.openInNewTab(path) } else { context.navigate(path) }
                }
            case .selectSpace(let id, let newTab):
                let path = "/spaces/\(id)"
                if newTab { context.openInNewTab(path) } else { context.navigate(path) }
            case .selectView(let mode):
                model.viewMode = mode
            case .filterSpace(let spaceId):
                model.selectedSpaceId = spaceId
            case .filterPersona(let personaId), .pickPersona(let personaId):
                model.selectedPersonaId = personaId
            case .search(let query):
                model.searchQuery = query
            case .renameChat(let id):
                let chats = context.store.entry(chatsRequest).data?.chats ?? []
                let schedChats = context.store.entry(scheduledChatsRequest).data?.chats ?? []
                model.renameDraft = (chats + schedChats).first(where: { $0.id == id })?.title ?? ""
                model.renameTargetId = id
            case .pinChat(let id, let pinned):
                model.togglePin(id, pinned: pinned)
            case .archiveChat(let id):
                archiveChat(id: id, archived: true)
            case .restoreChat(let id):
                archiveChat(id: id, archived: false)
            case .deleteChat(let id):
                model.deleteTargetId = id
            case .runScheduledNow(let chatId):
                if let info = scheduledTaskInfo(forChatId: chatId) {
                    runScheduledTaskNow(taskId: info.id, name: info.name)
                }
            case .toggleScheduledEnabled(let chatId):
                if let info = scheduledTaskInfo(forChatId: chatId) {
                    toggleScheduledTaskEnabled(taskId: info.id, enabled: !info.enabled)
                }
            case .editSchedule(let chatId):
                openScheduleEditor(taskId: scheduledTaskInfo(forChatId: chatId)?.id)
            }
        }
    }

    // MARK: - Actions & Mutations

    private func scheduledTaskInfo(forChatId targetChatId: String) -> (id: String, name: String, enabled: Bool)? {
        let schedChats = context.store.entry(scheduledChatsRequest).data?.chats ?? []
        let regularChats = context.store.entry(chatsRequest).data?.chats ?? []
        if let summary = (schedChats + regularChats).first(where: { $0.id == targetChatId })?.scheduledTask {
            return (summary.id, summary.name, summary.enabled)
        }
        if let task = context.store.entry(Self.scheduledTasksRequest).data?.tasks.first(where: { $0.chatId == targetChatId }) {
            return (task.id, task.name, task.enabled)
        }
        return nil
    }

    private func openScheduleEditor(
        taskId: String?,
        seedPrompt: String? = nil,
        attachChatId: String? = nil,
        defaultPersonaId: String? = nil,
        defaultSpaceId: String? = nil
    ) {
        if let taskId, !taskId.isEmpty {
            let tasks = context.store.entry(Self.scheduledTasksRequest).data?.tasks ?? []
            if tasks.contains(where: { $0.id == taskId }) {
                model.scheduleSheet = ChatScreenModel.ScheduleSheetItem(mode: .edit(taskId: taskId))
            } else {
                Task {
                    _ = await context.store.refetch(Self.scheduledTasksRequest)
                    model.scheduleSheet = ChatScreenModel.ScheduleSheetItem(mode: .edit(taskId: taskId))
                }
            }
        } else {
            model.scheduleSheet = ChatScreenModel.ScheduleSheetItem(
                mode: .create(
                    seedPrompt: seedPrompt,
                    attachChatId: attachChatId,
                    defaultPersonaId: defaultPersonaId ?? model.newChatPersonaId,
                    defaultSpaceId: defaultSpaceId ?? (model.selectedSpaceId.isEmpty ? nil : model.selectedSpaceId)
                )
            )
        }
    }

    private func runScheduledTaskNow(taskId: String, name: String) {
        guard model.mutatingScheduleTaskId == nil else { return }
        model.mutatingScheduleTaskId = taskId
        Task {
            defer { model.mutatingScheduleTaskId = nil }
            do {
                _ = try await context.store.mutate(
                    API.runScheduledTask(id: taskId),
                    invalidating: QueryInvalidation(resources: ["scheduled-tasks", "chats", "runs"])
                )
                context.showToast(ToastItemModel(id: "sched.run.\(taskId)", title: "Running \(name)…", tone: .neutral))
            } catch {
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(ToastItemModel(id: "sched.run.err.\(taskId)", title: msg, tone: .error))
            }
        }
    }

    private func toggleScheduledTaskEnabled(taskId: String, enabled: Bool) {
        guard model.mutatingScheduleTaskId == nil else { return }
        model.mutatingScheduleTaskId = taskId
        Task {
            defer { model.mutatingScheduleTaskId = nil }
            var tasks = context.store.entry(Self.scheduledTasksRequest).data?.tasks ?? []
            if !tasks.contains(where: { $0.id == taskId }) {
                tasks = (await context.store.refetch(Self.scheduledTasksRequest)).data?.tasks ?? []
            }
            guard let task = tasks.first(where: { $0.id == taskId }) else {
                context.showToast(ToastItemModel(id: "sched.toggle.missing", title: "Scheduled task not found", tone: .error))
                return
            }
            var draft = ScheduledLogic.TaskDraft.from(task)
            draft.enabled = enabled
            do {
                _ = try await context.store.mutate(
                    API.updateScheduledTask(id: task.id, body: draft.toInput()),
                    invalidating: QueryInvalidation(resources: ["scheduled-tasks", "chats"])
                )
                context.showToast(ToastItemModel(
                    id: "sched.toggle.\(taskId)",
                    title: enabled ? "Schedule resumed" : "Schedule paused",
                    tone: .success
                ))
            } catch {
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(ToastItemModel(id: "sched.toggle.err.\(taskId)", title: msg, tone: .error))
            }
        }
    }

    private func resolvedPersona(session: API.ChatSession?, personas: [API.Persona]) -> API.Persona? {
        if let id = session?.persona?.id, let match = personas.first(where: { $0.id == id }) {
            return match
        }
        if let picked = model.newChatPersonaId, let match = personas.first(where: { $0.id == picked }) {
            return match
        }
        return personas.first(where: { $0.isDefault }) ?? personas.first
    }

    private func submitFromComposer(_ submission: ChatComposerSubmission, activePersona: API.Persona?) async -> String? {
        let originChatId = chatId
        if let originChatId { model.submittingChatId = originChatId }
        defer {
            if let originChatId, model.submittingChatId == originChatId {
                model.submittingChatId = nil
            }
        }
        if let chatId {
            do {
                switch submission.mode {
                case .steer:
                    _ = try await context.store.mutate(
                        API.steerChat(id: chatId, body: API.ChatSteerCreate(body: submission.body)),
                        invalidating: QueryInvalidation(resources: ["chats"])
                    )
                    return nil
                case .queue:
                    let queued = try await context.store.mutate(
                        API.queueChatFollowup(id: chatId, body: API.ChatMessageEdit(body: submission.body))
                    )
                    if context.store.entry(API.getChat(id: chatId)).data?.state == .running {
                        let followupsReq = API.listChatFollowups(id: chatId)
                        context.store.setData(
                            ChatFollowupLogic.appending(queued, to: context.store.entry(followupsReq).data),
                            for: followupsReq
                        )
                    }
                    context.store.invalidate(QueryInvalidation(resources: ["chats"]))
                    return nil
                case .aside:
                    _ = try await context.store.mutate(
                        API.startChatAside(id: chatId, body: API.ChatAsideStart(
                            body: submission.body,
                            effort: model.selectedEffort,
                            harness: model.selectedHarness,
                            model: model.selectedModel
                        )),
                        invalidating: QueryInvalidation(resources: ["chats"])
                    )
                    return nil
                case .send, .interrupt:
                    break
                }
            } catch {
                return (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
        return await sendMessage(
            submission.body,
            activePersona: activePersona,
            attachmentIds: submission.attachmentIds,
            contextRefs: submission.contextRefs,
            research: submission.research
        )
    }

    private func sendMessage(
        _ body: String,
        activePersona: API.Persona?,
        attachmentIds: [String] = [],
        contextRefs: [API.ChatContextRef]? = nil,
        research: Bool = false,
        voice: Bool = false
    ) async -> String? {
        let originChatId = chatId
        let ownedSubmit = originChatId != nil && model.submittingChatId != originChatId
        if ownedSubmit { model.submittingChatId = originChatId }
        defer {
            if ownedSubmit, model.submittingChatId == originChatId {
                model.submittingChatId = nil
            }
        }
        // Sending shows the rest of a reply that's still revealing.
        companion.finishReveal()
        let msg = API.NewChatMessage(
            attachmentIds: attachmentIds.isEmpty ? nil : attachmentIds,
            body: body,
            contextRefs: contextRefs,
            effort: model.selectedEffort.map { API.NewChatMessage.Effort(rawValue: $0.rawValue) },
            harness: model.selectedHarness,
            model: model.selectedModel,
            research: research ? true : nil,
            voice: voice ? true : nil
        )
        do {
            if let chatId {
                let posted = try await context.store.mutate(
                    API.postChatMessage(id: chatId, body: msg)
                )
                // Seed both session and message list together so the live working card starts
                // scoped to the new user message's timestamp before the background refetch lands.
                context.chatStreams.beginNewTurn(chatId: chatId)
                context.store.setData(posted.chat, for: API.getChat(id: chatId))
                let listReq = API.listChatMessages(id: chatId, limit: 200)
                if var existing = context.store.entry(listReq).data,
                   !existing.messages.contains(where: { $0.id == posted.message.id }) {
                    existing.messages.append(posted.message)
                    context.store.setData(existing, for: listReq)
                }
                context.store.invalidate(QueryInvalidation(resources: ["chats"]))
            } else {
                let isTemporary = model.temporaryMode
                let created = try await context.store.mutate(
                    API.createChat(body: API.NewChat(
                        effort: model.selectedEffort,
                        harness: model.selectedHarness,
                        message: msg,
                        model: model.selectedModel,
                        personaId: activePersona?.id,
                        repoUrl: model.selectedRepoUrl,
                        spaceId: model.selectedSpaceId.isEmpty ? nil : model.selectedSpaceId,
                        temporary: isTemporary ? true : nil
                    )),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                model.temporaryMode = false
                context.navigate("/chat/\(created.id)")
            }
            return nil
        } catch {
            return (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func setChatRepository(_ repoUrl: String) async -> String? {
        guard let chatId else {
            model.selectedRepoUrl = repoUrl
            return nil
        }
        do {
            _ = try await context.store.mutate(
                API.setChatRepository(id: chatId, body: API.SetChatRepositoryBody(repository: repoUrl)),
                invalidating: QueryInvalidation(resources: ["chats"])
            )
            return nil
        } catch {
            return (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func compactChat(focus: String?) async -> String? {
        guard let chatId else { return "Start a conversation before compacting." }
        do {
            _ = try await context.store.mutate(
                API.compactChat(id: chatId, body: API.CompactChatRequest(focus: focus)),
                invalidating: QueryInvalidation(resources: ["chats"])
            )
            return nil
        } catch {
            return (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func startChatWorkflow(workflowId: String, input: String) async -> String? {
        guard let chatId else { return "Open a conversation to run a workflow." }
        do {
            _ = try await context.store.mutate(
                API.startChatWorkflow(id: chatId, body: API.WorkflowRunStart(input: input, workflowId: workflowId)),
                invalidating: QueryInvalidation(resources: ["chats", "workflows"])
            )
            return nil
        } catch {
            return (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func startChatMusic(prompt: String) async -> String? {
        guard let chatId else { return "Open a conversation to generate music." }
        do {
            _ = try await context.store.mutate(
                API.startChatMusic(id: chatId, body: API.StartChatMusicRequest(prompt: prompt)),
                invalidating: QueryInvalidation(resources: ["chats"])
            )
            return nil
        } catch {
            return (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func startCompareAside(option: ChatCompareOption, question: String) async -> String? {
        guard let chatId else { return "Open a conversation to compare with another model." }
        do {
            _ = try await context.store.mutate(
                API.startChatAside(id: chatId, body: API.ChatAsideStart(
                    body: question,
                    harness: API.Harness(rawValue: option.harness),
                    model: option.model,
                    secondOpinion: true
                )),
                invalidating: QueryInvalidation(resources: ["chats"])
            )
            return nil
        } catch {
            return (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func cancelActiveTurn() async {
        guard let chatId else { return }
        model.stoppingChatId = chatId
        do {
            _ = try await context.store.mutate(
                API.cancelChatTurn(id: chatId),
                invalidating: QueryInvalidation(resources: ["chats"])
            )
        } catch {
            if model.stoppingChatId == chatId {
                model.stoppingChatId = nil
            }
        }
    }

    private func editLastMessage(
        chatId: String,
        body: String,
        harness: API.Harness? = nil,
        modelId: String? = nil,
        effort: API.ChatEffort? = nil
    ) async -> String? {
        companion.finishReveal()
        do {
            let resp = try await context.store.mutate(
                API.editLastChatMessage(
                    id: chatId,
                    body: API.ChatMessageEdit(
                        body: body,
                        effort: effort,
                        harness: harness,
                        model: modelId
                    )
                )
            )
            context.chatStreams.beginNewTurn(chatId: chatId)
            context.store.setData(resp.chat, for: API.getChat(id: chatId))
            let listReq = API.listChatMessages(id: chatId, limit: 200)
            if var existing = context.store.entry(listReq).data {
                existing.messages = existing.messages.filter { $0.seq < resp.message.seq } + [resp.message]
                context.store.setData(existing, for: listReq)
            }
            context.store.invalidate(QueryInvalidation(resources: ["chats"]))
            return nil
        } catch {
            return (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func archiveChat(id: String, archived: Bool) {
        Task {
            let revision = context.store.entry(API.getChat(id: id)).data?.revision ?? 1
            _ = try? await context.store.mutate(
                API.updateChat(id: id, body: API.ChatPatch(archived: archived, revision: revision)),
                invalidating: QueryInvalidation(resources: ["chats"])
            )
        }
    }

    private func deleteChat(id: String) {
        Task {
            _ = try? await context.store.mutate(
                API.deleteChat(id: id),
                invalidating: QueryInvalidation(resources: ["chats"])
            )
            if chatId == id {
                context.navigate("/chat")
            }
        }
    }

    private func commitInlineRename(session: API.ChatSession) {
        guard model.inlineRenamingChatId == session.id, !model.inlineRenameSaving else { return }
        let trimmed = model.inlineRenameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        model.inlineRenamingChatId = nil
        model.inlineRenameDraft = ""
        guard !trimmed.isEmpty, trimmed != session.title else { return }
        model.inlineRenameSaving = true
        let chatId = session.id
        let revision = session.revision
        Task {
            defer { model.inlineRenameSaving = false }
            do {
                let updated = try await context.store.mutate(
                    API.updateChat(id: chatId, body: API.ChatPatch(revision: revision, title: trimmed)),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                context.store.setData(updated, for: API.getChat(id: chatId))
            } catch {
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(ToastItemModel(id: "chat.rename.err", title: "Couldn’t rename conversation", description: msg, tone: .error))
            }
        }
    }

    private func renameSheet() -> some View {
        let chats = context.store.entry(chatsRequest).data?.chats ?? []
        return VStack(alignment: .leading, spacing: 12) {
            Text("Rename conversation")
                .font(.headline)
            TextField("Conversation title", text: $model.renameDraft)
                .textFieldStyle(.roundedBorder)
            HStack {
                Spacer()
                Button("Cancel") { model.renameTargetId = nil }
                    .buttonStyle(.vesper())
                Button("Save") {
                    guard let id = model.renameTargetId else { return }
                    let title = model.renameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                    let rev = chats.first(where: { $0.id == id })?.revision ?? 1
                    model.renameTargetId = nil
                    guard !title.isEmpty else { return }
                    Task {
                        _ = try? await context.store.mutate(
                            API.updateChat(id: id, body: API.ChatPatch(revision: rev, title: title)),
                            invalidating: QueryInvalidation(resources: ["chats"])
                        )
                    }
                }
                .buttonStyle(.vesper(.primary))
            }
        }
        .padding(20)
        .frame(width: 360)
    }

    private func markReadIfNeeded(session: API.ChatSession?) async {
        guard context.isActiveTab, windowVisible else { return }
        guard let chatId, let session, session.unread > 0, session.messageCount > 0 else { return }
        _ = try? await context.store.mutate(
            API.markChatRead(id: chatId, body: API.MarkChatReadBody(seq: session.messageCount)),
            invalidating: QueryInvalidation(resources: ["chats"])
        )
    }

    // MARK: - Full-Chat Export & Keyboard Shortcuts

    private func exportChatMenu(
        session: API.ChatSession,
        activePersona: API.Persona?,
        messages: [API.ChatMessage]
    ) -> some View {
        let p = theme.palette
        return Menu {
            Button("Export Markdown…") {
                runChatExport(session: session, messages: messages, mode: .markdown(includeTraces: false))
            }
            Button("Export Markdown (with tool traces)…") {
                runChatExport(session: session, messages: messages, mode: .markdown(includeTraces: true))
            }
            Button("Export PDF…") {
                runChatExport(session: session, messages: messages, mode: .pdf)
            }
            Divider()
            Button("Save Transcript to Knowledge…") {
                let md = ChatExportLogic.exportMarkdown(session: session, messages: messages, includeToolTraces: false)
                if let anchor = messages.last {
                    model.saveWikiBodyOverride = md
                    model.saveWikiTarget = anchor
                }
            }
            Button("Summarize & Save to Knowledge") {
                let prompt = ChatExportLogic.summarizeToKnowledgePrompt(chatTitle: session.title)
                Task { _ = await sendMessage(prompt, activePersona: activePersona) }
            }
            .disabled(session.state == .running)
            Divider()
            Menu("Keyboard Shortcuts") {
                Text("⌥↑ / ⌥↓ — Jump between turns")
                Text("⌘⇧C — Copy last reply")
                Text("⌘⇧O — Toggle Outline")
                Text("⌘⇧K — Open Context / Compact")
                Text("⌘⇧L — Toggle Live Voice")
            }
        } label: {
            Image(systemName: "square.and.arrow.up")
                .imageScale(.small)
                .foregroundStyle(p.secondaryText)
                .padding(.horizontal, 7)
                .padding(.vertical, 5)
                .contentShape(Capsule())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .help("Export chat or save to Knowledge")
    }

    private enum ChatExportMode {
        case markdown(includeTraces: Bool)
        case pdf
    }

    private func runChatExport(session: API.ChatSession, messages: [API.ChatMessage], mode: ChatExportMode) {
        let store = context.store
        Task { @MainActor in
            var eventsByRunId: [String: [API.RunEvent]] = [:]
            if case .markdown(true) = mode {
                let runIds = Set(messages.compactMap(\.runId).filter { !$0.isEmpty })
                for runId in runIds {
                    if let cached = store.entry(API.listRunEvents(id: runId)).data?.events {
                        eventsByRunId[runId] = cached
                    } else if let fetched = (await store.refetch(API.listRunEvents(id: runId))).data?.events {
                        eventsByRunId[runId] = fetched
                    }
                }
            }
            do {
                let url: URL?
                switch mode {
                case .markdown(let includeTraces):
                    url = try ChatExportHelper.exportMarkdown(
                        session: session,
                        messages: messages,
                        eventsByRunId: eventsByRunId,
                        includeToolTraces: includeTraces
                    )
                case .pdf:
                    url = try ChatExportHelper.exportPDF(
                        session: session,
                        messages: messages,
                        eventsByRunId: eventsByRunId
                    )
                }
                if let url {
                    context.showToast(ToastItemModel(id: "chat.export.ok", title: "Exported \(url.lastPathComponent)", tone: .success))
                }
            } catch {
                context.showToast(ToastItemModel(id: "chat.export.err", title: error.localizedDescription, tone: .error))
            }
        }
    }

    private func installKeyboardMonitor() {
        removeKeyboardMonitor()
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [self] event in
            guard context.isActiveTab,
                  let window = context.window()?.window,
                  event.window === window,
                  window.isKeyWindow,
                  window.attachedSheet == nil,
                  model.renameTargetId == nil,
                  model.inlineRenamingChatId == nil,
                  model.forkTarget == nil,
                  model.saveWikiTarget == nil,
                  model.saveTemplateBody == nil,
                  model.scheduleSheet == nil else {
                return event
            }
            let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
            guard let action = ChatKeyboardNavLogic.resolveAction(
                keyCode: event.keyCode,
                charactersIgnoringModifiers: event.charactersIgnoringModifiers,
                command: flags.contains(.command),
                shift: flags.contains(.shift),
                option: flags.contains(.option),
                control: flags.contains(.control)
            ) else {
                return event
            }

            let messages = messagesRequest.flatMap { context.store.entry($0).data?.messages } ?? []

            switch action {
            case .jumpPreviousTurn, .jumpNextTurn:
                // Let Option+Up/Down move by paragraph when actively editing non-empty text.
                if let tv = window.firstResponder as? NSTextView, tv.isEditable, !tv.string.isEmpty {
                    return event
                }
                let dir = action == .jumpPreviousTurn ? -1 : 1
                guard let targetId = ChatKeyboardNavLogic.stepTurnMessageId(
                    messages: messages,
                    currentId: model.focusedTurnMessageId,
                    direction: dir
                ) else {
                    return event
                }
                model.focusedTurnMessageId = targetId
                model.scrollToken += 1
                model.scrollToMessageRequest = ChatScrollMessageRequest(token: model.scrollToken, messageId: targetId)
                return nil

            case .copyLastReply:
                guard let reply = ChatKeyboardNavLogic.lastAssistantReplyBody(in: messages) else {
                    return event
                }
                context.copyToClipboard(reply)
                context.showToast(ToastItemModel(id: "chat.shortcut.copy", title: "Copied last reply", tone: .success))
                return nil

            case .toggleOutline:
                guard chatId != nil else { return event }
                if model.inspectorOpen && model.inspectorTabId == ChatInspectorLogic.outlineTabId {
                    model.inspectorOpen = false
                } else {
                    model.inspectorTabId = ChatInspectorLogic.outlineTabId
                    model.inspectorOpen = true
                }
                return nil

            case .openContextCompact:
                guard chatId != nil else { return event }
                model.contextPopoverToken += 1
                return nil

            case .toggleLiveVoice:
                liveVoiceOpen.toggle()
                return nil
            }
        }
    }

    private func removeKeyboardMonitor() {
        if let keyMonitor {
            NSEvent.removeMonitor(keyMonitor)
            self.keyMonitor = nil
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
        if let devSessionRequest { track(devSessionRequest) }
        if session?.state == .running, let runId = session?.currentRunId, !runId.isEmpty {
            track(ChatTurnActivity.liveEventsRequest(runId: runId, since: liveSince))
        }
        watched = keys
    }

    // MARK: - Step Into Run

    private func openStepIntoRunPane(chatId: String) {
        let path = "/dev/chat/\(chatId)"
        if let controller = context.window(), controller.canSplitPane {
            controller.splitPane(axis: .horizontal, withPath: path)
        } else {
            context.openInNewTab(path)
        }
    }

    private func stepIntoRun(chatId: String, devSession: API.ChatDevSession?) {
        guard !model.steppingIntoRun else { return }
        if let devSession, DevTerminalLogic.isChatSessionActive(devSession) {
            openStepIntoRunPane(chatId: chatId)
            return
        }
        model.steppingIntoRun = true
        Task {
            defer { model.steppingIntoRun = false }
            do {
                let attached = try await context.store.mutate(
                    API.attachChatDevSession(id: chatId, body: .init()),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                context.store.setData(attached, for: API.getChatDevSession(id: chatId))
                openStepIntoRunPane(chatId: chatId)
            } catch {
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(ToastItemModel(id: "chat.step_into_run.attach", title: "Couldn\u{2019}t step into run", description: msg, tone: .error))
            }
        }
    }

    private func handBackStepIntoRun(chatId: String, revert: Bool, runGates: Bool) {
        guard !model.handingBackDevSession else { return }
        model.handingBackDevSession = true
        Task {
            defer { model.handingBackDevSession = false }
            do {
                let updated = try await context.store.mutate(
                    API.handBackChatDevSession(
                        id: chatId,
                        body: .init(message: nil, revert: revert, runGates: runGates)
                    ),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                context.store.setData(updated, for: API.getChatDevSession(id: chatId))
                context.showToast(ToastItemModel(
                    id: "chat.step_into_run.handback",
                    title: revert ? "Reverted human edits" : (runGates ? "Handed back to run PR gates" : "Handed back to persona"),
                    tone: .success
                ))
            } catch {
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(ToastItemModel(id: "chat.step_into_run.handback", title: msg, tone: .error))
            }
        }
    }

    private func detachStepIntoRun(chatId: String) {
        guard !model.handingBackDevSession else { return }
        model.handingBackDevSession = true
        Task {
            defer { model.handingBackDevSession = false }
            do {
                let updated = try await context.store.mutate(
                    API.detachChatDevSession(id: chatId),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                context.store.setData(updated, for: API.getChatDevSession(id: chatId))
            } catch {
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(ToastItemModel(id: "chat.step_into_run.detach", title: msg, tone: .error))
            }
        }
    }

    @ViewBuilder
    private func stepIntoRunBanner(chatId: String, devSession: API.ChatDevSession) -> some View {
        let p = theme.palette
        let isError = devSession.state == .error
        let busy = DevTerminalLogic.isChatSessionBusy(devSession) || model.handingBackDevSession
        let tint: Color = isError
            ? theme.swiftUIColor("pill-blocked-fg", fallback: .red)
            : theme.swiftUIColor("state-waiting", fallback: p.accent)
        let sha = DevTerminalLogic.shortSha(devSession.baseSha)

        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                HStack(spacing: 4) {
                    Image(systemName: isError ? "exclamationmark.triangle.fill" : (busy ? "hourglass" : "lock.fill"))
                        .font(.system(size: 10, weight: .semibold))
                    Text(DevTerminalLogic.chatSessionLabel(devSession))
                }
                .font(.system(size: theme.pointSize(.micro), weight: .bold))
                .foregroundStyle(tint)
                .padding(.horizontal, 7)
                .padding(.vertical, 2)
                .background(tint.opacity(0.16), in: RoundedRectangle(cornerRadius: 4))

                if devSession.checkpointSeq > 0 || !sha.isEmpty {
                    Text(sha.isEmpty ? "Checkpoint #\(devSession.checkpointSeq)" : "Checkpoint #\(devSession.checkpointSeq) · \(sha)")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                }

                Text(DevTerminalLogic.editedSummary(devSession.editedFiles))
                    .font(.system(size: theme.pointSize(.micro), weight: .medium, design: .monospaced))
                    .foregroundStyle(devSession.editedFiles.isEmpty ? p.tertiaryText : p.text)
                    .lineLimit(1)

                Spacer(minLength: 4)

                HStack(spacing: 6) {
                    if devSession.state == .attached {
                        Button("Open /dev") { openStepIntoRunPane(chatId: chatId) }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                        if !devSession.editedFiles.isEmpty {
                            Button("Revert Mine") { handBackStepIntoRun(chatId: chatId, revert: true, runGates: false) }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                                .disabled(busy)
                        }
                        Button("Run PR Gates") { handBackStepIntoRun(chatId: chatId, revert: false, runGates: true) }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .disabled(busy)
                        Button("Hand Back & Resume") { handBackStepIntoRun(chatId: chatId, revert: false, runGates: false) }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.small)
                            .disabled(busy)
                    }
                    Button("Detach") { detachStepIntoRun(chatId: chatId) }
                        .buttonStyle(.plain)
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .foregroundStyle(p.secondaryText)
                        .disabled(busy)
                }
            }

            if isError, let err = devSession.error?.value, !err.isEmpty {
                Text(err)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(tint)
                    .lineLimit(2)
            } else if !devSession.editedFiles.isEmpty {
                HStack(spacing: 6) {
                    ForEach(Array(devSession.editedFiles.prefix(3)), id: \.path) { file in
                        HStack(spacing: 4) {
                            Text((file.path as NSString).lastPathComponent)
                                .foregroundStyle(p.text)
                            Text("+\(file.additions) −\(file.deletions)")
                                .foregroundStyle(p.secondaryText)
                        }
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 4))
                        .overlay(RoundedRectangle(cornerRadius: 4).stroke(p.border, lineWidth: 1))
                        .lineLimit(1)
                    }
                    if devSession.editedFiles.count > 3 {
                        Text("+\(devSession.editedFiles.count - 3) more")
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(tint.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(tint.opacity(0.40), lineWidth: 1))
        .padding(.horizontal, 16)
        .padding(.bottom, 6)
    }

    @ViewBuilder
    private func queuedSteersBanner(chatId: String, steers: [API.ChatSteer]) -> some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 6) {
            ForEach(steers, id: \.id) { steer in
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 8) {
                        Text(ChatInspectorLogic.steerLocationLabel(steer) != nil ? "⚡ Queued Mid-Turn Line Steer" : "⚡ Queued Mid-Turn Steer")
                            .font(.system(size: theme.pointSize(.micro), weight: .bold))
                            .foregroundStyle(p.accent)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2)
                            .background(p.accent.opacity(0.18), in: RoundedRectangle(cornerRadius: 4))

                        if let loc = ChatInspectorLogic.steerLocationLabel(steer) {
                            Text(loc)
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .foregroundStyle(p.secondaryText)
                        }

                        Spacer(minLength: 4)

                        Button("Drop") {
                            Task {
                                do {
                                    _ = try await context.store.mutate(
                                        API.deleteChatSteer(id: chatId, steerId: steer.id),
                                        invalidating: QueryInvalidation(resources: ["chats"])
                                    )
                                    _ = await context.store.refetch(API.listChatSteers(id: chatId))
                                } catch {
                                    let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                                    context.showToast(ToastItemModel(id: "chat.steer.drop", title: msg, tone: .error))
                                }
                            }
                        }
                        .buttonStyle(.plain)
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .foregroundStyle(p.accent)
                    }

                    Text(steer.body)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.text)
                        .lineLimit(2)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(p.accent.opacity(0.10), in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.accent.opacity(0.45), lineWidth: 1))
            }
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 6)
    }
}

/// Isolated observer for sidebar navigation and inspector chrome state.
/// Keeping these `QueryStore` and `ChatScreenModel` reads outside `ChatScreen.body` ensures
/// clicking right-rail inspector tabs, typing in sidebar search, or receiving background chat-list/cost
/// updates never forces a frame-0 re-evaluation of the chat transcript or composer.
private struct ChatChromeBridge: View {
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

    private var chatsRequest: APIRequest<API.ListChatsResponse> {
        API.listChats(
            archived: model.viewMode == .archived ? true : nil,
            personaId: ChatNav.listPersonaQuery(model.selectedPersonaId),
            space: model.selectedSpaceId.isEmpty ? nil : model.selectedSpaceId
        )
    }

    private var scheduledChatsRequest: APIRequest<API.ListChatsResponse> {
        API.listChats(
            personaId: ChatNav.listPersonaQuery(model.selectedPersonaId),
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

    private var watchKey: String {
        let spaceId = session?.space?.id ?? ""
        return "\(chatId ?? "")|\(spaceId)|\(model.viewMode.rawValue)|\(model.selectedSpaceId)|\(model.selectedPersonaId)|\(model.searchQuery)"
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
                    canvases: canvases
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
        canvases: [API.ChatCanvasSummary]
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
        input.viewedChatId = chatId
        input.spaces = spaces.map(ChatNav.SpaceRow.init)
        input.selectedSpaceId = model.selectedSpaceId
        input.personas = personas.map { ChatNav.FilterOption(value: $0.id, label: $0.name) }
        input.selectedPersonaId = model.selectedPersonaId
        input.view = model.viewMode
        input.query = model.searchQuery
        input.error = chatsError
        input.origin = context.baseURL()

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
                    input.searchState = .error(err.userMessage)
                } else if let data = searchEntry.data {
                    input.searchState = .ready(data.hits.map(ChatNav.SearchHit.init))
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
            coordinatorWaitingCount: coordinatorCounts.waiting
        ))

        let navigator: NavModel
        let areaOverride: AreaId?
        if let spaceId = session?.space?.id, session?.scheduledTask?.isPersistentThread != true {
            let spaceChats = context.store.entry(SpacesLogic.spaceChatsRequest(spaceId: spaceId)).data?.chats ?? []
            navigator = SpacesLogic.navModel(
                spaces: spaces,
                activeSpaceId: spaceId,
                chats: spaceChats,
                viewedChatId: chatId,
                personas: personas,
                origin: context.baseURL()
            )
            areaOverride = .spaces
        } else {
            navigator = ChatNav.model(input)
            areaOverride = nil
        }

        let hasPendingApprovals = chatId.map { id in
            ChatCardDisplay.hasPendingChatApprovals(
                toolApprovals: context.store.entry(API.listChatToolApprovals(id: id)).data?.approvals ?? [],
                connectorApprovals: context.store.entry(API.listConnectorApprovals(id: id)).data?.approvals ?? [],
                secretApprovals: context.store.entry(API.listApiSecretApprovals(id: id)).data?.approvals ?? [],
                vmDepRequests: context.store.entry(API.listChatVMDependencies(id: id)).data?.requests ?? []
            )
        } ?? false
        let tabActivity = TabStripLogic.chatTabActivity(
            state: session?.state,
            unread: session?.unread ?? 0,
            hasPendingAttention: hasPendingApprovals,
            isActiveTab: context.isActiveTab
        )

        return NativeChrome(
            title: session.map { ChatNav.chatTitle($0.title) } ?? "Chat",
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
        if let spaceId = session?.space?.id, session?.scheduledTask?.isPersistentThread != true {
            track(SpacesLogic.spaceChatsRequest(spaceId: spaceId))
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
private struct ChatHeaderTitleView: View {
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
                Text(ChatNav.chatTitle(session.title))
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

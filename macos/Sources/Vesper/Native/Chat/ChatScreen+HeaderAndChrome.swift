import AppKit
import SwiftUI
import VesperCore

extension ChatScreen {
    // MARK: - Header Bar

    @ViewBuilder
    func headerBar(
        session: API.ChatSession?,
        personas: [API.Persona],
        activePersona: API.Persona?,
        messages: [API.ChatMessage],
        pinnedCount: Int
    ) -> some View {
        if let session {
            activeHeader(session: session, personas: personas, activePersona: activePersona,
                         messages: messages, pinnedCount: pinnedCount)
                .id(session.id)
                .onAppear { context.store.load(API.listConnectors()) }
        } else {
            newConversationHeader(personas: personas, activePersona: activePersona)
        }
    }

    private func activeHeader(
        session: API.ChatSession, personas: [API.Persona], activePersona: API.Persona?,
        messages: [API.ChatMessage], pinnedCount: Int
    ) -> some View {
        let p = theme.palette
        let narrowThreshold = 600 * theme.typeScale
        // The window owns navigation and tabs. Keep the conversation in the pane
        // so opening an inspector or splitting a tab only resizes this row.
        return HStack(spacing: 6) {
            if let space = session.space {
                if narrowHeader {
                    Button { context.navigate("/spaces/\(space.id)") } label: {
                        Image(systemName: "square.3.layers.3d")
                            .frame(width: 26, height: 28)
                    }
                    .buttonStyle(.plain)
                    .help("Open \(space.name) Space")
                    .accessibilityLabel("Open \(space.name) Space")
                } else {
                    ChatSpaceHeaderChip(space: space) { context.navigate("/spaces/\(space.id)") }
                        .frame(maxWidth: 140, alignment: .leading)
                        .fixedSize(horizontal: true, vertical: false)
                    Image(systemName: "chevron.right")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(p.tertiaryText)
                        .accessibilityHidden(true)
                }
            }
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
            Spacer(minLength: 0)
            if !narrowHeader { headerStatus(session) }
            ChatExecutionHeaderPill(session: session)
            ChatContextMeterView(
                session: session, messages: messages, pinnedCount: pinnedCount,
                openRequestToken: model.contextPopoverToken,
                compact: narrowHeader,
                onCompact: { focus in await compactChat(focus: focus) }
            )
            .fixedSize()
            let canvases = currentCanvases()
            if !canvases.isEmpty {
                Menu {
                    ForEach(canvases, id: \.id) { canvas in
                        let title = canvas.title.isEmpty ? "Untitled" : canvas.title
                        Button {
                            applyInspectorQuery(["canvas": canvas.id], canvases: canvases)
                        } label: {
                            Label(title, systemImage: canvas.kind == .design ? "square.on.square" : "doc.richtext")
                        }
                    }
                    Divider()
                    Menu("Open in New Tab") {
                        ForEach(canvases, id: \.id) { canvas in
                            Button(canvas.title.isEmpty ? "Untitled" : canvas.title) {
                                context.openInNewTab("/chat/\(session.id)?canvas=\(canvas.id)")
                            }
                        }
                    }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "square.3.layers.3d")
                        if !narrowHeader { Text("Canvases · \(canvases.count)") }
                    }
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                    .frame(minWidth: 24, minHeight: 26)
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .accessibilityLabel("Canvases, \(canvases.count)")
                .help("Open a canvas")
            }
            ChatHeaderMore {
                if narrowHeader { headerStatus(session).padding(.horizontal, 12) }
                headerActions(session: session, personas: personas, activePersona: activePersona, messages: messages)
            }
        }
        .padding(.horizontal, narrowHeader ? 8 : 16)
        .padding(.vertical, 7)
        .background(p.background)
        .onGeometryChange(for: Bool.self) { proxy in
            proxy.size.width < narrowThreshold
        } action: { narrowHeader = $0 }
    }

    @ViewBuilder
    private func headerStatus(_ session: API.ChatSession) -> some View {
        HStack(spacing: 5) {
            if session.temporary == true {
                Image(systemName: "eye.slash")
                    .accessibilityLabel("Temporary chat")
                    .help("Temporary chat: no memory reads or writes, excluded from search, auto-deleted after 24h idle.")
            }
            if session.scheduledTask != nil {
                Image(systemName: "calendar.badge.clock")
                    .accessibilityLabel("Scheduled chat")
                    .help("Schedule controls in More")
            }
            if session.isCoordinator == true || !(session.parentCoordinatorChatId ?? "").isEmpty {
                let status = session.coordinatorState.map { SpaceCoordinatorLogic.stateLabel($0) } ?? "Coordinator"
                Image(systemName: "point.3.connected.trianglepath")
                    .accessibilityLabel(status)
                    .help(status)
            }
            if let count = session.participants?.count, count > 1 {
                Label("\(count)", systemImage: "person.2")
                    .help("Manage participants in More")
            }
            if let response = context.store.entry(API.listChatVMDependencies(id: session.id)).data,
               let summary = VMDepsDisplay.headerPillSummary(response: response), summary.pendingCount > 0 {
                Image(systemName: "shippingbox.fill")
                    .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                    .accessibilityLabel(summary.label)
                    .help(summary.label)
            }
        }
        .font(theme.font(.small))
        .foregroundStyle(theme.palette.secondaryText)
        .fixedSize()
    }

    private func headerActions(
        session: API.ChatSession, personas: [API.Persona], activePersona: API.Persona?, messages: [API.ChatMessage]
    ) -> some View {
        let p = theme.palette
        let participants = session.participants ?? []
        return VStack(alignment: .leading, spacing: 10) {
            if let parentId = session.parentCoordinatorChatId, !parentId.isEmpty {
                coordinatorChildBreadcrumb(session: session, parentCoordinatorChatId: parentId)
            } else if session.isCoordinator == true {
                coordinatorHeaderPill(session: session)
            }
            if let vmDepsResp = context.store.entry(API.listChatVMDependencies(id: session.id)).data,
               let vmPill = VMDepsDisplay.headerPillSummary(response: vmDepsResp) {
                ChatVMHeaderPillView(response: vmDepsResp, summary: vmPill)
            }
            let chatMiningJobs = context.store.entry(SkillProposalsAPI.listMiningJobs(chatId: session.id, limit: 10)).data?.jobs ?? []
            let chatPendingSkillProposals = (context.store.entry(SkillProposalsAPI.list(status: "pending")).data?.proposals ?? [])
                .filter { $0.chatId == session.id }
            if let learningPill = SkillLearningDisplay.headerPillSummary(
                jobs: chatMiningJobs,
                pendingProposals: chatPendingSkillProposals
            ) {
                ChatSkillLearningHeaderPill(
                    chatId: session.id,
                    jobs: chatMiningJobs,
                    pendingProposals: chatPendingSkillProposals,
                    summary: learningPill
                )
            }
            activePluginsHeaderPill(session: session)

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
            if let sched = session.scheduledTask {
                HStack(spacing: 6) {
                    ChatFreshContextHeaderBadge(freshPerRun: sched.freshContextPerRun)
                    ChatRunNowHeaderButton(
                        isRunning: session.state == .running || sched.lastRunState == .running,
                        disabled: model.mutatingScheduleTaskId == sched.id
                    ) {
                        runScheduledTaskNow(taskId: sched.id, name: sched.name)
                    }
                }
            }
            if Self.hasDesktopRepositoryOrBranch(session) {
                let target = Self.desktopRepositoryAndBranch(for: session)
                Button {
                    openBranchInDesktop(repoUrl: target.repoUrl, branch: target.branch)
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "desktopcomputer")
                            .imageScale(.small)
                        Text("Open in Desktop")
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
                .disabled(model.openingInDesktop)
                .help("Open this chat\u{2019}s repository branch in a Desktop VM")
            }
            HStack(spacing: 8) {
                thinkingButton
                if !messages.isEmpty {
                    exportChatMenu(session: session, activePersona: activePersona, messages: messages)
                }
            }
        }
        .padding(12)
    }

    private func newConversationHeader(personas: [API.Persona], activePersona: API.Persona?) -> some View {
        let p = theme.palette
        return HStack(spacing: 10) {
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
            Spacer(minLength: 8)
            thinkingButton
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .background(p.background)
        .onAppear { context.store.load(API.listConnectors()) }
    }

    private var thinkingButton: some View {
        let p = theme.palette
        return Button {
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
    }

    // MARK: - Active Plugins Toolbar Pill

    @ViewBuilder
    private func activePluginsHeaderPill(session: API.ChatSession) -> some View {
        let p = theme.palette
        let connectors = context.store.entry(API.listConnectors()).data?.connectors ?? []
        let spaceId = session.space?.id
        let spaceConnectorIds = Set(
            spaceId.flatMap { context.store.entry(API.getChatSpace(spaceId: $0)).data?.connectorIds } ?? []
        )
        let supervisor = context.window()?.app.system.desktopPluginSupervisor
        let runningDesktopIds = Set(
            (supervisor?.pluginStates.values ?? Dictionary<String, DesktopPluginState>().values)
                .filter { $0.state == "running" }
                .map(\.connectorId)
        )

        let relevantPlugins = connectors.filter { conn in
            guard ConnectorDisplay.isManagedStdio(conn.kind) else { return false }
            if let spaceId {
                if spaceConnectorIds.contains(conn.id) || conn.spaceIds?.contains(spaceId) == true {
                    return true
                }
            } else if (conn.spaceIds ?? []).isEmpty && (conn.runtimeState == .running || ConnectorDisplay.isDesktopHostOffline(conn)) {
                return true
            }
            return runningDesktopIds.contains(conn.id)
        }

        let count = max(relevantPlugins.count, runningDesktopIds.count)
        if count > 0 {
            let hasOfflineDesktop = relevantPlugins.contains { ConnectorDisplay.isDesktopHostOffline($0) }
            let hostName: String? = relevantPlugins
                .first(where: { ConnectorDisplay.effectiveKind($0.kind) == .desktopStdio && !($0.hostName ?? "").isEmpty })?
                .hostName
                ?? (!runningDesktopIds.isEmpty ? supervisor?.hostName : nil)
            let dotColor = hasOfflineDesktop
                ? theme.swiftUIColor("state-waiting", fallback: .orange)
                : theme.swiftUIColor("state-done", fallback: .green)
            let label: String = {
                if hasOfflineDesktop {
                    return "Host offline"
                }
                let base = count == 1 ? "1 plugin" : "\(count) plugins"
                if let hostName, !hostName.isEmpty {
                    return "\(base) \u{00B7} \(hostName)"
                }
                return base
            }()

            Button {
                if spaceId != nil {
                    if model.inspectorOpen && model.inspectorTabId == ChatInspectorLogic.spaceTabId {
                        model.inspectorOpen = false
                    } else {
                        model.inspectorTabId = ChatInspectorLogic.spaceTabId
                        model.inspectorOpen = true
                    }
                } else {
                    context.window()?.app.aux.openSettings(destination: .pane(pane: .connectors))
                }
            } label: {
                HStack(spacing: 5) {
                    Circle()
                        .fill(dotColor)
                        .frame(width: 6, height: 6)
                    Text(label)
                        .lineLimit(1)
                }
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .foregroundStyle(hasOfflineDesktop ? dotColor : p.secondaryText)
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(hasOfflineDesktop ? dotColor.opacity(0.12) : p.surface, in: Capsule())
                .overlay(Capsule().stroke(hasOfflineDesktop ? dotColor.opacity(0.4) : p.border, lineWidth: 1))
                .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .help(spaceId != nil ? "Show Space Connectors & Plugins" : "Open Connectors & Plugins Settings")
        }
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

    func coordinatorPausedBudgetBanner(session: API.ChatSession, spaceId: String) -> some View {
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

    // MARK: - Chrome & Sidebar

    func currentCanvases() -> [API.ChatCanvasSummary] {
        canvasesRequest.flatMap { context.store.entry($0).data?.canvases } ?? []
    }

    func applyInspectorQuery(_ query: [String: String], canvases: [API.ChatCanvasSummary]) {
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
            if let wbMode = ccChatInspectorWorkbenchMode(panel: panel) {
                if wbMode == .branch { model.forceShowCode = true }
                model.workbenchInitialMode = wbMode
                model.inspectorTabId = ChatInspectorLogic.turnTabId
                model.inspectorOpen = true
            } else if [
                ChatInspectorLogic.goalTabId,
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

    func installInspectorView() {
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
            if tabId == ChatInspectorLogic.goalTabId,
               let currentChatId = context.match.params["id"] {
                return AnyView(
                    ChatGoalInspectorView(chatId: currentChatId)
                        .id("goal:\(currentChatId)")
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
                        reviewModel: model,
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
                        onOpenInDesktop: {
                            guard let currentSession = context.store.entry(API.getChat(id: currentChatId)).data else { return }
                            let target = Self.desktopRepositoryAndBranch(for: currentSession)
                            openBranchInDesktop(repoUrl: target.repoUrl, branch: target.branch)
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
            if tabId == ChatInspectorLogic.spaceTabId,
               let currentChatId = context.match.params["id"],
               let spaceId = context.store.entry(API.getChat(id: currentChatId)).data?.space?.id {
                return AnyView(
                    SpaceContextInspectorView(
                        spaceId: spaceId,
                        tabId: "context",
                        onEditSpace: { context.navigate("/spaces/\(spaceId)") },
                        onManageSources: { context.navigate("/spaces/\(spaceId)") }
                    )
                    .id("space:\(spaceId)")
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

    func installCommandHandler() {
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
                          let on = ccChatInspectorParseDesignReviewToggle(payloadJson: payloadJson) {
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
                let suffix = model.viewMode == .archived ? "&view=archived" : ""
                let path = "/chat/\(id)?history=1\(suffix)"
                if newTab { context.openInNewTab(path) } else { context.navigate(path) }
            case .selectSearchHit(let messageId, let newTab):
                let trimmed = model.searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
                if trimmed.count >= 2,
                   let hit = context.store.entry(API.searchChats(q: trimmed)).data?.hits.first(where: { $0.messageId == messageId }) {
                    let path = "/chat/\(hit.chatId)?history=1&message=\(hit.messageId)"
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
}

private struct ChatHeaderMore<Content: View>: View {
    @State private var presented = false
    @ViewBuilder let content: () -> Content

    var body: some View {
        Button { presented.toggle() } label: {
            Image(systemName: "ellipsis")
                .frame(width: 28, height: 28)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("More conversation actions")
        .help("More conversation actions")
        .popover(isPresented: $presented, arrowEdge: .bottom, content: content)
    }
}

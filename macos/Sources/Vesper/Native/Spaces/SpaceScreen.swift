import AppKit
import SwiftUI
import UniformTypeIdentifiers
import VesperCore

/// Native `/spaces/:id` Space Hub: a work board with one Context panel. A compact header (Context
/// toggle, New chat, ⋯), the inline new-chat composer with its context chips, then the board
/// (`SpaceBoardView`: Waiting on You, Working, Ready for Review, Backlog, Conversations, Done This
/// Week), and on the right `SpaceContextPanel`, which folds away when the window is narrow.
struct SpaceScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.vesperWindowVisible) private var windowVisible

    /// The board keeps at least this width; below it the Context panel floats instead of docking.
    private static let minBoardWidth: CGFloat = 640

    @AppStorage(SpaceBoardLogic.contextPanelOpenDefaultsKey) private var contextPanelOpen = true

    @State private var editing = false
    @State private var showSourcesSheet = false
    @State private var showDeleteAlert = false
    @State private var showAllChats = false
    @State private var showDone = false
    @State private var availableWidth: CGFloat = 0
    @State private var narrowPanelOpen = false
    @State private var inspectorOpen = false
    @State private var inspectorTabId = "related"

    // Inline new-chat composer
    @State private var pickedPersonaId: String?
    @State private var pickedHarness: API.Harness?
    @State private var pickedModel: String?
    @State private var pickedEffort: API.ChatEffort?
    @State private var pickedRepoUrl: String?
    @State private var skipReposForChat = false
    @State private var startingChat = false
    @State private var composerError: String?
    @State private var composerPrefill: ChatComposerPrefill?
    @State private var prefillToken = 0

    // Edit header/settings form
    @State private var editName = ""
    @State private var editDescription = ""
    @State private var editInstructions = ""
    @State private var editColor: API.ChatSpaceColor = .green
    @State private var savingEdit = false
    @State private var editError: String?
    @State private var deleting = false
    @State private var watchedKeys: [QueryKey] = []
    @State private var coordinatorWatchedKeys: [QueryKey] = []
    @State private var lastDockFetch = Date()

    private static let personasRequest = API.listPersonas()
    private static let modelsRequest = API.listChatModels()
    private static let spacesRequest = API.listChatSpaces()
    private static let dockRequest = API.getPersonaDock()
    private static let dockPollInterval: Duration = .seconds(180)
    private static let dockStaleAfter: TimeInterval = 60

    private var spaceId: String {
        context.match.params["id"] ?? ""
    }

    private var spaceRequest: APIRequest<API.ChatSpace> {
        API.getChatSpace(spaceId: spaceId)
    }

    private var sourcesRequest: APIRequest<API.ChatSpaceSourceList> {
        API.listChatSpaceSources(spaceId: spaceId)
    }

    private var reposRequest: APIRequest<API.ListChatSpaceRepositoriesResponse> {
        API.listChatSpaceRepositories(spaceId: spaceId)
    }

    private var knowledgeRequest: APIRequest<API.ListChatSpaceKnowledgeLinksResponse> {
        API.listChatSpaceKnowledgeLinks(spaceId: spaceId)
    }

    private var tasksRequest: APIRequest<API.ListChatSpaceTasksResponse> {
        API.listChatSpaceTasks(spaceId: spaceId)
    }

    private var branchesRequest: APIRequest<API.ListChatSpaceBranchesResponse> {
        API.listChatSpaceBranches(spaceId: spaceId)
    }

    private var chatsRequest: APIRequest<API.ListChatsResponse> {
        SpacesLogic.spaceChatsRequest(spaceId: spaceId)
    }

    private var inboxRequest: APIRequest<API.ListInboxResponse> {
        API.listInbox(spaceId: spaceId)
    }

    private var proposalsRequest: APIRequest<API.SpaceMemoryProposalList> {
        API.listChatSpaceMemoryProposals(spaceId: spaceId, state: .pending)
    }

    private var threadsRequest: APIRequest<API.SpaceCoordinatorThreadsResponse> {
        API.listChatSpaceCoordinatorThreads(spaceId: spaceId)
    }

    private var isNarrow: Bool {
        availableWidth > 0 && availableWidth < Self.minBoardWidth + SpaceContextPanel.width
    }

    var body: some View {
        let p = theme.palette
        let spaceEntry = context.store.entry(spaceRequest)
        let space = spaceEntry.data
        let sourcesData = context.store.entry(sourcesRequest).data
        let sources = sourcesData?.sources ?? []
        let repos = context.store.entry(reposRequest).data?.repositories ?? []
        let knowledgeLinks = context.store.entry(knowledgeRequest).data?.links ?? []
        let tasks = context.store.entry(tasksRequest).data?.tasks ?? []
        let branches = context.store.entry(branchesRequest).data?.branches ?? []
        let chatsEntry = context.store.entry(chatsRequest)
        let personasList = context.store.entry(Self.personasRequest).data
        let personas = personasList?.personas ?? []
        let models = context.store.entry(Self.modelsRequest).data ?? []
        let harnesses = context.store.entry(Self.dockRequest).data?.harnesses ?? []
        let spaces = context.store.entry(Self.spacesRequest).data?.spaces ?? []
        let spaceChats = chatsEntry.data?.chats ?? []
        let allSpaceChats = context.store.entry(SpacesLogic.allSpaceChatsRequest).data?.chats ?? []
        let hasCoordinator = space?.coordinatorChatId?.isEmpty == false
        let board = SpaceBoardLogic.build(
            chats: spaceChats,
            threads: hasCoordinator ? (context.store.entry(threadsRequest).data?.threads ?? []) : [],
            branches: branches,
            inbox: context.store.entry(inboxRequest).data?.items ?? [],
            tasks: tasks,
            coordinatorChatId: space?.coordinatorChatId
        )
        let findEntries = SpaceBoardLogic.findEntries(board)
        let findTexts = findEntries.map { $0.text }
        let panelDocked = !isNarrow && contextPanelOpen
        let panelFloating = isNarrow && narrowPanelOpen

        Group {
            if let error = spaceEntry.error, space == nil {
                VStack(alignment: .leading, spacing: 10) {
                    Text("Couldn\u{2019}t open this space")
                        .vesperText(.heading, theme)
                    Text(error.userMessage)
                        .vesperText(.body, theme)
                        .foregroundStyle(p.secondaryText)
                    Button("Back to Chat") { context.navigate("/chat") }
                        .buttonStyle(.bordered)
                }
                .padding(32)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            } else if let space {
                HStack(spacing: 0) {
                    ScrollViewReader { proxy in
                        ScrollView {
                            VStack(alignment: .leading, spacing: 22) {
                                headerSection(
                                    space: space,
                                    repos: repos,
                                    panelShown: panelDocked || panelFloating,
                                    p: p,
                                    onNewChat: {
                                        withAnimation(.easeOut(duration: 0.16)) {
                                            proxy.scrollTo("space-top", anchor: .top)
                                        }
                                        focusComposer()
                                    }
                                )
                                .id("space-top")

                                if !editing {
                                    composerCard(
                                        space: space,
                                        personas: personas,
                                        defaultPersonaId: personasList?.defaultPersonaId,
                                        models: models,
                                        harnesses: harnesses,
                                        repos: repos,
                                        knowledgeLinks: knowledgeLinks,
                                        p: p
                                    )
                                }

                                SpaceBoardView(
                                    space: space,
                                    board: board,
                                    chatsLoading: chatsEntry.data == nil && chatsEntry.isFetching,
                                    chatsError: chatsEntry.error?.userMessage,
                                    startingChat: startingChat,
                                    showAllConversations: $showAllChats,
                                    showDone: $showDone,
                                    onStartTask: { task in startTaskChat(space: space, task: task) }
                                )
                            }
                            .frame(maxWidth: 960, alignment: .leading)
                            .padding(.horizontal, 36)
                            .padding(.vertical, 24)
                            .frame(maxWidth: .infinity)
                        }
                        .onChange(of: context.find.current) { _, idx in
                            guard let idx, idx < findEntries.count else { return }
                            reveal(findEntries[idx].target, board: board, proxy: proxy)
                        }
                    }
                    .frame(minWidth: 0, maxWidth: .infinity)

                    if panelDocked {
                        Divider()
                        contextPanel(space: space)
                            .transition(.move(edge: .trailing))
                    }
                }
                .overlay(alignment: .trailing) {
                    if panelFloating {
                        HStack(spacing: 0) {
                            Divider()
                            contextPanel(space: space)
                        }
                        .transition(.move(edge: .trailing))
                    }
                }
                .onGeometryChange(for: CGFloat.self) { proxy in
                    proxy.size.width
                } action: { width in
                    availableWidth = width
                    if !isNarrow { narrowPanelOpen = false }
                }
                .sheet(isPresented: $showSourcesSheet) {
                    SpaceSourcesSheet(spaceId: space.id, spaceName: space.name)
                        .environment(context)
                        .environment(\.vesperTheme, theme)
                }
                .alert("Delete \(space.name)?", isPresented: $showDeleteAlert) {
                    Button("Cancel", role: .cancel) {}
                    Button("Delete space", role: .destructive) {
                        deleteSpace(space)
                    }
                } message: {
                    Text("Its instructions, \(space.sourceCount) \(space.sourceCount == 1 ? "source" : "sources") and \(space.memoryCount) \(space.memoryCount == 1 ? "memory" : "memories") are deleted. Its \(space.chatCount) \(space.chatCount == 1 ? "chat moves" : "chats move") to Recent.")
                }
            } else {
                ProgressView("Loading space\u{2026}")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .task(id: spaceId) {
            editing = false
            showAllChats = false
            showDone = false
            skipReposForChat = false
            syncWatches()
            installInspectorView()
        }
        .task(id: "\(spaceId)|\(space?.coordinatorChatId ?? "")") {
            syncCoordinatorWatches(enabled: hasCoordinator)
        }
        .task(id: windowVisible && AppPowerState.shared.isActive) {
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
        .onChange(of: findTexts, initial: true) { _, next in
            context.find.texts = next
        }
        .onChange(of: chromeFingerprint(space: space, sources: sources, reposCount: repos.count, linksCount: knowledgeLinks.count, personasCount: personas.count, spacesCount: spaces.count, chatsCount: spaceChats.count, allInFlightCount: SpacesLogic.inFlightChats(allSpaceChats).count)) { _, _ in
            publishChrome(
                space: space,
                personas: personas,
                spaces: spaces,
                chats: spaceChats,
                allSpaceChats: allSpaceChats
            )
        }
        .onAppear {
            publishChrome(
                space: space,
                personas: personas,
                spaces: spaces,
                chats: spaceChats,
                allSpaceChats: allSpaceChats
            )
            installCommands(space: space)
            installInspectorView()
        }
        .onChange(of: space?.id) { _, _ in
            installCommands(space: space)
        }
        .onDisappear {
            context.onCommand = nil
            context.inspectorView = nil
            context.find.texts = []
            for key in watchedKeys + coordinatorWatchedKeys { context.store.stopObserving(key) }
            watchedKeys = []
            coordinatorWatchedKeys = []
        }
    }

    // MARK: - Header & Edit Form

    @ViewBuilder
    private func headerSection(
        space: API.ChatSpace,
        repos: [API.ChatSpaceRepository],
        panelShown: Bool,
        p: NativePalette,
        onNewChat: @escaping () -> Void
    ) -> some View {
        if editing {
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 12) {
                    spaceTile(name: editName.isEmpty ? space.name : editName, color: editColor, size: 36)
                    TextField("Space name", text: $editName)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 16, weight: .semibold))
                }

                HStack(spacing: 6) {
                    ForEach(API.ChatSpaceColor.allKnown, id: \.rawValue) { c in
                        Button {
                            editColor = c
                        } label: {
                            Circle()
                                .fill(Color(cssHex: SpacesLogic.colorHex(for: c)) ?? .green)
                                .frame(width: 18, height: 18)
                                .overlay(
                                    Circle()
                                        .stroke(Color.primary, lineWidth: editColor == c ? 2 : 0)
                                        .padding(-2)
                                )
                        }
                        .buttonStyle(.plain)
                        .help(SpacesLogic.colorLabel(for: c))
                    }
                }

                TextField("What this space is for", text: $editDescription)
                    .textFieldStyle(.roundedBorder)

                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text("Instructions").font(.caption).foregroundStyle(p.secondaryText)
                        Spacer()
                        Text("\(editInstructions.count) / \(SpacesLogic.maxInstructions)")
                            .font(.caption2)
                            .foregroundStyle(p.tertiaryText)
                    }
                    TextEditor(text: $editInstructions)
                        .font(.system(size: 13))
                        .frame(height: 110)
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                }

                if let editError {
                    Text(editError)
                        .font(.caption)
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                }

                HStack(spacing: 8) {
                    Button(savingEdit ? "Saving\u{2026}" : "Save") {
                        saveEdits(space: space)
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(savingEdit || editName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)

                    Button("Cancel") { editing = false }
                        .buttonStyle(.bordered)
                }
            }
            .padding(16)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 12))
            .overlay(RoundedRectangle(cornerRadius: 12).stroke(p.border))
        } else {
            HStack(alignment: .center, spacing: 12) {
                spaceTile(name: space.name, color: space.color, size: 36)
                VStack(alignment: .leading, spacing: 3) {
                    Text(space.name)
                        .font(.system(size: theme.pointSize(.title) + 1, weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    Text(SpaceBoardLogic.headerSubtitle(
                        description: space.description,
                        repoUrls: repos.map(\.repoUrl),
                        personaName: space.persona?.name
                    ))
                    .font(.system(size: theme.pointSize(.small) + 0.5))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                }
                Spacer(minLength: 12)

                Button {
                    toggleContextPanel()
                } label: {
                    Label("Context", systemImage: "sidebar.right")
                        .font(.system(size: theme.pointSize(.body), weight: .medium))
                        .foregroundStyle(panelShown ? p.accent : p.secondaryText)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(panelShown ? p.selected : Color.clear, in: RoundedRectangle(cornerRadius: 7))
                        .overlay(RoundedRectangle(cornerRadius: 7).stroke(panelShown ? p.accent.opacity(0.35) : p.border))
                        .contentShape(RoundedRectangle(cornerRadius: 7))
                }
                .buttonStyle(.plain)
                .keyboardShortcut("0", modifiers: [.command, .option])
                .help(panelShown ? "Hide Context (\u{2325}\u{2318}0)" : "Show Context (\u{2325}\u{2318}0)")
                .accessibilityLabel("Context panel")
                .accessibilityValue(panelShown ? "Shown" : "Hidden")

                Menu {
                    Button("Edit space\u{2026}") { beginEditing(space) }
                    Button("Manage sources\u{2026}") { showSourcesSheet = true }
                    if let coordinatorChatId = space.coordinatorChatId, !coordinatorChatId.isEmpty {
                        Button("Open Coordinator") { context.navigate("/chat/\(coordinatorChatId)") }
                    }
                    Divider()
                    Button("Delete space\u{2026}", role: .destructive) { showDeleteAlert = true }
                } label: {
                    Image(systemName: "ellipsis")
                }
                .menuStyle(.button)
                .menuIndicator(.hidden)
                .buttonStyle(.bordered)
                .fixedSize()
                .help("More for this space")
                .accessibilityLabel("More for this space")

                Button(action: onNewChat) {
                    Label("New chat", systemImage: "plus")
                }
                .buttonStyle(.borderedProminent)
                .help("Start a new chat in \(space.name)")
            }
        }
    }

    // MARK: - Inline Composer

    private func composerCard(
        space: API.ChatSpace,
        personas: [API.Persona],
        defaultPersonaId: String?,
        models: [API.ChatHarnessModels],
        harnesses: [API.HarnessActivity],
        repos: [API.ChatSpaceRepository],
        knowledgeLinks: [API.ChatSpaceKnowledgeLink],
        p: NativePalette
    ) -> some View {
        let effectivePersonaId = pickedPersonaId ?? space.personaId ?? defaultPersonaId
        let activePersona = personas.first(where: { $0.id == effectivePersonaId }) ?? personas.first
        let hasInstructions = !space.instructions.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let hasMemory = space.spaceMemory || space.memoryCount > 0

        return VStack(alignment: .leading, spacing: 8) {
            ChatComposerSlot(
                chatId: nil,
                session: nil,
                personas: personas,
                activePersona: activePersona,
                harnessModels: models,
                harnesses: harnesses,
                workflows: [],
                repositories: [],
                selectedHarness: $pickedHarness,
                selectedModel: $pickedModel,
                selectedEffort: $pickedEffort,
                selectedRepoUrl: $pickedRepoUrl,
                onSelectNewChatPersona: { id in pickedPersonaId = id },
                onSend: { submission in
                    await sendFromSpaceComposer(space: space, submission: submission)
                },
                onCancel: {},
                onSetRepository: { repoUrl in
                    pickedRepoUrl = repoUrl
                    return nil
                },
                onCompact: { _ in nil },
                onStartWorkflow: { _, _ in nil },
                onStartMusic: { _ in nil },
                onCompare: { _, _ in nil },
                onStartLiveVoice: {
                    context.navigate("/chat")
                },
                prefill: composerPrefill,
                onPrefillApplied: { token in
                    if composerPrefill?.token == token {
                        composerPrefill = nil
                    }
                },
                inline: true,
                placeholderOverride: "Ask \(activePersona?.name ?? "Assistant") to work on \(space.name)\u{2026}"
            )

            if !repos.isEmpty || hasInstructions || !knowledgeLinks.isEmpty || hasMemory {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        if !repos.isEmpty {
                            contextChip(
                                skipReposForChat
                                    ? "Repos skipped"
                                    : repos.map { ChatCodeReviewLogic.repoName($0.repoUrl) }.joined(separator: ", "),
                                icon: "chevron.left.forwardslash.chevron.right",
                                included: !skipReposForChat,
                                help: skipReposForChat ? "Click to include Space repos" : "Click to skip repos for a brainstorm chat",
                                p: p
                            ) {
                                skipReposForChat.toggle()
                            }
                            .accessibilityValue(skipReposForChat ? "Skipped" : "Included")
                        }
                        if hasInstructions {
                            contextChip("Instructions", icon: "text.alignleft", help: "Show \(space.name)\u{2019}s instructions", p: p) {
                                showContextPanel()
                            }
                        }
                        if !knowledgeLinks.isEmpty {
                            contextChip("Knowledge \(knowledgeLinks.count)", icon: "folder", help: "Show linked Knowledge", p: p) {
                                showContextPanel()
                            }
                        }
                        if hasMemory {
                            contextChip("Memory", icon: "brain", help: space.spaceMemory ? "Memories stay in \(space.name)" : "Shares general memory", p: p) {
                                showContextPanel()
                            }
                        }
                    }
                    .padding(.horizontal, 4)
                }
            }

            if let composerError {
                Text(composerError)
                    .font(.system(size: 12))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    .padding(.horizontal, 4)
            }
        }
    }

    private func contextChip(
        _ label: String,
        icon: String,
        included: Bool = true,
        help: String,
        p: NativePalette,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 4) {
                Image(systemName: icon)
                    .font(.system(size: 9.5))
                Text(label)
                    .font(.system(size: theme.pointSize(.small) - 1))
                    .strikethrough(!included)
                    .lineLimit(1)
            }
            .foregroundStyle(included ? p.secondaryText : p.tertiaryText)
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(p.surface, in: Capsule())
            .overlay(Capsule().stroke(p.border))
        }
        .buttonStyle(.plain)
        .help(help)
    }

    private func spaceTile(name: String, color: API.ChatSpaceColor, size: CGFloat) -> some View {
        let bg = Color(cssHex: SpacesLogic.colorHex(for: color)) ?? .green
        return Text(SpacesLogic.initial(for: name))
            .font(.system(size: size * 0.48, weight: .bold))
            .foregroundStyle(Color.black.opacity(0.75))
            .frame(width: size, height: size)
            .background(bg, in: RoundedRectangle(cornerRadius: 8))
    }

    // MARK: - Context Panel

    private func contextPanel(space: API.ChatSpace) -> some View {
        SpaceContextPanel(
            spaceId: space.id,
            onEditSpace: { beginEditing(space) },
            onManageSources: { showSourcesSheet = true },
            onClose: { setContextPanel(open: false) }
        )
    }

    private func toggleContextPanel() {
        setContextPanel(open: !(isNarrow ? narrowPanelOpen : contextPanelOpen))
    }

    private func showContextPanel() {
        setContextPanel(open: true)
    }

    /// Docked (wide) state persists; the narrow window's floating panel is only for this visit.
    private func setContextPanel(open: Bool) {
        withAnimation(.easeInOut(duration: 0.18)) {
            if isNarrow {
                narrowPanelOpen = open
            } else {
                contextPanelOpen = open
            }
        }
    }

    private func focusComposer() {
        prefillToken += 1
        composerPrefill = ChatComposerPrefill(token: prefillToken, text: "")
    }

    // MARK: - Find

    private func reveal(_ target: SpaceBoardLogic.FindTarget, board: SpaceBoardLogic.Board, proxy: ScrollViewProxy) {
        let anchor: String
        switch target {
        case .row(let section, let chatId):
            if section == .done { showDone = true }
            anchor = "row:\(chatId)"
        case .attention(let id):
            anchor = "attention:\(id)"
        case .task(let id):
            if board.doneTasks.contains(where: { $0.id == id }) { showDone = true }
            anchor = "task:\(id)"
        case .conversation(let index, let chatId):
            if index >= SpacesLogic.pageChatsLimit { showAllChats = true }
            anchor = "chat:\(chatId)"
        }
        withAnimation(.easeOut(duration: 0.16)) {
            proxy.scrollTo(anchor, anchor: .center)
        }
    }

    // MARK: - Chrome & Mutations

    private func chromeFingerprint(
        space: API.ChatSpace?,
        sources: [API.ChatSpaceSource],
        reposCount: Int,
        linksCount: Int,
        personasCount: Int,
        spacesCount: Int,
        chatsCount: Int,
        allInFlightCount: Int
    ) -> String {
        "\(space?.id ?? "")|\(space?.name ?? "")|\(space?.coordinatorChatId ?? "")|\(space?.instructions.count ?? 0)|\(space?.spaceMemory ?? false)|\(space?.personaId ?? "")|\(space?.sourceCount ?? 0)|\(sources.count)|\(reposCount)|\(linksCount)|\(personasCount)|\(spacesCount)|\(chatsCount)|\(allInFlightCount)|\(editing)|\(inspectorOpen)|\(inspectorTabId)"
    }

    private func publishChrome(
        space: API.ChatSpace?,
        personas: [API.Persona],
        spaces: [API.ChatSpace],
        chats: [API.ChatSession],
        allSpaceChats: [API.ChatSession]
    ) {
        let nav = SpacesLogic.navModel(
            spaces: spaces,
            activeSpaceId: spaceId.isEmpty ? nil : spaceId,
            chats: chats,
            allSpaceChats: allSpaceChats,
            personas: personas,
            origin: context.baseURL()
        )
        guard let space else {
            context.chrome = NativeChrome(title: "Space", navigator: nav)
            return
        }

        let toolbar: [ShellToolbarItem] = editing ? [] : [
            ShellToolbarItem(id: "space.settings", label: "Edit", icon: "gear", kind: .button, showsLabel: true),
            ShellToolbarItem(
                id: "space.more",
                label: "More for this space",
                icon: "dots",
                kind: .menu,
                menu: [
                    MenuItem(id: "space.sources", label: "Manage sources", icon: "artifacts"),
                    MenuItem(id: "space.delete", label: "Delete space\u{2026}", icon: "trash", destructive: true),
                ]
            ),
        ]

        // Space context lives in the page's own Context panel; the shell inspector keeps the
        // cross-app drawers (Related Context and the companion chat), closed by default.
        let tabs: [InspectorTab] = [
            InspectorTab(id: "related", label: "Related", icon: "sparkles", kind: .native),
            InspectorTab(id: "chat", label: "Chat", icon: "msg", kind: .companion),
        ]

        let inspector = InspectorModel(
            id: "space:\(space.id)",
            open: inspectorOpen,
            activeTabId: tabs.contains(where: { $0.id == inspectorTabId }) ? inspectorTabId : "related",
            tabs: tabs,
            companion: CompanionContext(path: "/spaces/\(space.id)")
        )

        context.chrome = NativeChrome(
            title: space.name,
            toolbarItems: toolbar,
            inspector: inspector,
            navigator: nav
        )
    }

    private func installInspectorView() {
        let currentSpaceId = spaceId
        let currentTheme = theme
        let ctx = context
        ctx.inspectorView = { tabId in
            guard !currentSpaceId.isEmpty, tabId == "related" else { return nil }
            return AnyView(
                RelatedContextInspectorView(kind: "space", sourceId: currentSpaceId)
                    .id("related:space:\(currentSpaceId)")
                    .environment(ctx)
                    .environment(\.vesperTheme, currentTheme)
            )
        }
    }

    private func installCommands(space: API.ChatSpace?) {
        context.onCommand = { cmd in
            if let navAction = SpacesLogic.navAction(for: cmd) {
                switch navAction {
                case .newSpace: context.navigate("/spaces/new")
                case .openSpace(let id, let newTab):
                    if newTab { context.openInNewTab("/spaces/\(id)") } else { context.navigate("/spaces/\(id)") }
                case .openChat(let id, let newTab):
                    if newTab { context.openInNewTab("/chat/\(id)") } else { context.navigate("/chat/\(id)") }
                }
                return
            }
            switch cmd {
            case .inspectorVisibility(let open):
                inspectorOpen = open
            case .inspectorSelectTab(let tabId):
                inspectorTabId = tabId
                inspectorOpen = true
            case .toolbarAction(let itemId, let menuItemId):
                if itemId == "space.settings" {
                    if let space { beginEditing(space) }
                } else if menuItemId == "space.sources" {
                    showSourcesSheet = true
                } else if menuItemId == "space.delete" {
                    showDeleteAlert = true
                }
            default:
                break
            }
        }
    }

    private func beginEditing(_ space: API.ChatSpace) {
        editName = space.name
        editDescription = space.description
        editInstructions = space.instructions
        editColor = space.color
        editError = nil
        editing = true
    }

    private func saveEdits(space: API.ChatSpace) {
        let name = editName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return }
        savingEdit = true
        editError = nil
        Task {
            defer { savingEdit = false }
            do {
                let updated = try await context.store.mutate(
                    API.updateChatSpace(
                        spaceId: space.id,
                        body: API.ChatSpacePatch(
                            color: editColor,
                            description: editDescription.trimmingCharacters(in: .whitespacesAndNewlines),
                            instructions: editInstructions.trimmingCharacters(in: .whitespacesAndNewlines),
                            name: name
                        )
                    ),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
                context.store.setData(updated, for: spaceRequest)
                editing = false
            } catch {
                editError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func deleteSpace(_ space: API.ChatSpace) {
        deleting = true
        Task {
            defer { deleting = false }
            do {
                _ = try await context.store.mutate(
                    API.deleteChatSpace(spaceId: space.id),
                    invalidating: QueryInvalidation(resources: ["spaces", "chats"])
                )
                context.navigate("/spaces")
            } catch {
                context.showToast(ToastItemModel(id: "space.del", title: (error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error))
            }
        }
    }

    @MainActor
    private func sendFromSpaceComposer(space: API.ChatSpace, submission: ChatComposerSubmission) async -> String? {
        let body = submission.body.trimmingCharacters(in: .whitespacesAndNewlines)
        guard (!body.isEmpty || !submission.attachmentIds.isEmpty), !startingChat else { return nil }
        startingChat = true
        composerError = nil
        defer { startingChat = false }
        do {
            let created = try await context.store.mutate(
                API.createChat(body: API.NewChat(
                    effort: pickedEffort,
                    harness: pickedHarness,
                    model: pickedModel,
                    noRepo: skipReposForChat ? true : nil,
                    personaId: pickedPersonaId,
                    repoUrl: pickedRepoUrl,
                    spaceId: space.id
                )),
                invalidating: QueryInvalidation(resources: ["chats", "spaces"])
            )
            _ = try await context.store.mutate(
                API.postChatMessage(
                    id: created.id,
                    body: API.NewChatMessage(
                        attachmentIds: submission.attachmentIds.isEmpty ? nil : submission.attachmentIds,
                        body: body,
                        contextRefs: submission.contextRefs,
                        research: submission.research ? true : nil
                    )
                ),
                invalidating: QueryInvalidation(resources: ["chats", "spaces"])
            )
            context.navigate("/chat/\(created.id)")
            return nil
        } catch {
            return (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func startSpaceChat(space: API.ChatSpace, taskId: String? = nil, initialBody: String) {
        let body = initialBody.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty, !startingChat else { return }
        startingChat = true
        composerError = nil
        Task {
            defer { startingChat = false }
            do {
                let created = try await context.store.mutate(
                    API.createChat(body: API.NewChat(
                        effort: pickedEffort,
                        harness: pickedHarness,
                        model: pickedModel,
                        noRepo: skipReposForChat ? true : nil,
                        personaId: pickedPersonaId,
                        repoUrl: pickedRepoUrl,
                        spaceId: space.id,
                        taskId: taskId
                    )),
                    invalidating: QueryInvalidation(resources: ["chats", "spaces"])
                )
                _ = try await context.store.mutate(
                    API.postChatMessage(
                        id: created.id,
                        body: API.NewChatMessage(body: body)
                    ),
                    invalidating: QueryInvalidation(resources: ["chats", "spaces"])
                )
                context.navigate("/chat/\(created.id)")
            } catch {
                composerError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func startTaskChat(space: API.ChatSpace, task: API.ChatSpaceTask) {
        startSpaceChat(space: space, taskId: task.id, initialBody: task.title)
    }


    private func syncWatches() {
        for key in watchedKeys { context.store.stopObserving(key) }
        watchedKeys = []

        func watch<T: Decodable & Sendable>(_ req: APIRequest<T>) {
            context.store.observe(req)
            context.store.load(req)
            watchedKeys.append(req.key)
        }

        if !spaceId.isEmpty {
            watch(spaceRequest)
            watch(sourcesRequest)
            watch(reposRequest)
            watch(knowledgeRequest)
            watch(tasksRequest)
            watch(branchesRequest)
            watch(chatsRequest)
            watch(inboxRequest)
            watch(proposalsRequest)
        }
        watch(Self.personasRequest)
        watch(Self.modelsRequest)
        watch(Self.spacesRequest)
        watch(Self.dockRequest)
        watch(SpacesLogic.allSpaceChatsRequest)
    }

    /// Coordinator threads feed the board only while the space has a Coordinator.
    private func syncCoordinatorWatches(enabled: Bool) {
        for key in coordinatorWatchedKeys { context.store.stopObserving(key) }
        coordinatorWatchedKeys = []
        guard enabled, !spaceId.isEmpty else { return }
        context.store.observe(threadsRequest)
        context.store.load(threadsRequest)
        coordinatorWatchedKeys = [threadsRequest.key]
    }
}

/// Sources management modal for a Space: upload files, paste text, add websites, and remove sources.
private struct SpaceSourcesSheet: View {
    enum AddMode { case list, text, website, library, link, canvas }

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let spaceId: String
    let spaceName: String

    @State private var mode: AddMode = .list
    @State private var titleInput = ""
    @State private var textInput = ""
    @State private var urlInput = ""
    @State private var busy = false
    @State private var errorMessage: String?

    private static let libraryRequest = API.listLibraryItems()
    private static let savedLinksRequest = API.listLibraryItems(kind: .link)
    private static let canvasesRequest = API.listMyCanvases()

    private var sourcesRequest: APIRequest<API.ChatSpaceSourceList> {
        API.listChatSpaceSources(spaceId: spaceId)
    }

    var body: some View {
        let p = theme.palette
        let data = context.store.entry(sourcesRequest).data
        let sources = data?.sources ?? []

        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("\(spaceName) sources")
                    .font(.headline)
                Spacer()
                if let data {
                    Text("\(SpacesLogic.formatTokens(data.inlineTokens)) / \(SpacesLogic.formatTokens(data.inlineBudget)) inline")
                        .font(.caption.monospaced())
                        .foregroundStyle(p.tertiaryText)
                }
                Button { dismiss() } label: {
                    Image(systemName: "xmark").foregroundStyle(p.secondaryText)
                }
                .buttonStyle(.plain)
            }

            if mode == .list {
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 8) {
                        Button { uploadFile() } label: {
                            Label("Upload file", systemImage: "doc.badge.plus")
                        }
                        .buttonStyle(.bordered)
                        .disabled(busy)

                        Button {
                            mode = .text
                            titleInput = ""
                            textInput = ""
                            errorMessage = nil
                        } label: {
                            Label("Paste text", systemImage: "text.alignleft")
                        }
                        .buttonStyle(.bordered)
                        .disabled(busy)

                        Button {
                            mode = .website
                            urlInput = ""
                            errorMessage = nil
                        } label: {
                            Label("Add website", systemImage: "globe")
                        }
                        .buttonStyle(.bordered)
                        .disabled(busy)
                    }

                    HStack(spacing: 8) {
                        Button {
                            mode = .library
                            errorMessage = nil
                            context.store.load(Self.libraryRequest)
                        } label: {
                            Label("From Library", systemImage: "books.vertical")
                        }
                        .buttonStyle(.bordered)
                        .disabled(busy)

                        Button {
                            mode = .link
                            errorMessage = nil
                            context.store.load(Self.savedLinksRequest)
                        } label: {
                            Label("From saved links", systemImage: "link")
                        }
                        .buttonStyle(.bordered)
                        .disabled(busy)

                        Button {
                            mode = .canvas
                            errorMessage = nil
                            context.store.load(Self.canvasesRequest)
                        } label: {
                            Label("From a canvas", systemImage: "square.on.square")
                        }
                        .buttonStyle(.bordered)
                        .disabled(busy)
                    }
                }

                if let errorMessage {
                    Text(errorMessage)
                        .font(.caption)
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                }

                Divider()

                if sources.isEmpty {
                    Text("No sources yet. Upload files, paste notes, or add websites for every chat in this space.")
                        .font(.callout)
                        .foregroundStyle(p.secondaryText)
                        .frame(maxWidth: .infinity, minHeight: 160)
                } else {
                    ScrollView {
                        LazyVStack(spacing: 0) {
                            ForEach(sources, id: \.id) { s in
                                HStack(spacing: 10) {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(SpacesLogic.sourceName(s))
                                            .font(.system(size: 13, weight: .medium))
                                            .lineLimit(1)
                                        Text(SpacesLogic.sourceDetail(s))
                                            .font(.system(size: 11))
                                            .foregroundStyle(p.tertiaryText)
                                    }
                                    Spacer()
                                    Text(s.delivery == .inline ? "Inline" : "Searched")
                                        .font(.system(size: 10, weight: .medium))
                                        .foregroundStyle(s.delivery == .inline ? theme.swiftUIColor("state-done", fallback: .green) : p.accent)
                                        .padding(.horizontal, 7)
                                        .padding(.vertical, 2)
                                        .background(p.surface, in: Capsule())
                                        .overlay(Capsule().stroke(p.border))
                                    if let url = s.url, !url.isEmpty {
                                        Button { context.openExternal(url) } label: {
                                            Image(systemName: "arrow.up.right.square").font(.system(size: 12))
                                        }
                                        .buttonStyle(.plain)
                                        .help("Open URL")
                                    }
                                    Button {
                                        removeSource(s.id)
                                    } label: {
                                        Image(systemName: "trash")
                                            .font(.system(size: 12))
                                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                                    }
                                    .buttonStyle(.plain)
                                    .disabled(busy)
                                }
                                .padding(.vertical, 8)
                                Divider()
                            }
                        }
                    }
                    .frame(minHeight: 200, maxHeight: 340)
                }
            } else if mode == .text {
                TextField("Title", text: $titleInput).textFieldStyle(.roundedBorder)
                TextEditor(text: $textInput)
                    .font(.system(size: 13))
                    .frame(height: 180)
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                if let errorMessage {
                    Text(errorMessage).font(.caption).foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                }
                HStack {
                    Button("Back") { mode = .list }
                    Spacer()
                    Button(busy ? "Adding\u{2026}" : "Add text source") {
                        addTextSource()
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(busy || textInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            } else if mode == .website {
                TextField("https://example.com/guide", text: $urlInput).textFieldStyle(.roundedBorder)
                if let errorMessage {
                    Text(errorMessage).font(.caption).foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                }
                HStack {
                    Button("Back") { mode = .list }
                    Spacer()
                    Button(busy ? "Fetching\u{2026}" : "Add website") {
                        addWebsiteSource()
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(busy || urlInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            } else if mode == .library || mode == .link {
                let isLinks = mode == .link
                let entry = context.store.entry(isLinks ? Self.savedLinksRequest : Self.libraryRequest)
                let items = (entry.data?.items ?? []).filter { isLinks ? $0.kind == .link : $0.kind != .link }
                pickerListView(
                    title: isLinks ? "From saved links" : "From Library",
                    loading: entry.data == nil && entry.isFetching,
                    isEmpty: items.isEmpty,
                    emptyText: isLinks ? "No saved links yet." : "Nothing in your Library yet.",
                    p: p
                ) {
                    ForEach(items, id: \.id) { item in
                        Button {
                            addLibraryOrLinkSource(itemId: item.id, kind: isLinks ? .link : .library)
                        } label: {
                            HStack(spacing: 8) {
                                Image(systemName: isLinks ? "link" : "doc")
                                    .font(.system(size: 12))
                                    .foregroundStyle(p.secondaryText)
                                Text(item.title.isEmpty ? item.filename : item.title)
                                    .font(.system(size: 13, weight: .medium))
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                Spacer()
                                Text(isLinks ? (item.site ?? item.url ?? "link") : item.kind.rawValue)
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.tertiaryText)
                                    .lineLimit(1)
                            }
                            .padding(.vertical, 6)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .disabled(busy)
                        Divider()
                    }
                }
            } else if mode == .canvas {
                let entry = context.store.entry(Self.canvasesRequest)
                let canvases = entry.data?.canvases ?? []
                pickerListView(
                    title: "From a canvas",
                    loading: entry.data == nil && entry.isFetching,
                    isEmpty: canvases.isEmpty,
                    emptyText: "No canvases yet.",
                    p: p
                ) {
                    ForEach(canvases, id: \.id) { canvas in
                        Button {
                            addCanvasSource(canvasId: canvas.id)
                        } label: {
                            HStack(spacing: 8) {
                                Image(systemName: "square.on.square")
                                    .font(.system(size: 12))
                                    .foregroundStyle(p.secondaryText)
                                Text(canvas.title.isEmpty ? "Untitled canvas" : canvas.title)
                                    .font(.system(size: 13, weight: .medium))
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                Spacer()
                                Text(canvas.kind.rawValue)
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.tertiaryText)
                                    .lineLimit(1)
                            }
                            .padding(.vertical, 6)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .disabled(busy)
                        Divider()
                    }
                }
            }
        }
        .padding(20)
        .frame(width: 560)
        .onAppear { context.store.load(sourcesRequest) }
    }

    @ViewBuilder
    private func pickerListView<Content: View>(
        title: String,
        loading: Bool,
        isEmpty: Bool,
        emptyText: String,
        p: NativePalette,
        @ViewBuilder rows: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title)
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(p.text)
            if loading {
                ProgressView()
                    .frame(maxWidth: .infinity, minHeight: 160)
            } else if isEmpty {
                Text(emptyText)
                    .font(.callout)
                    .foregroundStyle(p.secondaryText)
                    .frame(maxWidth: .infinity, minHeight: 160)
            } else {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        rows()
                    }
                }
                .frame(minHeight: 180, maxHeight: 300)
            }
            if let errorMessage {
                Text(errorMessage).font(.caption).foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
            HStack {
                Button("Back") { mode = .list }
                    .disabled(busy)
                Spacer()
                if busy {
                    Text("Adding\u{2026}")
                        .font(.caption)
                        .foregroundStyle(p.tertiaryText)
                }
            }
        }
    }

    private func addTextSource() {
        let text = textInput.trimmingCharacters(in: .whitespacesAndNewlines)
        let title = titleInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await context.store.mutate(
                    API.addChatSpaceSource(
                        spaceId: spaceId,
                        body: API.NewChatSpaceSource(kind: .text, text: text, title: title.isEmpty ? "Notes" : title)
                    ),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
                _ = await context.store.refetch(sourcesRequest)
                mode = .list
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func addWebsiteSource() {
        let url = urlInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !url.isEmpty else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await context.store.mutate(
                    API.addChatSpaceSource(
                        spaceId: spaceId,
                        body: API.NewChatSpaceSource(kind: .website, url: url)
                    ),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
                _ = await context.store.refetch(sourcesRequest)
                mode = .list
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func addLibraryOrLinkSource(itemId: String, kind: API.NewChatSpaceSource.Kind) {
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await context.store.mutate(
                    API.addChatSpaceSource(
                        spaceId: spaceId,
                        body: API.NewChatSpaceSource(itemId: itemId, kind: kind)
                    ),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
                _ = await context.store.refetch(sourcesRequest)
                mode = .list
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func addCanvasSource(canvasId: String) {
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await context.store.mutate(
                    API.addChatSpaceSource(
                        spaceId: spaceId,
                        body: API.NewChatSpaceSource(canvasId: canvasId, kind: .canvas)
                    ),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
                _ = await context.store.refetch(sourcesRequest)
                mode = .list
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func uploadFile() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.allowedContentTypes = [.pdf, .plainText, .commaSeparatedText, .json, .png, .jpeg, .gif, .webP]
        guard panel.runModal() == .OK, let url = panel.url else { return }
        guard let data = try? Data(contentsOf: url) else {
            errorMessage = "Couldn\u{2019}t read selected file."
            return
        }
        var form = APIMultipartForm()
        let contentType = UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "application/octet-stream"
        form.addFile("file", filename: url.lastPathComponent, contentType: contentType, data: data)
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await context.store.mutate(
                    API.uploadChatSpaceSource(spaceId: spaceId, body: form),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
                _ = await context.store.refetch(sourcesRequest)
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func removeSource(_ sourceId: String) {
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await context.store.mutate(
                    API.deleteChatSpaceSource(spaceId: spaceId, sourceId: sourceId),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
                _ = await context.store.refetch(sourcesRequest)
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

import SwiftUI
import VesperCore

struct SpaceBoardView: View {
    let space: API.ChatSpace
    let board: SpaceBoardLogic.Board
    let tasks: [API.ChatSpaceTask]
    let chats: [API.ChatSession]
    let hasMore: Bool
    let chatsLoading: Bool
    let chatsError: String?
    let tasksLoading: Bool
    let tasksError: String?
    let startingChat: Bool
    let onStartTask: (API.ChatSpaceTask) -> Void
    let onNewChat: () -> Void
    let onContext: () -> Void

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var tab = SpaceBoardTab.overview
    @State private var hoveredId: String?
    @State private var busyChatIds: Set<String> = []
    @State private var newTaskTitle = ""
    @State private var addingTask = false
    @State private var showCompleted = false
    @State private var showDone = false
    @State private var search = ""
    @State private var personaId = ""
    @State private var olderChats: [API.ChatSession] = []
    @State private var reachedEnd = false
    @State private var loadingOlder = false
    @State private var historyError: String?
    @State private var historyGeneration = 0
    @FocusState private var addingTaskFocused: Bool

    var body: some View {
        let p = theme.palette
        let groups = SpaceTaskGroups(open: board.backlog, all: tasks)
        let history = SpaceChatHistory(chats: tab == .chats ? chats + olderChats : [], search: search, personaId: personaId)
        let entries = SpaceBoardLogic.findEntries(findBoard(groups: groups, history: history))
        let current = context.find.current.flatMap { entries.indices.contains($0) ? entries[$0].target : nil }

        VStack(spacing: 0) {
            switcher(p: p)
            Divider()
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(alignment: .leading, spacing: 20) {
                        if let chatsError, tab != .tasks {
                            loadError(chatsError) { _ = await context.store.refetch(SpacesLogic.spaceChatsRequest(spaceId: space.id)) }
                        }
                        if let tasksError, tab != .chats {
                            loadError(tasksError) { _ = await context.store.refetch(API.listChatSpaceTasks(spaceId: space.id)) }
                        }
                        switch tab {
                        case .overview:
                            overview(p: p)
                        case .tasks:
                            taskList(groups, p: p)
                        case .chats:
                            chatList(history, p: p)
                        }
                    }
                    .padding(.horizontal, 16)
                    .padding(.vertical, 18)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .id(tab)
                .onChange(of: current) { _, target in
                    if let target { reveal(target, proxy: proxy) }
                }
            }
        }
        .onChange(of: entries.map(\.text), initial: true) { _, texts in
            context.find.texts = texts
        }
        .onDisappear { context.find.texts = [] }
        .onChange(of: chats.map(\.id)) { _, _ in
            historyGeneration += 1
            olderChats = []
            reachedEnd = false
            historyError = nil
        }
    }

    private func switcher(p: NativePalette) -> some View {
        HStack(spacing: 12) {
            Picker("Space view", selection: $tab) {
                Text("Overview").tag(SpaceBoardTab.overview)
                Text("Tasks  \(tasksLoading ? space.openTaskCount ?? 0 : board.backlog.count)").tag(SpaceBoardTab.tasks)
                Text("Chats  \(hasMore || chatsLoading ? space.chatCount : chats.count)").tag(SpaceBoardTab.chats)
            }
            .labelsHidden()
            .pickerStyle(.segmented)
            .fixedSize()
            Spacer(minLength: 0)
            Button {
                context.window()?.showFindBar()
            } label: {
                Label("Find", systemImage: "magnifyingglass")
                    .font(theme.font(.small))
                    .foregroundStyle(p.secondaryText)
            }
            .buttonStyle(.plain)
            .help("Find in \(tab.rawValue) (⌘F)")
        }
        .padding(.horizontal, 26)
        .padding(.bottom, 12)
    }

    private func loadError(_ error: String, retry: @escaping @MainActor () async -> Void) -> some View {
        HStack {
            Text(error).foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            Button("Retry") { Task { await retry() } }
        }
        .padding(.horizontal, 10)
    }

    private func findBoard(groups: SpaceTaskGroups, history: SpaceChatHistory) -> SpaceBoardLogic.Board {
        var visible = SpaceBoardLogic.Board()
        switch tab {
        case .overview:
            visible = board
            if !chats.isEmpty { visible.backlog = [] }
            visible.doneTasks = []
        case .tasks:
            visible.backlog = groups.linked + groups.pending
            visible.doneTasks = groups.completed
        case .chats:
            visible.conversations = history.groups.flatMap(\.chats)
        }
        return visible
    }

    private func reveal(_ target: SpaceBoardLogic.FindTarget, proxy: ScrollViewProxy) {
        let anchor: String
        switch target {
        case .row(let section, let chatId):
            if section == .done { showDone = true }
            anchor = "row:\(chatId)"
        case .attention(let id):
            anchor = "attention:\(id)"
        case .task(let id):
            if tasks.contains(where: { $0.id == id && $0.done }) { showCompleted = true }
            anchor = "task:\(id)"
        case .conversation(_, let chatId):
            anchor = "chat:\(chatId)"
        }
        // A disclosure or a search can materialize the matched row on the next layout.
        DispatchQueue.main.async { proxy.scrollTo(anchor, anchor: .center) }
    }

    @ViewBuilder
    private func overview(p: NativePalette) -> some View {
        let firstWaitingId = board.unlinkedAttention.isEmpty ? board.waitingOnYou.first?.chatId : nil
        if board.waitingCount > 0 {
            section(title: "Waiting on you", count: board.waitingCount, color: waitingColor, p: p) {
                ForEach(Array(board.unlinkedAttention.enumerated()), id: \.element.id) { index, item in
                    attentionRow(item, primary: index == 0, p: p)
                }
                ForEach(board.waitingOnYou) { row in
                    threadRow(row, primary: row.chatId == firstWaitingId, p: p)
                }
            }
        }
        if !board.working.isEmpty {
            section(title: "In progress", count: board.working.count, color: workingColor, p: p) {
                ForEach(board.working) { threadRow($0, primary: false, p: p) }
            }
        }
        if !board.readyForReview.isEmpty {
            section(title: "Ready for review", count: board.readyForReview.count, color: reviewColor, p: p) {
                ForEach(board.readyForReview) { threadRow($0, primary: false, p: p) }
            }
        }
        if !board.conversations.isEmpty {
            let limit = context.find.query.isEmpty ? SpacesLogic.pageChatsLimit : board.conversations.count
            section(title: "Recent chats", count: board.conversations.count, color: p.tertiaryText, p: p) {
                ForEach(board.conversations.prefix(limit), id: \.id) { conversationRow($0, p: p) }
                Button("View all chats") { tab = .chats }
                    .buttonStyle(.plain)
                    .foregroundStyle(p.accent)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
            }
        }
        if !board.doneThisWeek.isEmpty {
            DisclosureGroup("Done this week  \(board.doneThisWeek.count)", isExpanded: $showDone) {
                ForEach(board.doneThisWeek) { threadRow($0, primary: false, p: p) }
            }
            .padding(.horizontal, 10)
        }
        if chats.isEmpty && !tasks.isEmpty {
            if !board.backlog.isEmpty {
                section(title: "Open tasks", count: board.backlog.count, color: p.secondaryText, p: p) {
                    ForEach(board.backlog, id: \.id) { taskRow($0, p: p) }
                }
            }
            Button("View all tasks") { tab = .tasks }
                .buttonStyle(.plain)
                .foregroundStyle(p.accent)
                .padding(.horizontal, 10)
        }
        if chatsLoading || tasksLoading {
            ProgressView().frame(maxWidth: .infinity)
        } else if chats.isEmpty && tasks.isEmpty && board.waitingCount == 0 && board.bucketedChatIds.isEmpty && chatsError == nil && tasksError == nil {
            VStack(spacing: 12) {
                Image(systemName: "square.stack.3d.up")
                    .font(theme.scaledFont(size: 30)).foregroundStyle(p.accent)
                Text("Get started in \(space.name)").vesperText(.heading, theme)
                Text("Start a chat below, add a task, or set the context your chats will share.")
                    .vesperText(.body, theme).foregroundStyle(p.secondaryText)
                    .multilineTextAlignment(.center).frame(maxWidth: 380)
                HStack {
                    Button("Start chat", action: onNewChat).buttonStyle(.borderedProminent)
                    Button("Add a task") { tab = .tasks }
                    Button("Set up context", action: onContext)
                }
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 32)
        }
    }

    private var waitingColor: Color { theme.swiftUIColor("state-waiting", fallback: .orange) }
    private var workingColor: Color { theme.swiftUIColor("state-done", fallback: .green) }
    private var reviewColor: Color { theme.swiftUIColor("state-review", fallback: .purple) }

    private func section<Content: View>(
        title: String, count: Int, color: Color, p: NativePalette, @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            sectionTitle(title, count: count, color: color, p: p)
                .padding(.horizontal, 10)
            VStack(spacing: 2) { content() }
        }
    }

    private func sectionTitle(_ title: String, count: Int, color: Color, p: NativePalette) -> some View {
        HStack(spacing: 6) {
            Text(title.uppercased())
                .font(.system(size: theme.pointSize(.micro) + 0.5, weight: .semibold))
                .tracking(0.6)
                .foregroundStyle(p.secondaryText)
            Text("\(count)")
                .font(.system(size: theme.pointSize(.micro) + 0.5, weight: .semibold).monospacedDigit())
                .foregroundStyle(color)
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }

    @ViewBuilder
    private func taskList(_ groups: SpaceTaskGroups, p: NativePalette) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "plus").foregroundStyle(p.tertiaryText)
            TextField("Add a task", text: $newTaskTitle)
                .textFieldStyle(.plain)
                .font(theme.font(.body))
                .focused($addingTaskFocused)
                .onSubmit { createTask() }
                .disabled(addingTask)
            Button(addingTask ? "Adding…" : "Add", action: createTask)
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
                .disabled(addingTask || newTaskTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
        .padding(10)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).stroke(p.border))
        .padding(.horizontal, 10)

        if tasksLoading {
            ProgressView().frame(maxWidth: .infinity)
        } else if board.backlog.isEmpty && tasksError == nil {
            Text("No open tasks. Add one above to start a chat from it.")
                .font(theme.font(.body))
                .foregroundStyle(p.secondaryText)
                .padding(.horizontal, 10)
        }
        if !groups.linked.isEmpty {
            section(title: "With chats", count: groups.linked.count, color: workingColor, p: p) {
                ForEach(groups.linked, id: \.id) { taskRow($0, p: p) }
            }
        }
        if !groups.pending.isEmpty {
            section(title: "To do", count: groups.pending.count, color: p.secondaryText, p: p) {
                ForEach(groups.pending, id: \.id) { taskRow($0, p: p) }
            }
        }
        if !groups.completed.isEmpty {
            DisclosureGroup("Completed  \(groups.completed.count)", isExpanded: $showCompleted) {
                ForEach(groups.completed, id: \.id) { taskRow($0, p: p) }
            }
            .padding(.horizontal, 10)
        }
    }

    @ViewBuilder
    private func chatList(_ history: SpaceChatHistory, p: NativePalette) -> some View {
        HStack(spacing: 10) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass").foregroundStyle(p.tertiaryText)
                TextField("Search chats", text: $search)
                    .textFieldStyle(.plain)
                    .onExitCommand { search = "" }
                if !search.isEmpty {
                    Button { search = "" } label: { Image(systemName: "xmark.circle.fill") }
                        .buttonStyle(.plain)
                        .foregroundStyle(p.tertiaryText)
                        .accessibilityLabel("Clear chat search")
                }
            }
            .padding(7)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))
            Picker("Persona", selection: $personaId) {
                Text("All personas").tag("")
                if history.hasAssistant { Text("Assistant").tag("none") }
                ForEach(history.personas, id: \.id) { person in Text(person.name).tag(person.id) }
            }
            .labelsHidden()
            .pickerStyle(.menu)
            .frame(maxWidth: 170)
        }
        .padding(.horizontal, 10)
        if chatsLoading {
            ProgressView().frame(maxWidth: .infinity)
        } else if history.groups.isEmpty && chatsError == nil && !loadingOlder {
            Text(chats.isEmpty ? "Start your first chat below." : "No chats match your filters.")
                .foregroundStyle(p.secondaryText)
                .padding(.horizontal, 10)
        }
        ForEach(history.groups) { group in
            LazyVStack(alignment: .leading, spacing: 2) {
                sectionTitle(group.id, count: group.chats.count, color: p.tertiaryText, p: p)
                    .padding(.horizontal, 10)
                    .padding(.bottom, 4)
                ForEach(group.chats, id: \.id) { conversationRow($0, p: p) }
            }
        }
        if hasMore && !reachedEnd {
            HStack {
                if let historyError {
                    Text(historyError).foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                }
                if loadingOlder {
                    ProgressView().controlSize(.small)
                } else {
                    Button("Load older chats") { Task { await loadOlder() } }
                }
            }
            .padding(.horizontal, 10)
            .task(id: !search.isEmpty || !personaId.isEmpty) {
                guard !search.isEmpty || !personaId.isEmpty else { return }
                await loadOlder(all: true)
            }
        }
    }

    private func loadOlder(all: Bool = false) async {
        guard !loadingOlder else { return }
        let generation = historyGeneration
        loadingOlder = true
        defer { loadingOlder = false }
        historyError = nil
        repeat {
            let request = API.listChats(personaId: "all", space: space.id, offset: chats.count + olderChats.count)
            let entry = await context.store.refetch(request)
            guard !Task.isCancelled, generation == historyGeneration else { return }
            if let error = entry.error {
                historyError = error.userMessage
                return
            }
            guard let page = entry.data else { return }
            let known = Set((chats + olderChats).map(\.id))
            let more = page.chats.filter { !known.contains($0.id) }
            olderChats.append(contentsOf: more)
            reachedEnd = !page.hasMore || more.isEmpty
        } while all && !reachedEnd
    }

    // MARK: - Rows

    private func threadRow(_ row: SpaceBoardLogic.Row, primary: Bool, p: NativePalette) -> some View {
        let rowId = "row:\(row.chatId)"
        return HStack(spacing: 10) {
            avatar(personaId: row.personaId, name: row.personaName, running: row.running, p: p)
            VStack(alignment: .leading, spacing: 2) {
                Text(row.title)
                    .font(.system(size: theme.pointSize(.body) + 0.5, weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                if !row.meta.isEmpty {
                    Text(row.meta)
                        .font(.system(size: theme.pointSize(.small) - 0.5))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                }
            }
            Spacer(minLength: 8)
            ageLabel(row.timestamp, p: p)
            statusPill(row.status, p: p)
            if row.budgetPaused {
                budgetMenu(row, p: p)
            } else {
                actionButton(row.action.label, primary: primary) {
                    context.navigate("/chat/\(row.chatId)")
                }
                .accessibilityLabel("\(row.action.label): \(row.title)")
            }
        }
        .modifier(BoardRowChrome(
            id: rowId,
            highlighted: context.find.matches(SpaceBoardLogic.findText(row)),
            onOpen: { context.navigate("/chat/\(row.chatId)") }
        ))
        .accessibilityLabel("\(row.title), \(row.status.label)")
    }

    private func attentionRow(_ item: API.InboxItem, primary: Bool, p: NativePalette) -> some View {
        let status = SpaceBoardLogic.attentionStatus(item.kind).status
        let href = item.href
        let open: () -> Void = {
            if href.hasPrefix("/") { context.navigate(href) }
            else if !href.isEmpty { context.openExternal(href) }
        }
        return HStack(spacing: 10) {
            Image(systemName: "hand.raised")
                .font(.system(size: 11.5))
                .foregroundStyle(waitingColor)
                .frame(width: 26, height: 26)
                .background(waitingColor.opacity(0.14), in: Circle())
            VStack(alignment: .leading, spacing: 2) {
                Text(item.title)
                    .font(.system(size: theme.pointSize(.body) + 0.5, weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                if !item.summary.isEmpty {
                    Text(item.summary)
                        .font(.system(size: theme.pointSize(.small) - 0.5))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                }
            }
            Spacer(minLength: 8)
            ageLabel(item.createdAt, p: p)
            statusPill(status, p: p)
            if !href.isEmpty {
                actionButton("Open", primary: primary, action: open)
                    .accessibilityLabel("Open: \(item.title)")
            }
        }
        .modifier(BoardRowChrome(
            id: "attention:\(item.id)",
            highlighted: context.find.matches(SpaceBoardLogic.findText(item)),
            onOpen: open
        ))
        .accessibilityLabel("\(item.title), \(status.label)")
    }

    private func conversationRow(_ chat: API.ChatSession, p: NativePalette) -> some View {
        let isCoordinator = chat.id == space.coordinatorChatId
        let title = chat.title.trimmingCharacters(in: .whitespacesAndNewlines)
        return HStack(spacing: 10) {
            avatar(personaId: chat.persona?.id, name: chat.persona?.name ?? "Assistant", running: chat.state == .running, p: p)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    if isCoordinator {
                        Image(systemName: "sparkles")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(p.accent)
                            .accessibilityLabel("Space Coordinator")
                    } else if chat.scheduledTask?.isPersistentThread == true {
                        Image(systemName: "clock")
                            .font(.system(size: 11, weight: .medium))
                            .foregroundStyle(p.accent)
                    }
                    Text(title.isEmpty ? "Untitled chat" : title)
                        .font(.system(size: theme.pointSize(.body) + 0.5, weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    if let sched = chat.scheduledTask, sched.isPersistentThread {
                        Text(ScheduledLogic.compactCadence(sched))
                            .font(.system(size: theme.pointSize(.small) - 1, weight: .medium))
                            .foregroundStyle(p.secondaryText)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1)
                            .background(p.surface, in: Capsule())
                            .overlay(Capsule().stroke(p.border, lineWidth: 1))
                    }
                }
                Text(SpaceBoardLogic.conversationMeta(chat, isCoordinator: isCoordinator))
                    .font(.system(size: theme.pointSize(.small) - 0.5))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            if chat.unread > 0 {
                Text("\(chat.unread) unread")
                    .font(theme.font(.small))
                    .foregroundStyle(p.accent)
            }
            ageLabel(chat.lastMessageAt ?? chat.createdAt, p: p)
        }
        .modifier(BoardRowChrome(
            id: "chat:\(chat.id)",
            highlighted: context.find.matches(SpaceBoardLogic.findText(chat)),
            onOpen: { context.navigate("/chat/\(chat.id)") }
        ))
        .accessibilityLabel(title.isEmpty ? "Untitled chat" : title)
        .contextMenu {
            Button("Open in New Tab") { context.openInNewTab("/chat/\(chat.id)") }
        }
    }

    private func taskRow(_ task: API.ChatSpaceTask, p: NativePalette) -> some View {
        HStack(spacing: 10) {
            Button {
                toggleTask(task)
            } label: {
                Image(systemName: task.done ? "checkmark.circle.fill" : "circle")
                    .font(.system(size: 15))
                    .foregroundStyle(task.done ? p.accent : p.tertiaryText)
                    .frame(width: 26, height: 26)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(task.done ? "Mark \(task.title) not done" : "Mark \(task.title) done")

            Text(task.title)
                .font(.system(size: theme.pointSize(.body) + 0.5))
                .foregroundStyle(task.done ? p.tertiaryText : p.text)
                .strikethrough(task.done)
                .lineLimit(2)

            Spacer(minLength: 8)

            if let chatId = task.chatId, !chatId.isEmpty {
                Button("Open chat \u{203A}") { context.navigate("/chat/\(chatId)") }
                    .buttonStyle(.plain)
                    .font(.system(size: theme.pointSize(.small) - 0.5, weight: .medium))
                    .foregroundStyle(p.accent)
                    .accessibilityLabel("Open chat for \(task.title)")
            } else if !task.done {
                Button("Start chat \u{203A}") { onStartTask(task) }
                    .buttonStyle(.plain)
                    .font(.system(size: theme.pointSize(.small) - 0.5, weight: .medium))
                    .foregroundStyle(p.accent)
                    .disabled(startingChat)
                    .accessibilityLabel("Start a chat from \(task.title)")
            }

            Button {
                deleteTask(task.id)
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10))
                    .foregroundStyle(p.tertiaryText)
            }
            .buttonStyle(.plain)
            .help("Delete task")
            .accessibilityLabel("Delete \(task.title)")
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
        .background(
            context.find.matches(task.title) ? p.selected : (hoveredId == "task:\(task.id)" ? p.hover : Color.clear),
            in: RoundedRectangle(cornerRadius: 8)
        )
        .onHover { inside in
            if inside { hoveredId = "task:\(task.id)" } else if hoveredId == "task:\(task.id)" { hoveredId = nil }
        }
        .id("task:\(task.id)")
    }

    // MARK: - Pieces

    private func avatar(personaId: String?, name: String, running: Bool, p: NativePalette) -> some View {
        WorkPersonaAvatarView(id: personaId, handle: nil, name: name, size: 26, active: running)
            .overlay(alignment: .bottomTrailing) {
                if running {
                    Circle()
                        .fill(workingColor)
                        .frame(width: 8, height: 8)
                        .overlay(Circle().stroke(p.background, lineWidth: 1.5))
                        .offset(x: 1, y: 1)
                        .accessibilityLabel("Running")
                }
            }
    }

    private func ageLabel(_ iso: String, p: NativePalette) -> some View {
        Text(APIDate.shortAgo(iso))
            .font(.system(size: theme.pointSize(.small) - 1).monospacedDigit())
            .foregroundStyle(p.tertiaryText)
            .lineLimit(1)
    }

    private func statusPill(_ status: SpaceBoardLogic.Status, p: NativePalette) -> some View {
        let colors = pillColors(status.tone, p: p)
        return Text(status.label)
            .font(.system(size: theme.pointSize(.small) - 1.5, weight: .medium))
            .foregroundStyle(colors.fg)
            .padding(.horizontal, 7)
            .padding(.vertical, 2)
            .background(colors.bg, in: Capsule())
            .lineLimit(1)
            .fixedSize()
    }

    private func pillColors(_ tone: SpaceBoardLogic.Tone, p: NativePalette) -> (fg: Color, bg: Color) {
        switch tone {
        case .waiting:
            (theme.swiftUIColor("pill-human-fg", fallback: .orange), theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.15)))
        case .working:
            (theme.swiftUIColor("pill-done-fg", fallback: .green), theme.swiftUIColor("pill-done-bg", fallback: Color.green.opacity(0.15)))
        case .review:
            (theme.swiftUIColor("pill-review-fg", fallback: .purple), theme.swiftUIColor("pill-review-bg", fallback: Color.purple.opacity(0.15)))
        case .failed:
            (theme.swiftUIColor("pill-blocked-fg", fallback: .red), theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.15)))
        case .done, .neutral:
            (theme.swiftUIColor("pill-neutral-fg", fallback: p.secondaryText), theme.swiftUIColor("pill-neutral-bg", fallback: p.surface))
        }
    }

    private func actionButton(_ label: String, primary: Bool, action: @escaping () -> Void) -> some View {
        Group {
            if primary {
                Button(label, action: action).buttonStyle(.borderedProminent)
            } else {
                Button(label, action: action).buttonStyle(.bordered)
            }
        }
        .controlSize(.small)
    }

    private func budgetMenu(_ row: SpaceBoardLogic.Row, p: NativePalette) -> some View {
        let busy = busyChatIds.contains(row.chatId)
        return Menu {
            Button("Continue with +50k tokens") { decideBudget(row.chatId, SpaceCoordinatorActions.continueBudget) }
            Button("Uncap") { decideBudget(row.chatId, SpaceCoordinatorActions.uncapBudget) }
            Button("Stop thread") { decideBudget(row.chatId, SpaceCoordinatorActions.stopBudget) }
            Divider()
            Button("Open chat") { context.navigate("/chat/\(row.chatId)") }
        } label: {
            if busy {
                ProgressView().controlSize(.mini)
            } else {
                Text("Budget")
            }
        }
        .menuStyle(.button)
        .buttonStyle(.bordered)
        .controlSize(.small)
        .fixedSize()
        .disabled(busy)
        .help("Continue, uncap or stop this paused thread")
        .accessibilityLabel("Budget decision for \(row.title)")
    }

    // MARK: - Mutations

    private func decideBudget(_ chatId: String, _ body: API.SpaceThreadBudgetDecision) {
        guard !busyChatIds.contains(chatId) else { return }
        busyChatIds.insert(chatId)
        Task {
            defer { busyChatIds.remove(chatId) }
            do {
                try await SpaceCoordinatorActions.decideBudget(context, spaceId: space.id, chatId: chatId, body: body)
            } catch {
                context.showToast(ToastItemModel(id: "space.board.budget", title: SpaceCoordinatorActions.errorMessage(error), tone: .error))
            }
        }
    }

    private func createTask() {
        let title = newTaskTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !title.isEmpty, !addingTask else { return }
        addingTask = true
        Task {
            defer { addingTask = false }
            do {
                _ = try await context.store.mutate(
                    API.createChatSpaceTask(spaceId: space.id, body: API.NewChatSpaceTask(title: title)),
                    invalidating: SpaceBoardLogic.taskInvalidation
                )
                newTaskTitle = ""
                addingTaskFocused = true
            } catch {
                context.showToast(ToastItemModel(id: "space.task.add", title: SpaceCoordinatorActions.errorMessage(error), tone: .error))
            }
        }
    }

    private func toggleTask(_ task: API.ChatSpaceTask) {
        Task {
            do {
                _ = try await context.store.mutate(
                    API.updateChatSpaceTask(spaceId: space.id, taskId: task.id, body: API.ChatSpaceTaskPatch(done: !task.done)),
                    invalidating: SpaceBoardLogic.taskInvalidation
                )
            } catch {
                context.showToast(ToastItemModel(id: "space.task.toggle", title: SpaceCoordinatorActions.errorMessage(error), tone: .error))
            }
        }
    }

    private func deleteTask(_ taskId: String) {
        Task {
            do {
                _ = try await context.store.mutate(
                    API.deleteChatSpaceTask(spaceId: space.id, taskId: taskId),
                    invalidating: SpaceBoardLogic.taskInvalidation
                )
            } catch {
                context.showToast(ToastItemModel(id: "space.task.del", title: SpaceCoordinatorActions.errorMessage(error), tone: .error))
            }
        }
    }
}

/// A board row's shared chrome: padding, hover and find highlight, click-to-open and its scroll id.
private struct BoardRowChrome: ViewModifier {
    let id: String
    let highlighted: Bool
    @State private var hovered = false
    let onOpen: () -> Void

    @Environment(\.vesperTheme) private var theme

    func body(content: Content) -> some View {
        let p = theme.palette
        content
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .background(
                highlighted ? p.selected : (hovered ? p.hover : Color.clear),
                in: RoundedRectangle(cornerRadius: 8)
            )
            .contentShape(Rectangle())
            .onTapGesture(perform: onOpen)
            .onHover { hovered = $0 }
            .accessibilityElement(children: .contain)
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { onOpen() }
            .accessibilityAction(named: "Open", onOpen)
            .id(id)
    }
}

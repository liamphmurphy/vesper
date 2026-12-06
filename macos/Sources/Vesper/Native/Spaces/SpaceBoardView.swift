import SwiftUI
import VesperCore

/// The Space hub's work board: Waiting on You, Working, Ready for Review, the Backlog (the space's
/// tasks), Conversations (chats that aren't tracked work) and a collapsed Done This Week. Built
/// by `SpaceBoardLogic`; every row opens its chat.
struct SpaceBoardView: View {
    let space: API.ChatSpace
    let board: SpaceBoardLogic.Board
    let chatsLoading: Bool
    let chatsError: String?
    let startingChat: Bool
    @Binding var showAllConversations: Bool
    @Binding var showDone: Bool
    let onStartTask: (API.ChatSpaceTask) -> Void

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var hoveredId: String?
    @State private var busyChatIds: Set<String> = []
    @State private var newTaskTitle = ""
    @State private var addingTask = false
    @State private var showTaskComposer = false

    var body: some View {
        let p = theme.palette
        let firstWaitingId = board.unlinkedAttention.isEmpty ? board.waitingOnYou.first?.chatId : nil

        VStack(alignment: .leading, spacing: 22) {
            if board.waitingCount > 0 {
                section(title: "Waiting on you", count: board.waitingCount, color: waitingColor, hint: nil, p: p) {
                    EmptyView()
                } content: {
                    ForEach(Array(board.unlinkedAttention.enumerated()), id: \.element.id) { index, item in
                        attentionRow(item, primary: index == 0, p: p)
                    }
                    ForEach(board.waitingOnYou) { row in
                        threadRow(row, primary: row.chatId == firstWaitingId, p: p)
                    }
                }
            }

            if !board.working.isEmpty {
                section(title: "Working", count: board.working.count, color: workingColor, hint: nil, p: p) {
                    EmptyView()
                } content: {
                    ForEach(board.working) { row in
                        threadRow(row, primary: false, p: p)
                    }
                }
            }

            if !board.readyForReview.isEmpty {
                section(title: "Ready for review", count: board.readyForReview.count, color: reviewColor, hint: nil, p: p) {
                    EmptyView()
                } content: {
                    ForEach(board.readyForReview) { row in
                        threadRow(row, primary: false, p: p)
                    }
                }
            }

            backlogSection(p: p)

            conversationsSection(p: p)

            if board.doneCount > 0 {
                doneSection(p: p)
            }
        }
    }

    // MARK: - Sections

    private var waitingColor: Color { theme.swiftUIColor("state-waiting", fallback: .orange) }
    private var workingColor: Color { theme.swiftUIColor("state-done", fallback: .green) }
    private var reviewColor: Color { theme.swiftUIColor("state-review", fallback: .purple) }

    private func section<Content: View, Trailing: View>(
        title: String,
        count: Int,
        color: Color,
        hint: String?,
        p: NativePalette,
        @ViewBuilder trailing: () -> Trailing,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                sectionTitle(title, count: count, color: color, p: p)
                Spacer(minLength: 8)
                if let hint {
                    Text(hint)
                        .font(.system(size: theme.pointSize(.small) - 1))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                }
                trailing()
            }
            .padding(.horizontal, 10)
            VStack(spacing: 2) {
                content()
            }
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

    private func backlogSection(p: NativePalette) -> some View {
        section(
            title: "Backlog",
            count: board.backlog.count,
            color: theme.swiftUIColor("state-backlog", fallback: p.tertiaryText),
            hint: "Tasks become chats when you start them",
            p: p
        ) {
            Button {
                showTaskComposer.toggle()
            } label: {
                Image(systemName: showTaskComposer ? "xmark" : "plus")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(p.secondaryText)
                    .frame(width: 18, height: 18)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(showTaskComposer ? "Done adding tasks" : "Add a task")
            .accessibilityLabel(showTaskComposer ? "Done adding tasks" : "Add a task")
        } content: {
            if showTaskComposer {
                HStack(spacing: 8) {
                    TextField("Add a task for \(space.name)\u{2026}", text: $newTaskTitle)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: theme.pointSize(.body)))
                        .onSubmit { createTask() }
                    Button(addingTask ? "Adding\u{2026}" : "Add") { createTask() }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.small)
                        .disabled(addingTask || newTaskTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
                .padding(.horizontal, 10)
                .padding(.bottom, 4)
            }
            if board.backlog.isEmpty && !showTaskComposer {
                Text("No open tasks. Add one to start it as a chat later.")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.tertiaryText)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
            }
            ForEach(board.backlog, id: \.id) { task in
                taskRow(task, p: p)
            }
        }
    }

    @ViewBuilder
    private func conversationsSection(p: NativePalette) -> some View {
        let conversations = board.conversations
        let visible = showAllConversations ? conversations : Array(conversations.prefix(SpacesLogic.pageChatsLimit))
        let remaining = conversations.count - visible.count
        let nothingElse = board.waitingCount == 0 && board.working.isEmpty && board.readyForReview.isEmpty && board.doneCount == 0

        section(
            title: "Conversations",
            count: conversations.count,
            color: p.tertiaryText,
            hint: "Chats that aren\u{2019}t tracked work",
            p: p
        ) {
            EmptyView()
        } content: {
            if let chatsError {
                Text("Couldn\u{2019}t load chats: \(chatsError)")
                    .font(.system(size: theme.pointSize(.body)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
            } else if chatsLoading {
                ProgressView()
                    .controlSize(.small)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
            } else if conversations.isEmpty {
                Text(nothingElse ? "No chats in \(space.name) yet. Start one above." : "Every chat here is tracked work.")
                    .font(.system(size: theme.pointSize(.body)))
                    .foregroundStyle(p.secondaryText)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
            } else {
                ForEach(visible, id: \.id) { chat in
                    conversationRow(chat, p: p)
                }
                if remaining > 0 {
                    Button("Show \(remaining) more") {
                        showAllConversations = true
                    }
                    .buttonStyle(.plain)
                    .font(.system(size: theme.pointSize(.body)))
                    .foregroundStyle(p.accent)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 10)
                    .padding(.top, 6)
                }
            }
        }
    }

    private func doneSection(p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Button {
                withAnimation(.easeInOut(duration: 0.15)) { showDone.toggle() }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: showDone ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                        .frame(width: 10)
                    sectionTitle("Done this week", count: board.doneCount, color: p.tertiaryText, p: p)
                    Spacer()
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .padding(.horizontal, 10)
            .accessibilityLabel("Done this week, \(board.doneCount)")
            .accessibilityValue(showDone ? "Expanded" : "Collapsed")

            if showDone {
                VStack(spacing: 2) {
                    ForEach(board.doneThisWeek) { row in
                        threadRow(row, primary: false, p: p)
                    }
                    ForEach(board.doneTasks, id: \.id) { task in
                        taskRow(task, p: p)
                    }
                }
            }
        }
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
            hoveredId: $hoveredId,
            onOpen: { context.navigate("/chat/\(row.chatId)") }
        ))
        .accessibilityLabel("\(row.title), \(row.status.label)")
    }

    private func attentionRow(_ item: API.InboxItem, primary: Bool, p: NativePalette) -> some View {
        let status = SpaceBoardLogic.attentionStatus(item.kind).status
        let href = item.href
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
                actionButton("Open", primary: primary) { context.navigate(href) }
                    .accessibilityLabel("Open: \(item.title)")
            }
        }
        .modifier(BoardRowChrome(
            id: "attention:\(item.id)",
            highlighted: context.find.matches(SpaceBoardLogic.findText(item)),
            hoveredId: $hoveredId,
            onOpen: { if !href.isEmpty { context.navigate(href) } }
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
            ageLabel(chat.lastMessageAt ?? chat.createdAt, p: p)
        }
        .modifier(BoardRowChrome(
            id: "chat:\(chat.id)",
            highlighted: context.find.matches(SpaceBoardLogic.findText(chat)),
            hoveredId: $hoveredId,
            onOpen: { context.navigate("/chat/\(chat.id)") }
        ))
        .accessibilityLabel(title.isEmpty ? "Untitled chat" : title)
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
    @Binding var hoveredId: String?
    let onOpen: () -> Void

    @Environment(\.vesperTheme) private var theme

    func body(content: Content) -> some View {
        let p = theme.palette
        content
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .background(
                highlighted ? p.selected : (hoveredId == id ? p.hover : Color.clear),
                in: RoundedRectangle(cornerRadius: 8)
            )
            .contentShape(Rectangle())
            .onTapGesture(perform: onOpen)
            .onHover { inside in
                if inside { hoveredId = id } else if hoveredId == id { hoveredId = nil }
            }
            .accessibilityElement(children: .contain)
            .accessibilityAddTraits(.isButton)
            .accessibilityAction(named: "Open", onOpen)
            .id(id)
    }
}

import AppKit
import SwiftUI
import VesperCore

extension ChatScreen {
    // MARK: - Actions & Mutations

    func scheduledTaskInfo(forChatId targetChatId: String) -> (id: String, name: String, enabled: Bool)? {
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

    func openScheduleEditor(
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

    func runScheduledTaskNow(taskId: String, name: String) {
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

    func toggleScheduledTaskEnabled(taskId: String, enabled: Bool) {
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

    func resolvedPersona(session: API.ChatSession?, personas: [API.Persona]) -> API.Persona? {
        if let id = session?.persona?.id, let match = personas.first(where: { $0.id == id }) {
            return match
        }
        if let picked = model.newChatPersonaId, let match = personas.first(where: { $0.id == picked }) {
            return match
        }
        return personas.first(where: { $0.isDefault }) ?? personas.first
    }

    func submitFromComposer(_ submission: ChatComposerSubmission, activePersona: API.Persona?) async -> String? {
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

    func sendMessage(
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

    func setChatRepository(_ repoUrl: String) async -> String? {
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

    func compactChat(focus: String?) async -> String? {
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

    func startChatWorkflow(workflowId: String, input: String) async -> String? {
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

    func startChatMusic(prompt: String) async -> String? {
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

    func startCompareAside(option: ChatCompareOption, question: String) async -> String? {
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

    func cancelActiveTurn() async {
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

    func editLastMessage(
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

    func archiveChat(id: String, archived: Bool, showUndo: Bool = true) {
        Task {
            do {
                let revision = try await resolveAuthoritativeRevision(forChatId: id)
                let updated = try await context.store.mutate(
                    API.updateChat(id: id, body: API.ChatPatch(archived: archived, revision: revision)),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                context.store.setData(updated, for: API.getChat(id: id))
                if showUndo {
                    let title = archived ? "Conversation archived" : "Conversation restored"
                    context.showToast(
                        ToastItemModel(
                            id: "chat.archive.\(id)",
                            title: title,
                            actionLabel: "Undo",
                            durationMs: 7000
                        )
                    ) { event in
                        if event == .action {
                            archiveChat(id: id, archived: !archived, showUndo: false)
                        }
                    }
                }
            } catch {
                vlog("chat: archiveChat(\(id), archived: \(archived)) failed: \(error)")
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(
                    ToastItemModel(
                        id: "chat.archive.err.\(id)",
                        title: archived ? "Couldn\u{2019}t archive conversation" : "Couldn\u{2019}t unarchive conversation",
                        description: msg,
                        tone: .error
                    )
                )
            }
        }
    }

    func deleteChat(id: String) {
        Task {
            do {
                _ = try await context.store.mutate(
                    API.deleteChat(id: id),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                if chatId == id {
                    context.navigate("/chat")
                }
            } catch {
                vlog("chat: deleteChat(\(id)) failed: \(error)")
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(
                    ToastItemModel(
                        id: "chat.delete.err.\(id)",
                        title: "Couldn\u{2019}t delete conversation",
                        description: msg,
                        tone: .error
                    )
                )
            }
        }
    }

    private func resolveAuthoritativeRevision(forChatId id: String) async throws -> Int {
        if let rev = context.store.entry(API.getChat(id: id)).data?.revision {
            return rev
        }
        if let rev = context.store.entry(chatsRequest).data?.chats.first(where: { $0.id == id })?.revision {
            return rev
        }
        if let rev = context.store.entry(scheduledChatsRequest).data?.chats.first(where: { $0.id == id })?.revision {
            return rev
        }
        let fetched = await context.store.refetch(API.getChat(id: id))
        if let rev = fetched.data?.revision {
            return rev
        }
        if let err = fetched.error {
            throw err
        }
        throw APIError.unreachable
    }

    func commitInlineRename(session: API.ChatSession) {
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

    func renameSheet() -> some View {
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
                    let cachedRev = chats.first(where: { $0.id == id })?.revision
                    model.renameTargetId = nil
                    guard !title.isEmpty else { return }
                    Task {
                        do {
                            let rev: Int
                            if let cachedRev {
                                rev = cachedRev
                            } else {
                                rev = try await resolveAuthoritativeRevision(forChatId: id)
                            }
                            let updated = try await context.store.mutate(
                                API.updateChat(id: id, body: API.ChatPatch(revision: rev, title: title)),
                                invalidating: QueryInvalidation(resources: ["chats"])
                            )
                            context.store.setData(updated, for: API.getChat(id: id))
                        } catch {
                            vlog("chat: renameSheet(\(id)) failed: \(error)")
                            let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                            context.showToast(
                                ToastItemModel(
                                    id: "chat.rename.err",
                                    title: "Couldn\u{2019}t rename conversation",
                                    description: msg,
                                    tone: .error
                                )
                            )
                        }
                    }
                }
                .buttonStyle(.vesper(.primary))
            }
        }
        .padding(20)
        .frame(width: 360)
    }

    func markReadIfNeeded(session: API.ChatSession?) async {
        guard context.isActiveTab, windowVisible else { return }
        guard let chatId, let session, session.unread > 0, session.messageCount > 0 else { return }
        do {
            _ = try await context.store.mutate(
                API.markChatRead(id: chatId, body: API.MarkChatReadBody(seq: session.messageCount)),
                invalidating: QueryInvalidation(resources: ["chats"])
            )
        } catch {
            vlog("chat: markChatRead(\(chatId)) failed: \(error)")
        }
    }

    // MARK: - Full-Chat Export & Keyboard Shortcuts

    func exportChatMenu(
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
                Text("1–6 — Pick active choice option")
                Text("1–9 / ⌘↩ — Answer & send ask card")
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

    func installKeyboardMonitor() {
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
            let messages = messagesRequest.flatMap { context.store.entry($0).data?.messages } ?? []

            guard let action = ChatKeyboardNavLogic.resolveAction(
                keyCode: event.keyCode,
                charactersIgnoringModifiers: event.charactersIgnoringModifiers,
                command: flags.contains(.command),
                shift: flags.contains(.shift),
                option: flags.contains(.option),
                control: flags.contains(.control)
            ) else {
                // Unmodified 1–6 answers the latest unanswered `choices` card when no text input
                // or inline interactive card currently owns keyboard focus.
                if let chatId,
                   !ChatInlineCardFocusRegistry.shared.hasFocusedCard,
                   !(window.firstResponder is NSTextView),
                   !(window.firstResponder is NSTextField),
                   model.submittingChatId != chatId,
                   let digitIndex = ChatKeyboardNavLogic.digitKeyIndex(
                       charactersIgnoringModifiers: event.charactersIgnoringModifiers,
                       command: flags.contains(.command),
                       shift: flags.contains(.shift),
                       option: flags.contains(.option),
                       control: flags.contains(.control)
                   ) {
                    let session = context.store.entry(API.getChat(id: chatId)).data
                    if session?.state != .running,
                       let card = ChatKeyboardNavLogic.activeChoicesCard(in: messages),
                       digitIndex < card.options.count {
                        let personas = context.store.entry(API.listPersonas()).data?.personas ?? []
                        let personaId = session?.persona?.id ?? model.newChatPersonaId
                        let activePersona = personas.first(where: { $0.id == personaId })
                        let reply = ChatChoicesCard.choicePrompt(card.options[digitIndex].label)
                        Task { _ = await sendMessage(reply, activePersona: activePersona) }
                        return nil
                    }
                }
                return event
            }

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

    func removeKeyboardMonitor() {
        if let keyMonitor {
            NSEvent.removeMonitor(keyMonitor)
            self.keyMonitor = nil
        }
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

    func stepIntoRun(chatId: String, devSession: API.ChatDevSession?) {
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
    func stepIntoRunBanner(chatId: String, devSession: API.ChatDevSession) -> some View {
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
    func queuedSteersBanner(chatId: String, steers: [API.ChatSteer]) -> some View {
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

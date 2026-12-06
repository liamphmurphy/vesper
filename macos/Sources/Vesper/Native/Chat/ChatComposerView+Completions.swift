import AppKit
import SwiftUI
import VesperCore

extension ChatComposerView {
    // MARK: - Completions (@mention, [[context, & /slash)

    enum CompletionMode: Equatable {
        case mention(ChatMentionTrigger)
        case wikiLink(ChatWikiLinkTrigger)
        case slashCommand
        case slashArg(commandName: String)
    }

    struct ResolvedCompletion: Equatable {
        let heading: String
        let mode: CompletionMode
        let items: [ChatCompletionItem]
    }

    func handleDraftChange(text: String, cursorUTF16: Int, save: Bool) {
        if !isApplyingDictation, speech.listening, text != lastDictatedText {
            cancelDictation()
        }

        let nextHasText = !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        if nextHasText != hasDraftText {
            hasDraftText = nextHasText
        }

        let nextSlash: ChatParsedCommand? = text.hasPrefix("/") ? ChatSlashCommandLogic.parseCommand(text) : nil
        if nextSlash != parsedSlashCommand {
            parsedSlashCommand = nextSlash
        }

        if completionDismissedText != nil && completionDismissedText != text {
            completionDismissedText = nil
        }

        updateCompletion(text: text, cursorUTF16: cursorUTF16, resetIndex: true)

        if save {
            scheduleDraftSave(for: chatId)
        }
    }

    func handleSelectionChange(text: String, cursorUTF16: Int) {
        // Only @mentions and [[context triggers depend on cursor position.
        guard activeCompletion != nil || text.contains("@") || text.contains("[[") else { return }
        updateCompletion(text: text, cursorUTF16: cursorUTF16, resetIndex: false)
    }

    private func updateCompletion(text: String, cursorUTF16: Int, resetIndex: Bool) {
        if completionDismissedText != text,
           let wikiTrigger = ChatComposerContextLogic.detectWikiLinkTrigger(in: text, cursorUTF16: cursorUTF16) {
            scheduleWikiLinkSearch(query: wikiTrigger.query)
        } else if wikiLinkQuery != nil {
            wikiLinkSearchTask?.cancel()
            wikiLinkSearchTask = nil
            wikiLinkQuery = nil
            wikiLinkResults = []
        }

        let next = resolvedCompletion(for: text, cursorUTF16: cursorUTF16)
        if next != activeCompletion {
            activeCompletion = next
            if completionIndex != 0 { completionIndex = 0 }
        } else if resetIndex && activeCompletion != nil && completionIndex != 0 {
            completionIndex = 0
        }
    }

    private func scheduleWikiLinkSearch(query: String) {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard wikiLinkQuery != trimmed else { return }
        wikiLinkQuery = trimmed
        wikiLinkSearchTask?.cancel()
        guard let client = context.store.client else { return }
        let spaceId = session?.space?.id
        wikiLinkSearchTask = Task {
            try? await Task.sleep(for: .milliseconds(140))
            guard !Task.isCancelled else { return }
            let searchQuery = trimmed.isEmpty ? "recent" : trimmed
            do {
                let res = try await client.send(
                    SemanticSearchAPI.workspaceSearch(
                        query: searchQuery,
                        kinds: ["page", "recording", "mail", "calendar", "annotation", "sheet"],
                        spaceId: spaceId,
                        limit: 10
                    )
                )
                guard !Task.isCancelled else { return }
                wikiLinkResults = res.items
                let refreshed = resolvedCompletion(for: editor.text, cursorUTF16: editor.cursorUTF16)
                if refreshed != activeCompletion {
                    activeCompletion = refreshed
                    completionIndex = 0
                }
            } catch {
                // Keep existing results on transient error.
            }
        }
    }

    func dismissCompletion() {
        completionDismissedText = editor.text
        if activeCompletion != nil {
            activeCompletion = nil
        }
    }

    func setDraftProgrammatically(_ text: String, cursorUTF16: Int? = nil, save: Bool = true) {
        editor.setText(text, cursorUTF16: cursorUTF16)
        handleDraftChange(text: editor.text, cursorUTF16: editor.cursorUTF16, save: save)
    }

    private func resolvedCompletion(for text: String, cursorUTF16: Int) -> ResolvedCompletion? {
        if completionDismissedText == text { return nil }
        guard text.hasPrefix("/") || text.hasPrefix("#") || text.contains("@") || text.contains("[[") else { return nil }

        let currentPersonaId = activePersona?.id ?? session?.persona?.id
        let currentSpaceId = session?.space?.id

        if let hashQuery = ChatPromptTemplateLogic.hashMenuQuery(for: text) {
            let tpls = ChatPromptTemplateLogic.matchingTemplates(
                promptTemplates,
                query: hashQuery,
                personaId: currentPersonaId,
                spaceId: currentSpaceId
            )
            guard !tpls.isEmpty else { return nil }
            let items = tpls.map { tpl in
                let badge = ChatPromptTemplateLogic.scopeLabel(template: tpl, personas: personas, spaces: spaces)
                let needsSpace = ChatPromptTemplateLogic.hasInputPlaceholder(tpl.body)
                return ChatCompletionItem(
                    id: "tpl-hash:\(tpl.id)",
                    title: "#\(tpl.slug)",
                    subtitle: tpl.description.isEmpty ? tpl.title : tpl.description,
                    badge: badge,
                    personaId: nil,
                    applyValue: needsSpace ? "#\(tpl.slug) " : "#\(tpl.slug)"
                )
            }
            return ResolvedCompletion(heading: "Prompt Templates", mode: .slashCommand, items: items)
        }

        if let menu = ChatSlashCommandLogic.commandMenu(for: text) {
            switch menu {
            case .command(let query):
                let matches = ChatSlashCommandLogic.matchingCommands(query: query, isRunning: isRunning)
                var items = matches.map { cmd in
                    ChatCompletionItem(
                        id: "cmd:\(cmd.name)",
                        title: "/\(cmd.name)",
                        subtitle: cmd.hint,
                        badge: cmd.args,
                        personaId: nil,
                        applyValue: ChatSlashCommandLogic.applyCommandCompletion(cmd)
                    )
                }
                let tpls = ChatPromptTemplateLogic.matchingTemplates(
                    promptTemplates,
                    query: query,
                    personaId: currentPersonaId,
                    spaceId: currentSpaceId
                )
                for tpl in tpls {
                    let scope = ChatPromptTemplateLogic.scopeLabel(template: tpl, personas: personas, spaces: spaces)
                    let needsSpace = ChatPromptTemplateLogic.hasInputPlaceholder(tpl.body)
                    items.append(ChatCompletionItem(
                        id: "tpl:\(tpl.id)",
                        title: "/\(tpl.slug)",
                        subtitle: tpl.description.isEmpty ? tpl.title : tpl.description,
                        badge: scope == "Personal" ? "template" : scope,
                        personaId: nil,
                        applyValue: needsSpace ? "/\(tpl.slug) " : "/\(tpl.slug)"
                    ))
                }
                guard !items.isEmpty else { return nil }
                return ResolvedCompletion(heading: "Commands", mode: .slashCommand, items: items)

            case .arg(let name, let query):
                let items = argumentCompletions(commandName: name, query: query)
                guard !items.isEmpty else { return nil }
                return ResolvedCompletion(heading: "/\(name) options", mode: .slashArg(commandName: name), items: items)
            }
        }

        if let trigger = ChatComposerContextLogic.detectWikiLinkTrigger(in: text, cursorUTF16: cursorUTF16) {
            let items: [ChatCompletionItem] = wikiLinkResults.compactMap { item in
                guard ChatComposerContextLogic.chip(from: item) != nil else { return nil }
                let subtitle = item.snippet.isEmpty ? item.subtitle : item.snippet
                let badge = item.kind == "mail"
                    ? "\(RelatedContextLogic.kindDisplayName(item.kind)) · Untrusted"
                    : RelatedContextLogic.kindDisplayName(item.kind)
                return ChatCompletionItem(
                    id: "ctx:\(item.kind):\(item.id)",
                    title: item.title.isEmpty ? "Untitled" : item.title,
                    subtitle: subtitle,
                    badge: badge,
                    personaId: nil,
                    symbol: RelatedContextLogic.kindIcon(item.kind),
                    accentKind: item.kind,
                    applyValue: "\(item.kind):\(item.id)"
                )
            }
            guard !items.isEmpty else { return nil }
            let heading = trigger.query.trimmingCharacters(in: .whitespaces).isEmpty
                ? "Pin Context from Vesper"
                : "Pin Context · “\(trigger.query)”"
            return ResolvedCompletion(heading: heading, mode: .wikiLink(trigger), items: items)
        }

        if let trigger = ChatMentionLogic.detectTrigger(in: text, cursorUTF16: cursorUTF16) {
            let participantIds = Set((session?.participants ?? []).map(\.id))
            let candidates = personas.map(ChatMentionCandidate.init)
            let ranked = ChatMentionLogic.rankCandidates(candidates, query: trigger.query, participantIds: participantIds)
            let items = ranked.map { c in
                ChatCompletionItem(
                    id: "mention:\(c.id)",
                    title: c.name,
                    subtitle: c.handle.map { "@\($0)" },
                    badge: participantIds.contains(c.id) ? "in chat" : nil,
                    personaId: c.id,
                    applyValue: c.name
                )
            }
            return ResolvedCompletion(heading: "Personas", mode: .mention(trigger), items: items)
        }

        return nil
    }

    private func argumentCompletions(commandName: String, query: String) -> [ChatCompletionItem] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        switch commandName {
        case "model", "compare":
            return compareOptions()
                .filter { q.isEmpty || $0.model.lowercased().contains(q) || $0.modelLabel.lowercased().contains(q) || $0.harnessLabel.lowercased().contains(q) }
                .map {
                    ChatCompletionItem(
                        id: "model:\($0.id)",
                        title: $0.modelLabel,
                        subtitle: $0.harnessLabel,
                        badge: $0.isDefault ? "default" : nil,
                        personaId: nil,
                        applyValue: $0.model
                    )
                }
        case "effort":
            return API.ChatEffort.allKnown
                .filter { q.isEmpty || $0.rawValue.lowercased().contains(q) }
                .map {
                    ChatCompletionItem(
                        id: "effort:\($0.rawValue)",
                        title: $0.rawValue.capitalized,
                        subtitle: nil,
                        badge: nil,
                        personaId: nil,
                        applyValue: $0.rawValue
                    )
                }
        case "persona":
            return personas.filter(\.inChatList)
                .filter { q.isEmpty || $0.name.lowercased().contains(q) }
                .map {
                    ChatCompletionItem(
                        id: "persona:\($0.id)",
                        title: $0.name,
                        subtitle: $0.handle.map { "@\($0)" },
                        badge: nil,
                        personaId: $0.id,
                        applyValue: $0.name
                    )
                }
        case "workflow":
            return workflows
                .filter { q.isEmpty || $0.name.lowercased().contains(q) }
                .map {
                    ChatCompletionItem(
                        id: "wf:\($0.id)",
                        title: $0.name,
                        subtitle: $0.description,
                        badge: nil,
                        personaId: nil,
                        applyValue: $0.name
                    )
                }
        case "repo":
            return mergedRepositoryNames()
                .filter { q.isEmpty || $0.name.lowercased().contains(q) || $0.url.lowercased().contains(q) }
                .map {
                    ChatCompletionItem(
                        id: "repo:\($0.url)",
                        title: $0.name,
                        subtitle: $0.url,
                        badge: nil,
                        personaId: nil,
                        applyValue: $0.name
                    )
                }
        case "thinking":
            let options: [(value: String, subtitle: String)] = [
                ("on", "Stream thinking blocks live in the transcript"),
                ("off", "Keep full reasoning in the Activity tab"),
            ]
            return options
                .filter { q.isEmpty || $0.value.contains(q) }
                .map { opt in
                    ChatCompletionItem(
                        id: "thinking:\(opt.value)",
                        title: opt.value,
                        subtitle: opt.subtitle,
                        badge: (opt.value == "on") == showLiveThinking ? "current" : nil,
                        personaId: nil,
                        applyValue: opt.value
                    )
                }
        default:
            return []
        }
    }

    func applyCompletion(_ item: ChatCompletionItem, mode: CompletionMode) {
        switch mode {
        case .mention(let trigger):
            let candidate = ChatMentionCandidate(id: item.personaId ?? item.id, name: item.applyValue)
            let updated = ChatMentionLogic.insertMention(candidate, into: editor.text, trigger: trigger)
            setDraftProgrammatically(updated.text, cursorUTF16: updated.cursorUTF16)
        case .wikiLink(let trigger):
            if let matched = wikiLinkResults.first(where: { "\($0.kind):\($0.id)" == item.applyValue }),
               let chip = ChatComposerContextLogic.chip(from: matched) {
                contextChips = ChatComposerContextLogic.addChip(chip, to: contextChips)
            }
            let stripped = ChatComposerContextLogic.stripWikiLinkTrigger(trigger, from: editor.text)
            setDraftProgrammatically(stripped.text, cursorUTF16: stripped.cursorUTF16)
        case .slashCommand:
            setDraftProgrammatically(item.applyValue)
        case .slashArg(let commandName):
            setDraftProgrammatically(ChatSlashCommandLogic.applyArgumentCompletion(commandName: commandName, argument: item.applyValue))
        }
    }

    func chipTint(for kind: ChatContextChip.Kind, p: NativePalette) -> Color {
        switch kind {
        case .recording: return Color.pink
        case .mail: return theme.swiftUIColor("pill-human-fg", fallback: .orange)
        case .calendar: return Color.blue
        case .annotation: return Color.yellow
        case .sheet: return theme.swiftUIColor("state-done", fallback: .green)
        default: return p.accent
        }
    }

    func insertAtMention(name: String) {
        let current = editor.text
        let prefix = current.isEmpty || current.hasSuffix(" ") || current.hasSuffix("\n") ? "" : " "
        setDraftProgrammatically(current + "\(prefix)@\(name) ")
    }

    // MARK: - Submission & Slash Commands

    func submit() {
        cancelDictation()
        guard canSubmit else { return }
        errorMessage = nil
        dictationSettingsURL = nil

        if let cmd = ChatSlashCommandLogic.parseCommand(editor.text) {
            handleSlashCommand(cmd)
            return
        }

        if let hashCmd = ChatPromptTemplateLogic.parseHashTrigger(editor.text),
           let expanded = expandPromptTemplate(slug: hashCmd.name, input: hashCmd.arg) {
            let body = ChatComposerContextLogic.serializeBody(expanded, chips: contextChips)
            let mode = ChatComposerSendLogic.resolveSendMode(
                isRunning: isRunning,
                preferredWhileRunning: sendModeWhileRunning,
                parsedCommand: nil
            )
            sendPayload(body: body, mode: mode)
            return
        }

        let literal = ChatSlashCommandLogic.literalBody(trimmedDraft)
        let body = ChatComposerContextLogic.serializeBody(literal, chips: contextChips)
        let mode = ChatComposerSendLogic.resolveSendMode(
            isRunning: isRunning,
            preferredWhileRunning: sendModeWhileRunning,
            parsedCommand: nil
        )
        sendPayload(body: body, mode: mode)
    }

    private func handleSlashCommand(_ cmd: ChatParsedCommand) {
        switch cmd.name {
        case "new":
            clearComposer()
            context.navigate("/chat")
        case "temp":
            clearComposer()
            if let onStartTemporaryChat {
                onStartTemporaryChat()
            } else {
                context.navigate("/chat?temporary=1")
            }
        case "stop":
            clearComposer()
            cancelTurn()
        case "memory":
            clearComposer()
            context.navigate("/memory")
        case "outline":
            clearComposer()
            onOpenOutline?()
        case "rollback":
            let turnArg = cmd.arg.trimmingCharacters(in: .whitespacesAndNewlines)
            clearComposer()
            if let onOpenRollback {
                onOpenRollback(turnArg.isEmpty ? nil : turnArg)
            } else {
                errorMessage = "Rollback is only available inside an active chat session."
            }
        case "schedule":
            let seed = cmd.arg.trimmingCharacters(in: .whitespacesAndNewlines)
            clearComposer()
            if let onOpenSchedule {
                onOpenSchedule(seed.isEmpty ? nil : seed)
            } else {
                context.navigate("/scheduled")
            }
        case "roundtable":
            let allNames = personas.map(\.name)
            let partNames = (session?.participants ?? []).map(\.name)
            switch ChatRoundtableLogic.buildPrompt(raw: cmd.arg, allPersonaNames: allNames, participantNames: partNames) {
            case .prompt(let prompt):
                sendPayload(body: prompt, mode: .send)
            case .error(let msg):
                errorMessage = msg
            }
        case "thinking":
            switch ChatSlashCommandLogic.resolveThinkingToggle(raw: cmd.arg, current: showLiveThinking) {
            case .set(let next):
                showLiveThinking = next
                clearComposer()
                context.showToast(ToastItemModel(
                    id: "chat.live-thinking",
                    title: next ? "Live thinking enabled" : "Live thinking hidden"
                ))
            case .error(let msg):
                errorMessage = msg
            }
        case "compact":
            let focus = cmd.arg.isEmpty ? nil : cmd.arg
            clearComposer()
            Task {
                if let err = await onCompact(focus) { errorMessage = err }
            }
        case "steer":
            guard !cmd.arg.isEmpty else { errorMessage = "Usage: /steer <guidance>"; return }
            sendPayload(body: cmd.arg, mode: isRunning ? .steer : .send)
        case "queue":
            guard !cmd.arg.isEmpty else { errorMessage = "Usage: /queue <message>"; return }
            sendPayload(body: cmd.arg, mode: isRunning ? .queue : .send)
        case "aside":
            guard !cmd.arg.isEmpty else { errorMessage = "Usage: /aside <question>"; return }
            sendPayload(body: cmd.arg, mode: .aside)
        case "design":
            guard !cmd.arg.isEmpty else { errorMessage = "Usage: /design <what to design>"; return }
            sendPayload(body: ChatSlashCommandLogic.designRequest(cmd.arg), mode: .send)
        case "music":
            let prompt = cmd.arg.isEmpty ? "Create a short ambient track" : cmd.arg
            clearComposer()
            Task {
                if let err = await onStartMusic(prompt) { errorMessage = err }
            }
        case "model":
            let q = cmd.arg.lowercased()
            if q == "auto" || q == "default" {
                selectedHarness = nil; selectedModel = nil; clearComposer(); return
            }
            if let match = compareOptions().first(where: { $0.model.lowercased() == q || $0.modelLabel.lowercased() == q || $0.model.lowercased().hasPrefix(q) }) {
                selectedHarness = API.Harness(rawValue: match.harness)
                selectedModel = match.model
                clearComposer()
            } else {
                errorMessage = "Unknown model “\(cmd.arg)”."
            }
        case "effort":
            let q = cmd.arg.lowercased()
            if q == "default" { selectedEffort = nil; clearComposer(); return }
            if let eff = API.ChatEffort.allKnown.first(where: { $0.rawValue == q }) {
                selectedEffort = eff; clearComposer()
            } else {
                errorMessage = "Unknown effort “\(cmd.arg)”."
            }
        case "persona":
            if let match = personas.first(where: { $0.name.lowercased() == cmd.arg.lowercased() || $0.handle?.lowercased() == cmd.arg.lowercased() }) {
                clearComposer()
                onSelectNewChatPersona(match.id)
                context.navigate("/chat")
            } else {
                errorMessage = "Unknown persona “\(cmd.arg)”."
            }
        case "repo":
            guard !cmd.arg.isEmpty else { errorMessage = "Usage: /repo <repository>"; return }
            let target = mergedRepositoryNames().first(where: { $0.name.lowercased() == cmd.arg.lowercased() })?.url ?? cmd.arg
            clearComposer()
            if chatId != nil {
                Task { if let err = await onSetRepository(target) { errorMessage = err } }
            } else {
                selectedRepoUrl = target
            }
        case "workflow":
            let parts = cmd.arg.split(maxSplits: 1, omittingEmptySubsequences: true, whereSeparator: { $0.isWhitespace })
            guard let first = parts.first else { errorMessage = "Usage: /workflow <name> [input]"; return }
            let query = String(first).lowercased()
            guard let wf = workflows.first(where: { $0.name.lowercased() == query || $0.name.lowercased().hasPrefix(query) }) else {
                errorMessage = "Unknown workflow “\(first)”."
                return
            }
            let input = parts.count > 1 ? String(parts[1]) : ""
            clearComposer()
            Task { if let err = await onStartWorkflow(wf.id, input) { errorMessage = err } }
        case "compare":
            switch ChatSlashCommandLogic.resolveCompareTarget(options: compareOptions(), raw: cmd.arg) {
            case .matched(let option, let question):
                clearComposer()
                Task { if let err = await onCompare(option, question) { errorMessage = err } }
            case .error(let msg):
                errorMessage = msg
            }
        default:
            if let expanded = expandPromptTemplate(slug: cmd.name, input: cmd.arg) {
                let body = ChatComposerContextLogic.serializeBody(expanded, chips: contextChips)
                let mode = ChatComposerSendLogic.resolveSendMode(
                    isRunning: isRunning,
                    preferredWhileRunning: sendModeWhileRunning,
                    parsedCommand: nil
                )
                sendPayload(body: body, mode: mode)
                return
            }
            sendPayload(body: ChatComposerContextLogic.serializeBody(trimmedDraft, chips: contextChips), mode: .send)
        }
    }

    private func expandPromptTemplate(slug: String, input: String) -> String? {
        let applicable = ChatPromptTemplateLogic.applicableTemplates(
            promptTemplates,
            personaId: activePersona?.id ?? session?.persona?.id,
            spaceId: session?.space?.id
        )
        guard let tpl = applicable.first(where: { $0.slug.lowercased() == slug.lowercased() }) else {
            return nil
        }
        let clipboard = NSPasteboard.general.string(forType: .string)
        let expanded = ChatPromptTemplateLogic.expand(body: tpl.body, input: input, clipboard: clipboard)
        return expanded.isEmpty ? nil : expanded
    }

    private func sendPayload(body: String, mode: ChatSendMode) {
        if let problem = ChatComposerSendLogic.textOnlyValidationError(
            mode: mode,
            hasAttachments: !attachments.isEmpty,
            hasContextChips: !contextChips.isEmpty,
            researchMode: researchMode
        ) {
            errorMessage = problem
            return
        }

        let uploadedIds = attachments.compactMap(\.uploadedId)
        let refs = ChatComposerContextLogic.toAPIContextRefs(contextChips)
        let prevDraft = editor.text
        let prevAttachments = attachments
        let prevThumbnails = attachmentThumbnails
        let prevChips = contextChips
        let research = researchMode

        isSending = true
        clearComposer()

        Task {
            let err = await onSend(ChatComposerSubmission(
                body: body,
                mode: mode,
                attachmentIds: uploadedIds,
                contextRefs: refs,
                research: research
            ))
            isSending = false
            if let err {
                setDraftProgrammatically(prevDraft)
                attachments = prevAttachments
                attachmentThumbnails = prevThumbnails
                contextChips = prevChips
                errorMessage = err
            } else {
                researchMode = false
            }
        }
    }

    func cancelTurn() {
        guard !isCancelling else { return }
        isCancelling = true
        Task {
            await onCancel()
            isCancelling = false
        }
    }

    private func clearComposer() {
        draftSaveTask?.cancel()
        draftSaveTask = nil
        setDraftProgrammatically("", cursorUTF16: 0, save: false)
        attachments = []
        attachmentThumbnails = [:]
        contextChips = []
        draftStore.clear(chatId: chatId)
    }
}

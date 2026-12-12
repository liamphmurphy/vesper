import SwiftUI
import VesperCore

// MARK: - Native Fork Conversation Sheet

struct ChatForkSheetView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let defaultTitle: String
    let hasRepo: Bool
    let message: API.ChatMessage
    /// `chatId` is an aside (thread, live aside or second opinion) and `defaultTitle` its title:
    /// the fork becomes a full chat seeded with the parent's conversation and the aside's exchange.
    let fromAside: Bool
    let onClose: () -> Void

    @State private var title: String
    @State private var branchRepo: Bool
    @State private var branchName = ""
    @State private var isSubmitting = false
    @State private var errorMessage: String?

    init(
        chatId: String,
        defaultTitle: String,
        hasRepo: Bool,
        message: API.ChatMessage,
        fromAside: Bool = false,
        onClose: @escaping () -> Void
    ) {
        self.chatId = chatId
        self.defaultTitle = defaultTitle
        self.hasRepo = hasRepo
        self.message = message
        self.fromAside = fromAside
        self.onClose = onClose
        if fromAside {
            _title = State(initialValue: CompanionChatActionsLogic.asideForkDefaultTitle(asideTitle: defaultTitle))
        } else {
            _title = State(initialValue: defaultTitle.isEmpty ? "Forked chat" : "Fork of \(defaultTitle)")
        }
        _branchRepo = State(initialValue: hasRepo && (message.gitCommitSha != nil || message.gitBranch != nil))
    }

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 8) {
                Image(systemName: "arrow.triangle.branch")
                    .foregroundStyle(p.accent)
                Text(fromAside ? "Fork into a new chat" : "Fork conversation from here")
                    .font(.headline)
            }

            Text(fromAside
                ? "Starts a new chat with full tools, seeded with the conversation up to this aside and the aside\u{2019}s exchange."
                : "Starts a new independent conversation seeded with every message up to this point.")
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.secondaryText)

            VStack(alignment: .leading, spacing: 4) {
                Text("Title")
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                TextField("Forked chat", text: $title)
                    .textFieldStyle(.roundedBorder)
            }

            if hasRepo {
                VStack(alignment: .leading, spacing: 8) {
                    Toggle(fromAside ? "Branch repository from before the aside" : "Branch repository from this turn", isOn: $branchRepo)
                    if branchRepo {
                        TextField("Branch name (optional, e.g. feat/fork-alt)", text: $branchName)
                            .textFieldStyle(.roundedBorder)
                    }
                }
                .padding(10)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Spacer()
                Button("Cancel") { onClose() }
                    .buttonStyle(.vesper())
                    .disabled(isSubmitting)
                Button(isSubmitting ? "Forking…" : "Fork chat") { submit() }
                    .buttonStyle(.vesper(.primary))
                    .disabled(isSubmitting)
            }
        }
        .padding(20)
        .frame(width: 420)
    }

    private func submit() {
        guard !isSubmitting else { return }
        isSubmitting = true
        errorMessage = nil
        let trimmedTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedBranch = branchName.trimmingCharacters(in: .whitespacesAndNewlines)
        Task {
            do {
                let created = try await context.store.mutate(
                    API.forkChat(id: chatId, body: API.ForkChatRequest(
                        branchName: hasRepo && branchRepo && !trimmedBranch.isEmpty ? trimmedBranch : nil,
                        branchRepo: hasRepo ? branchRepo : nil,
                        messageId: message.id,
                        title: trimmedTitle.isEmpty ? nil : trimmedTitle
                    )),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                onClose()
                context.navigate("/chat/\(created.id)")
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                isSubmitting = false
            }
        }
    }
}

// MARK: - Save Reply to Knowledge Sheet

struct ChatSaveWikiSheetView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let chatTitle: String
    let bodyMd: String
    let onClose: () -> Void

    @State private var path: String
    @State private var isSubmitting = false
    @State private var errorMessage: String?

    init(chatId: String, chatTitle: String, bodyMd: String, onClose: @escaping () -> Void) {
        self.chatId = chatId
        self.chatTitle = chatTitle
        self.bodyMd = bodyMd
        self.onClose = onClose
        let slug = chatTitle
            .lowercased()
            .replacingOccurrences(of: #"[^a-z0-9]+"#, with: "-", options: .regularExpression)
            .trimmingCharacters(in: CharacterSet(charactersIn: "-"))
        _path = State(initialValue: "notes/\(slug.isEmpty ? "chat-note" : slug)")
    }

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Image(systemName: "book")
                    .foregroundStyle(p.accent)
                Text("Save to Knowledge")
                    .font(.headline)
            }

            VStack(alignment: .leading, spacing: 4) {
                Text("Page path")
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                TextField("notes/my-page", text: $path)
                    .textFieldStyle(.roundedBorder)
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Spacer()
                Button("Cancel") { onClose() }
                    .buttonStyle(.vesper())
                    .disabled(isSubmitting)
                Button(isSubmitting ? "Saving…" : "Save page") { submit() }
                    .buttonStyle(.vesper(.primary))
                    .disabled(isSubmitting || path.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 400)
    }

    private func submit() {
        let trimmed = path.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !isSubmitting, !trimmed.isEmpty else { return }
        isSubmitting = true
        errorMessage = nil
        let label = chatTitle.isEmpty ? "chat" : chatTitle
        let fullMd = "\(bodyMd)\n\n---\nFrom [\(label)](/chat/\(chatId))"
        Task {
            do {
                let saved = try await context.store.mutate(
                    API.createWikiPage(body: API.NewWikiPage(
                        bodyMd: fullMd,
                        path: trimmed
                    )),
                    invalidating: QueryInvalidation(resources: ["wiki"])
                )
                onClose()
                context.showToast(ToastItemModel(id: "chat.save.wiki", title: "Saved to Knowledge", tone: .success))
                if let savedPath = saved.path, !savedPath.isEmpty {
                    context.navigate("/wiki/\(savedPath)")
                }
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                isSubmitting = false
            }
        }
    }
}

// MARK: - Save User Message as Prompt Template Sheet

struct ChatSaveTemplateSheetView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let initialBody: String
    let activePersonaId: String?
    let activePersonaName: String?
    let activeSpaceId: String?
    let activeSpaceName: String?
    let onClose: () -> Void

    @State private var slug: String
    @State private var title: String
    @State private var description = ""
    @State private var bodyText: String
    @State private var scopePersona: Bool = false
    @State private var scopeSpace: Bool = false
    @State private var isSubmitting = false
    @State private var errorMessage: String?

    init(
        initialBody: String,
        activePersonaId: String?,
        activePersonaName: String?,
        activeSpaceId: String?,
        activeSpaceName: String?,
        onClose: @escaping () -> Void
    ) {
        self.initialBody = initialBody
        self.activePersonaId = activePersonaId
        self.activePersonaName = activePersonaName
        self.activeSpaceId = activeSpaceId
        self.activeSpaceName = activeSpaceName
        self.onClose = onClose
        let suggested = ChatPromptTemplateLogic.suggestFromMessage(initialBody)
        _slug = State(initialValue: suggested.slug)
        _title = State(initialValue: suggested.title)
        _bodyText = State(initialValue: initialBody)
    }

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Image(systemName: "text.badge.star")
                    .foregroundStyle(p.accent)
                Text("Save as Prompt Template")
                    .font(.headline)
            }

            HStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Slash command")
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                    HStack(spacing: 4) {
                        Text("/").font(.body.monospaced()).foregroundStyle(p.secondaryText)
                        TextField("my-template", text: $slug)
                            .textFieldStyle(.roundedBorder)
                            .font(.body.monospaced())
                    }
                }
                VStack(alignment: .leading, spacing: 4) {
                    Text("Title")
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                    TextField("Template title", text: $title)
                        .textFieldStyle(.roundedBorder)
                }
            }

            TextField("Short hint (optional)", text: $description)
                .textFieldStyle(.roundedBorder)

            if activePersonaId != nil || activeSpaceId != nil {
                HStack(spacing: 14) {
                    if let name = activePersonaName, activePersonaId != nil {
                        Toggle("Only for \(name)", isOn: $scopePersona)
                            .toggleStyle(.checkbox)
                    }
                    if let sName = activeSpaceName, activeSpaceId != nil {
                        Toggle("Only in \(sName)", isOn: $scopeSpace)
                            .toggleStyle(.checkbox)
                    }
                }
                .font(.system(size: theme.pointSize(.small)))
            }

            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text("Prompt body")
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                    Spacer()
                    Button("+ {{input}}") { bodyText += " {{input}}" }
                        .buttonStyle(.bordered)
                        .controlSize(.mini)
                    Button("+ {{clipboard}}") { bodyText += " {{clipboard}}" }
                        .buttonStyle(.bordered)
                        .controlSize(.mini)
                }
                TextEditor(text: $bodyText)
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .frame(minHeight: 110)
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Spacer()
                Button("Cancel") { onClose() }
                    .buttonStyle(.vesper())
                    .disabled(isSubmitting)
                Button(isSubmitting ? "Saving…" : "Save template") { submit() }
                    .buttonStyle(.vesper(.primary))
                    .disabled(
                        isSubmitting
                            || ChatPromptTemplateLogic.normalizeSlug(slug).isEmpty
                            || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                            || bodyText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    )
            }
        }
        .padding(20)
        .frame(width: 460)
    }

    private func submit() {
        let normSlug = ChatPromptTemplateLogic.normalizeSlug(slug)
        let cleanTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanDesc = description.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanBody = bodyText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !isSubmitting, !normSlug.isEmpty, !cleanTitle.isEmpty, !cleanBody.isEmpty else { return }
        isSubmitting = true
        errorMessage = nil
        Task {
            do {
                _ = try await context.store.mutate(
                    API.createPromptTemplate(
                        body: API.NewPromptTemplate(
                            body: cleanBody,
                            description: cleanDesc.isEmpty ? nil : cleanDesc,
                            personaId: scopePersona ? activePersonaId.map { .value($0) } : nil,
                            slug: normSlug,
                            spaceId: scopeSpace ? activeSpaceId.map { .value($0) } : nil,
                            title: cleanTitle
                        )
                    ),
                    invalidating: QueryInvalidation(resources: ["prompt-templates"])
                )
                onClose()
                context.showToast(ToastItemModel(id: "chat.template.saved", title: "Saved /\(normSlug) template", tone: .success))
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                isSubmitting = false
            }
        }
    }
}

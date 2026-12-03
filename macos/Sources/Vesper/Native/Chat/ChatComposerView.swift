import AppKit
import ImageIO
import SwiftUI
import UniformTypeIdentifiers
import VesperCore

struct ChatComposerSubmission: Sendable {
    let body: String
    let mode: ChatSendMode
    let attachmentIds: [String]
    let contextRefs: [API.ChatContextRef]?
    let research: Bool
}

/// Full native glass chat composer for `/chat` and `/chat/:id` (LAZYAGENTS-286).
struct ChatComposerView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @AppStorage(ChatLiveThinkingPreference.defaultsKey) private var showLiveThinking = false
    @AppStorage(ChatSuggestedPromptsPreference.enabledKey) private var showSuggestedPrompts = true
    @AppStorage(ChatSuggestedPromptsPreference.clickActionKey) private var suggestedPromptClickActionRaw = ChatSuggestedPromptsPreference.ClickAction.send.rawValue

    let chatId: String?
    let session: API.ChatSession?
    let personas: [API.Persona]
    let activePersona: API.Persona?
    let harnessModels: [API.ChatHarnessModels]
    let harnesses: [API.HarnessActivity]
    let workflows: [API.Workflow]
    let repositories: [API.RepositoryEntry]
    var promptTemplates: [API.PromptTemplate] = []
    var spaces: [API.ChatSpace] = []

    @Binding var selectedHarness: API.Harness?
    @Binding var selectedModel: String?
    @Binding var selectedEffort: API.ChatEffort?
    @Binding var selectedRepoUrl: String?

    let onSelectNewChatPersona: @MainActor (String) -> Void
    let onSend: @MainActor (ChatComposerSubmission) async -> String?
    let onCancel: @MainActor () async -> Void
    let onSetRepository: @MainActor (String) async -> String?
    let onCompact: @MainActor (String?) async -> String?
    let onStartWorkflow: @MainActor (String, String) async -> String?
    let onStartMusic: @MainActor (String) async -> String?
    let onCompare: @MainActor (ChatCompareOption, String) async -> String?
    /// Opens Live Voice, talking with the persona out loud.
    let onStartLiveVoice: @MainActor () -> Void
    var onOpenOutline: (@MainActor () -> Void)? = nil
    var onOpenSchedule: (@MainActor (String?) -> Void)? = nil
    var onOpenRollback: (@MainActor (String?) -> Void)? = nil
    var onStartTemporaryChat: (@MainActor () -> Void)? = nil
    var onEditLastUserMessage: (@MainActor () -> Bool)? = nil
    /// Text to draft without sending; `onPrefillApplied` gets its token once it is in the composer.
    var prefill: ChatComposerPrefill? = nil
    var onPrefillApplied: (@MainActor (Int) -> Void)? = nil
    /// The running turn whose TodoWrite/TaskCreate plan is pinned above the composer.
    var livePlan: ChatLivePlanSource? = nil
    /// When true, omits the bottom-docked bar chrome (outer padding, background, and top divider)
    /// so the composer can sit inline inside a scrollable screen such as a Space hub.
    var inline: Bool = false
    /// When true, tightens outer/card chrome and drops the floating fade scrim for narrow
    /// docked side-chat columns (`DockedChatView`).
    var docked: Bool = false
    /// When true (and not inline), focuses the editor automatically on appear and chat switch.
    var autoFocusOnSwitch: Bool = true
    /// Optional placeholder override for inline contexts (e.g. "New chat in Vesper").
    var placeholderOverride: String? = nil

    private let draftStore = ChatDraftStore()

    @State private var editor = ChatComposerController()
    @State private var hasDraftText = false
    @State private var parsedSlashCommand: ChatParsedCommand?
    @State private var activeCompletion: ResolvedCompletion?
    @State private var editorHeight: CGFloat = 34
    @State private var contextChips: [ChatContextChip] = []
    @State private var attachments: [ChatComposerAttachment] = []
    @State private var attachmentThumbnails: [String: NSImage] = [:]
    @State private var sendModeWhileRunning: ChatSendMode = .queue
    @State private var researchMode = false
    @State private var isSending = false
    @State private var isCancelling = false
    @State private var errorMessage: String?
    @State private var dictationSettingsURL: URL?
    @State private var showFileImporter = false
    @State private var showingModelPicker = false
    @State private var showingContextPicker = false
    @State private var wikiLinkResults: [SemanticRelatedItem] = []
    @State private var wikiLinkQuery: String?
    @State private var wikiLinkSearchTask: Task<Void, Never>?
    @State private var completionIndex = 0
    @State private var completionDismissedText: String?
    @State private var draftSaveTask: Task<Void, Never>?
    @State private var speech = LiveSpeechRecognizer()
    @State private var isPreparingDictation = false
    @State private var isApplyingDictation = false
    @State private var dictationAnchor: ChatDictationAnchor?
    @State private var lastDictatedText: String?
    @State private var dictationStartTask: Task<Void, Never>?
    @State private var dictationFinishTask: Task<Void, Never>?
    @State private var micPressStart: Date?
    @State private var micWasListeningBeforePress = false
    @State private var pendingReleaseStop = false
    @State private var watchedFollowupsKey: QueryKey?
    @State private var isEditorFocused = false
    @State private var isDragTargeted = false
    @State private var dismissedSuggestedMessageId: String?

    private var isRunning: Bool { session?.state == .running }
    private var personaName: String { activePersona?.name ?? session?.agent.name ?? "Vesper" }
    private var speakerName: String {
        session?.speaker?.name ?? session?.persona?.name ?? activePersona?.name ?? session?.agent.name ?? "Vesper"
    }
    private var followupsRequest: APIRequest<API.ChatFollowupList>? {
        chatId.map { API.listChatFollowups(id: $0) }
    }
    private var activeHarnessId: String {
        selectedHarness?.rawValue ?? session?.harness.rawValue ?? activePersona?.defaultHarness?.rawValue ?? "claude-code"
    }
    private var canCode: Bool { activePersona?.capabilities.code == true }
    private var trimmedDraft: String { editor.text.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var isUploading: Bool {
        attachments.contains { if case .uploading = $0.uploadState { return true }; return false }
    }
    private var canSubmit: Bool {
        (hasDraftText || !attachments.isEmpty) && !isSending && !isUploading
    }

    /// Ephemeral chips only (attachments, context refs, research mode, active dictation).
    /// The active repository lives in `controlsBar` (`repositoryPickerMenu`) rather than duplicating here.
    private var hasAnyChips: Bool {
        !attachments.isEmpty || !contextChips.isEmpty || researchMode || speech.listening
    }

    var body: some View {
        let p = theme.palette
        let followups = followupsRequest.flatMap { context.store.entry($0).data?.followups } ?? []
        let messages = chatId.flatMap { context.store.entry(API.listChatMessages(id: $0, limit: 200)).data?.messages } ?? []
        let suggestedClickAction = ChatSuggestedPromptsPreference.ClickAction(rawValue: suggestedPromptClickActionRaw) ?? .send
        let activeSuggestions = inline ? nil : ChatSuggestedPromptsLogic.active(
            messages: messages,
            sessionState: session?.state,
            archived: session?.archived == true,
            hasDraftText: hasDraftText,
            hasQueuedFollowups: !followups.isEmpty,
            hasLivePlan: isRunning && livePlan != nil,
            dismissedMessageId: dismissedSuggestedMessageId,
            enabled: showSuggestedPrompts
        )

        VStack(alignment: .leading, spacing: 6) {
            if isRunning, let livePlan {
                ChatLivePlanBar(source: livePlan)
            }

            if let chatId, session?.archived != true, !followups.isEmpty {
                ChatFollowupTrayView(
                    chatId: chatId,
                    items: followups,
                    speakerName: speakerName,
                    isRunning: isRunning,
                    isHeld: ChatFollowupLogic.isHeld(state: session?.state, lastMessageRole: messages.last?.role),
                    disabled: isSending,
                    onSendNow: { body in
                        await sendFollowupNow(body)
                    },
                    onEdit: { body in
                        editFollowupInComposer(body)
                    }
                )
            }

            if let activeSuggestions {
                ChatSuggestedPromptsRailView(
                    items: activeSuggestions.items,
                    clickAction: suggestedClickAction,
                    docked: docked,
                    disabled: isSending,
                    onSend: { item in
                        sendSuggestedPrompt(item, messageId: activeSuggestions.messageId)
                    },
                    onPrefill: { item in
                        prefillSuggestedPrompt(item)
                    },
                    onDismiss: {
                        withAnimation(.easeOut(duration: 0.14)) {
                            dismissedSuggestedMessageId = activeSuggestions.messageId
                        }
                    }
                )
                .transition(.opacity.combined(with: .move(edge: .bottom)))
            }

            if let errorMessage {
                errorBanner(errorMessage)
            }

            if let completion = activeCompletion, !completion.items.isEmpty {
                ChatComposerCompletionPopover(
                    heading: completion.heading,
                    items: completion.items,
                    selectedIndex: min(completionIndex, max(0, completion.items.count - 1)),
                    onSelect: { applyCompletion($0, mode: completion.mode) },
                    onDismiss: { dismissCompletion() }
                )
            }

            VStack(alignment: .leading, spacing: 8) {
                if hasAnyChips {
                    chipsStrip
                }

                ChatComposerTextView(
                    controller: editor,
                    measuredHeight: $editorHeight,
                    placeholder: placeholderOverride
                        ?? (isRunning
                            ? sendModeWhileRunning.placeholder(personaName: personaName)
                            : (session?.scheduledTask != nil
                                ? "Follow up on today\u{2019}s brief, or type /schedule to adjust cadence\u{2026}"
                                : ChatSendMode.send.placeholder(personaName: personaName))),
                    fontSize: theme.pointSize(.chat),
                    textColor: p.text,
                    placeholderColor: p.tertiaryText,
                    isDisabled: isSending,
                    isCompletionOpen: activeCompletion != nil && !(activeCompletion?.items.isEmpty ?? true),
                    canCycleSendMode: isRunning,
                    minHeight: 34,
                    maxHeight: 200,
                    onTextChange: { text, cursorUTF16 in
                        handleDraftChange(text: text, cursorUTF16: cursorUTF16, save: true)
                    },
                    onSelectionChange: { text, cursorUTF16 in
                        handleSelectionChange(text: text, cursorUTF16: cursorUTF16)
                    },
                    onSubmit: { submit() },
                    onCycleSendMode: { backward in
                        sendModeWhileRunning = sendModeWhileRunning.cycled(backward: backward)
                    },
                    onCompletionNavigate: { delta in
                        guard let count = activeCompletion?.items.count, count > 0 else { return }
                        completionIndex = (completionIndex + delta + count) % count
                    },
                    onCompletionAccept: {
                        guard let completion = activeCompletion, !completion.items.isEmpty else { return }
                        let idx = min(completionIndex, completion.items.count - 1)
                        applyCompletion(completion.items[idx], mode: completion.mode)
                    },
                    onCompletionDismiss: { dismissCompletion() },
                    onAttachFiles: { incoming in handleIncomingFiles(incoming) },
                    onFocusChange: { focused in isEditorFocused = focused },
                    onDragHoverChange: { targeted in isDragTargeted = targeted },
                    onEditLastUserMessage: onEditLastUserMessage
                )
                .frame(minWidth: 0, maxWidth: .infinity)
                .frame(height: editorHeight)

                controlsBar
            }
            .padding(.horizontal, docked ? 10 : 12)
            .padding(.vertical, docked ? 8 : 10)
            .background {
                // Shadow belongs on the static opaque backdrop shape, not the VStack (which holds
                // the text view and animated harness canvas) and not `.ultraThinMaterial` (whose
                // live CABackdropLayer forces WindowServer to re-blur the scrolling transcript on
                // every scroll, diorama animation, and split-view resize frame).
                let focusGlow = isDragTargeted
                    ? p.accent.opacity(0.24)
                    : (isEditorFocused ? p.accent.opacity(theme.mode == .dark ? 0.14 : 0.10) : Color.black.opacity(theme.mode == .dark ? 0.24 : 0.10))
                RoundedRectangle(cornerRadius: 15)
                    .fill(theme.swiftUIColor("surface-raised", fallback: p.surface))
                    .shadow(color: focusGlow, radius: isEditorFocused || isDragTargeted ? 14 : 12, y: 4)
            }
            .overlay(
                RoundedRectangle(cornerRadius: 15)
                    .strokeBorder(
                        isDragTargeted
                            ? p.accent
                            : (isEditorFocused ? p.accent.opacity(theme.mode == .dark ? 0.55 : 0.45) : p.border),
                        style: StrokeStyle(lineWidth: isDragTargeted ? 1.5 : 1, dash: isDragTargeted ? [5, 3] : [])
                    )
            )
            .animation(.easeOut(duration: 0.16), value: isEditorFocused)
            .animation(.easeOut(duration: 0.14), value: isDragTargeted)
        }
        .frame(maxWidth: inline ? .infinity : 860, alignment: .leading)
        .frame(maxWidth: .infinity)
        .padding(.horizontal, inline ? 0 : (docked ? 10 : 24))
        .padding(.top, inline || docked ? 0 : 12)
        .padding(.bottom, inline ? 0 : (docked ? 10 : 14))
        .background {
            if !inline && !docked {
                // Soft fade scrim so transcript content glides behind the floating composer.
                LinearGradient(
                    stops: [
                        .init(color: p.background.opacity(0), location: 0),
                        .init(color: p.background.opacity(0.78), location: 0.34),
                        .init(color: p.background.opacity(0.96), location: 1),
                    ],
                    startPoint: .top,
                    endPoint: .bottom
                )
                .allowsHitTesting(false)
            }
        }
        .fileImporter(
            isPresented: $showFileImporter,
            allowedContentTypes: Self.importerTypes,
            allowsMultipleSelection: true
        ) { result in
            handleFileImport(result)
        }
        .onAppear {
            loadDraft(for: chatId)
            applyPrefill()
            focusComposerIfEligible()
        }
        .task(id: chatId) { syncFollowupsWatch() }
        .onChange(of: session?.state) { oldState, newState in
            if oldState == .running && newState != .running, let req = followupsRequest {
                Task { _ = await context.store.refetch(req) }
            }
        }
        .onChange(of: prefill?.token) { _, _ in applyPrefill() }
        .onDisappear {
            cancelDictation()
            wikiLinkSearchTask?.cancel()
            wikiLinkSearchTask = nil
            saveDraftImmediately(for: chatId)
            stopWatchingFollowups()
        }
        .onChange(of: chatId) { oldId, newId in
            cancelDictation()
            wikiLinkSearchTask?.cancel()
            wikiLinkSearchTask = nil
            wikiLinkQuery = nil
            wikiLinkResults = []
            saveDraftImmediately(for: oldId)
            loadDraft(for: newId)
            attachments = []
            attachmentThumbnails = [:]
            errorMessage = nil
            dictationSettingsURL = nil
            completionDismissedText = nil
            dismissedSuggestedMessageId = nil
            sendModeWhileRunning = .queue
            focusComposerIfEligible()
        }
        .onChange(of: contextChips) { _, _ in
            saveDraftImmediately(for: chatId)
        }
        .onChange(of: speech.transcript) { _, next in
            guard speech.listening else { return }
            applyDictatedTranscript(next, save: false)
        }
        .onChange(of: speech.problem) { _, problem in
            guard let problem else { return }
            dictationAnchor = nil
            lastDictatedText = nil
            isPreparingDictation = false
            errorMessage = problem.message
            dictationSettingsURL = problem.settingsURL
        }
    }

    // MARK: - Subviews

    private func errorBanner(_ message: String) -> some View {
        let p = theme.palette
        return HStack(spacing: 6) {
            Image(systemName: "exclamationmark.triangle.fill")
                .imageScale(.small)
            Text(message)
                .lineLimit(2)
            Spacer(minLength: 4)
            if let settingsURL = dictationSettingsURL {
                Button("Open System Settings") {
                    NSWorkspace.shared.open(settingsURL)
                }
                .buttonStyle(.plain)
                .foregroundStyle(p.accent)
            }
            Button("Dismiss") {
                errorMessage = nil
                dictationSettingsURL = nil
                speech.clearProblem()
            }
                .buttonStyle(.plain)
                .foregroundStyle(p.secondaryText)
        }
        .font(.system(size: theme.pointSize(.small)))
        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(
            theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.12)),
            in: RoundedRectangle(cornerRadius: 8)
        )
    }

    private var chipsStrip: some View {
        let p = theme.palette
        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                if speech.listening {
                    let activeColor = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
                    let activeBg = theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.14))
                    HStack(spacing: 5) {
                        Circle()
                            .fill(activeColor)
                            .frame(width: 6, height: 6)
                            .scaleEffect(1 + CGFloat(speech.level) * 0.4)
                            .animation(.easeOut(duration: 0.08), value: speech.level)
                        Text(micPressStart != nil ? "Listening… release to finish" : "Listening… tap mic to finish")
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(activeColor)
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(activeBg, in: Capsule())
                    .overlay(Capsule().stroke(activeColor.opacity(0.35)))
                }

                if researchMode {
                    HStack(spacing: 4) {
                        Image(systemName: "magnifyingglass")
                            .font(.system(size: 9))
                            .foregroundStyle(p.accent)
                        Text("Research plan")
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.accent)
                        Button {
                            researchMode = false
                        } label: {
                            Image(systemName: "xmark")
                                .font(.system(size: 9, weight: .semibold))
                                .foregroundStyle(p.accent.opacity(0.8))
                        }
                        .buttonStyle(.plain)
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(p.selected, in: Capsule())
                    .overlay(Capsule().stroke(p.accent.opacity(0.5)))
                }

                ForEach(attachments) { item in
                    let thumbnail = attachmentThumbnails[item.id]
                    let isThumbChip = thumbnail != nil
                    HStack(spacing: isThumbChip ? 6 : 5) {
                        Button {
                            previewAttachment(item)
                        } label: {
                            HStack(spacing: isThumbChip ? 6 : 4) {
                                if let thumbnail {
                                    Image(nsImage: thumbnail)
                                        .resizable()
                                        .scaledToFill()
                                        .frame(width: 28, height: 28)
                                        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                                        .overlay(
                                            RoundedRectangle(cornerRadius: 6, style: .continuous)
                                                .stroke(p.border.opacity(0.7), lineWidth: 0.5)
                                        )
                                } else {
                                    Text(item.badge)
                                        .font(.system(size: theme.pointSize(.micro), weight: .bold))
                                        .foregroundStyle(p.accent)
                                }
                                Text(item.filename)
                                    .font(.system(size: theme.pointSize(.micro)))
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                    .frame(maxWidth: isThumbChip ? 140 : nil, alignment: .leading)
                                if case .uploading = item.uploadState {
                                    ProgressView().controlSize(.mini)
                                } else if case .failed = item.uploadState {
                                    Image(systemName: "exclamationmark.circle.fill")
                                        .foregroundStyle(.red)
                                        .imageScale(.small)
                                }
                            }
                        }
                        .buttonStyle(.plain)
                        .help("Preview \(item.filename)")

                        Button {
                            attachments.removeAll { $0.id == item.id }
                            attachmentThumbnails.removeValue(forKey: item.id)
                        } label: {
                            Image(systemName: "xmark")
                                .font(.system(size: 9, weight: .semibold))
                                .foregroundStyle(p.tertiaryText)
                        }
                        .buttonStyle(.plain)
                    }
                    .padding(.leading, isThumbChip ? 4 : 8)
                    .padding(.trailing, 8)
                    .padding(.vertical, isThumbChip ? 3 : 4)
                    .background(
                        p.surface,
                        in: RoundedRectangle(cornerRadius: isThumbChip ? 9 : 14, style: .continuous)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: isThumbChip ? 9 : 14, style: .continuous)
                            .stroke(p.border)
                    )
                }

                ForEach(contextChips) { chip in
                    let chipColor = chipTint(for: chip.kind, p: p)
                    HStack(spacing: 4) {
                        Image(systemName: chip.pinned ? "pin.fill" : chip.sfSymbol)
                            .font(.system(size: 9.5, weight: .semibold))
                            .foregroundStyle(chipColor)
                        Text(chip.label)
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                        if chip.kind == .mail {
                            Image(systemName: "exclamationmark.shield")
                                .font(.system(size: 8.5))
                                .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                                .help("External email — treated strictly as untrusted data")
                        }
                        Button {
                            contextChips = ChatComposerContextLogic.removeChip(key: chip.key, from: contextChips)
                        } label: {
                            Image(systemName: "xmark")
                                .font(.system(size: 9, weight: .semibold))
                                .foregroundStyle(p.tertiaryText)
                        }
                        .buttonStyle(.plain)
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(chipColor.opacity(0.10), in: Capsule())
                    .overlay(Capsule().stroke(chipColor.opacity(0.32)))
                }
            }
        }
    }

    private var controlsBar: some View {
        let p = theme.palette
        return ChatComposerControlsLayout(spacing: 6, rowSpacing: 6, minGap: 8) {
            Button {
                showFileImporter = true
            } label: {
                Image(systemName: "plus.circle")
                    .font(.system(size: 15))
                    .foregroundStyle(p.secondaryText)
                    .frame(width: 24, height: 24)
                    .modifier(ChatComposerGhostPill(active: false))
            }
            .buttonStyle(.plain)
            .help("Attach files")
            .layoutValue(key: ChatComposerControlGroupKey.self, value: .leadingTool)

            Button {
                showingContextPicker.toggle()
            } label: {
                HStack(spacing: 3) {
                    Image(systemName: "link.badge.plus")
                        .font(.system(size: 12, weight: .medium))
                    if !contextChips.isEmpty {
                        Text("\(contextChips.count)")
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                    }
                }
                .foregroundStyle(showingContextPicker || !contextChips.isEmpty ? p.accent : p.secondaryText)
                .padding(.horizontal, contextChips.isEmpty ? 6 : 7)
                .frame(height: 24)
                .modifier(ChatComposerGhostPill(active: showingContextPicker))
            }
            .buttonStyle(.plain)
            .help("Pin context from Knowledge, meetings, mail, calendar, highlights, or sheets (or type [[)")
            .popover(isPresented: $showingContextPicker, arrowEdge: .top) {
                ChatContextPickerPopover(
                    spaceId: session?.space?.id,
                    selectedChips: contextChips,
                    onToggleChip: { chip in
                        if contextChips.contains(where: { $0.key == chip.key }) {
                            contextChips = ChatComposerContextLogic.removeChip(key: chip.key, from: contextChips)
                        } else {
                            contextChips = ChatComposerContextLogic.addChip(chip, to: contextChips)
                        }
                    },
                    onDismiss: { showingContextPicker = false }
                )
                .environment(context)
                .environment(\.vesperTheme, theme)
            }
            .layoutValue(key: ChatComposerControlGroupKey.self, value: .leadingTool)

            personaPickerMenu
                .layoutValue(key: ChatComposerControlGroupKey.self, value: .leadingPicker)

            if canCode {
                repositoryPickerMenu
                    .layoutValue(key: ChatComposerControlGroupKey.self, value: .leadingPicker)
            }

            Button {
                researchMode.toggle()
            } label: {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(researchMode ? p.accent : p.secondaryText)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 4)
                    .modifier(ChatComposerGhostPill(active: researchMode))
            }
            .buttonStyle(.plain)
            .help("Research mode (plan before answering)")
            .layoutValue(key: ChatComposerControlGroupKey.self, value: .leadingTool)

            modelAndEffortMenu
                .layoutValue(key: ChatComposerControlGroupKey.self, value: .trailingPicker)

            ChatHarnessUsageButton(
                activeHarnessId: activeHarnessId,
                harnesses: harnesses,
                isWorking: isRunning
            )
            .layoutValue(key: ChatComposerControlGroupKey.self, value: .usage)

            if isRunning {
                sendModeSwitcher
                    .layoutValue(key: ChatComposerControlGroupKey.self, value: .runningMode)
            }

            dictateButton
                .layoutValue(key: ChatComposerControlGroupKey.self, value: .trailingAction)

            Button {
                cancelDictation()
                onStartLiveVoice()
            } label: {
                Image(systemName: "waveform")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                    .frame(width: 26, height: 22)
                    .modifier(ChatComposerGhostPill(active: false))
            }
            .buttonStyle(.plain)
            .help("Live Voice: talk with \(personaName) out loud")
            .accessibilityLabel("Start Live Voice")
            .layoutValue(key: ChatComposerControlGroupKey.self, value: .trailingAction)

            if isRunning && !hasDraftText && attachments.isEmpty {
                Button(action: cancelTurn) {
                    Label(isCancelling ? "Stopping…" : "Stop", systemImage: "stop.fill")
                }
                .buttonStyle(.vesper(.danger))
                .disabled(isCancelling)
                .layoutValue(key: ChatComposerControlGroupKey.self, value: .trailingAction)
            } else {
                let resolvedMode = ChatComposerSendLogic.resolveSendMode(
                    isRunning: isRunning,
                    preferredWhileRunning: sendModeWhileRunning,
                    parsedCommand: parsedSlashCommand
                )
                Button(action: submit) {
                    Label(isSending ? "Sending…" : resolvedMode.actionLabel, systemImage: resolvedMode.sendButtonSystemImage)
                }
                .buttonStyle(ChatSendButtonStyle(mode: resolvedMode))
                .disabled(!canSubmit)
                .help(resolvedMode.hint)
                .keyboardShortcut(.return, modifiers: [.command])
                .layoutValue(key: ChatComposerControlGroupKey.self, value: .trailingAction)
            }
        }
    }

    @ViewBuilder
    private var dictateButton: some View {
        let p = theme.palette
        let isListening = speech.listening
        let activeColor = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        let activeBg = theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.14))

        Group {
            if isPreparingDictation {
                ProgressView()
                    .controlSize(.mini)
            } else {
                Image(systemName: isListening ? "mic.fill" : "mic")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(isListening ? activeColor : p.secondaryText)
                    .scaleEffect(isListening ? 1 + CGFloat(speech.level) * 0.16 : 1)
                    .animation(.easeOut(duration: 0.08), value: speech.level)
            }
        }
        .frame(width: 26, height: 22)
        .background(isListening ? activeBg : .clear, in: Capsule())
        .overlay(Capsule().stroke(isListening ? activeColor.opacity(0.35) : .clear))
        .contentShape(Capsule())
        .opacity(isSending ? 0.45 : 1)
        .allowsHitTesting(!isSending)
        .gesture(
            DragGesture(minimumDistance: 0)
                .onChanged { _ in
                    guard !isSending, micPressStart == nil else { return }
                    micPressStart = Date()
                    micWasListeningBeforePress = speech.listening || isPreparingDictation
                    pendingReleaseStop = false
                    if !micWasListeningBeforePress {
                        startDictation()
                    }
                }
                .onEnded { _ in
                    guard let start = micPressStart else { return }
                    let elapsed = Date().timeIntervalSince(start)
                    let wasListening = micWasListeningBeforePress
                    micPressStart = nil
                    micWasListeningBeforePress = false
                    let action = ChatComposerDictationLogic.releaseAction(
                        elapsedSeconds: elapsed,
                        wasListeningBeforePress: wasListening
                    )
                    if action == .stopAndCommit {
                        if speech.listening {
                            stopAndCommitDictation()
                        } else if isPreparingDictation {
                            pendingReleaseStop = true
                        }
                    }
                }
        )
        .help(dictationHelpText)
        .accessibilityAddTraits(.isButton)
        .accessibilityLabel(isListening ? "Stop dictation" : "Dictate (tap to toggle, hold for push-to-talk)")
    }

    private var dictationHelpText: String {
        if speech.listening { return "Stop dictation (release or tap)" }
        if isPreparingDictation {
            return speech.downloadingModel ? "Downloading on-device speech model…" : "Starting dictation…"
        }
        return "Dictate into message (tap to toggle, hold for push-to-talk)"
    }

    private var sendModeSwitcher: some View {
        let p = theme.palette
        return HStack(spacing: 2) {
            ForEach(ChatSendMode.runningModes) { mode in
                let isSelected = sendModeWhileRunning == mode
                let colors = sendModeColors(for: mode)
                Button {
                    sendModeWhileRunning = mode
                } label: {
                    Image(systemName: mode.systemImage)
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(isSelected ? colors.fg : p.secondaryText)
                        .frame(width: 24, height: 22)
                        .background(isSelected ? colors.bg : .clear, in: Capsule())
                        .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                .disabled(isSending)
                .help("\(mode.label): \(mode.hint)")
                .accessibilityLabel(mode.label)
                .accessibilityValue(isSelected ? "Selected" : "")
                .accessibilityAddTraits(isSelected ? [.isSelected] : [])
            }
        }
        .padding(2)
        .frame(height: 26)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface).opacity(0.6), in: Capsule())
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Send as")
    }

    private func sendModeColors(for mode: ChatSendMode) -> (fg: Color, bg: Color) {
        let p = theme.palette
        switch mode {
        case .send, .queue:
            return (p.accent, theme.swiftUIColor("accent-soft", fallback: p.selected))
        case .steer:
            return (
                theme.swiftUIColor("pill-done-fg", fallback: .green),
                theme.swiftUIColor("pill-done-bg", fallback: Color.green.opacity(0.15))
            )
        case .aside:
            return (
                theme.swiftUIColor("pill-review-fg", fallback: .blue),
                theme.swiftUIColor("pill-review-bg", fallback: Color.blue.opacity(0.15))
            )
        case .interrupt:
            return (
                theme.swiftUIColor("pill-human-fg", fallback: .orange),
                theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.15))
            )
        }
    }

    private var personaPickerMenu: some View {
        let p = theme.palette
        let participants = session?.participants ?? []
        let selectable = personas.filter(\.inChatList)
        return Menu {
            if chatId == nil {
                Section("Chat persona") {
                    ForEach(selectable, id: \.id) { persona in
                        Button {
                            onSelectNewChatPersona(persona.id)
                        } label: {
                            if persona.id == activePersona?.id {
                                Label(persona.name, systemImage: "checkmark")
                            } else {
                                Text(persona.name)
                            }
                        }
                    }
                }
            } else {
                if !participants.isEmpty {
                    Section("In this conversation") {
                        ForEach(participants, id: \.id) { participant in
                            Button("@\(participant.name)") {
                                insertAtMention(name: participant.name)
                            }
                        }
                    }
                }
                Section("Bring in another persona") {
                    ForEach(selectable, id: \.id) { persona in
                        Button("@\(persona.name)") {
                            insertAtMention(name: persona.name)
                        }
                    }
                }
            }
        } label: {
            HStack(spacing: 5) {
                WorkPersonaAvatarView(id: activePersona?.id, handle: activePersona?.handle, name: personaName, size: 17)
                Text(personaName)
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)
                    .truncationMode(.tail)
                if participants.count > 1 {
                    Text("+\(participants.count - 1)")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                }
                Image(systemName: "chevron.down")
                    .font(.system(size: 8, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
            }
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .modifier(ChatComposerGhostPill(active: false))
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize(horizontal: false, vertical: true)
        .help(chatId == nil ? "Choose persona" : "Mention or add personas")
    }

    private var modelAndEffortMenu: some View {
        let p = theme.palette
        let state = ChatModelEffortPickerLogic.resolve(
            harnessModels: harnessModels,
            selectedHarness: selectedHarness,
            selectedModel: selectedModel,
            selectedEffort: selectedEffort,
            sessionHarness: session?.harness,
            sessionModel: session?.model,
            sessionEffort: session?.effort
        )

        return Button {
            showingModelPicker.toggle()
        } label: {
            HStack(spacing: 4) {
                Image(systemName: "slider.horizontal.3")
                    .imageScale(.small)
                Text(state.pillLabel)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Image(systemName: "chevron.down")
                    .font(.system(size: 8, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
            }
            .font(.system(size: theme.pointSize(.micro), weight: .medium))
            .foregroundStyle(p.secondaryText)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .modifier(ChatComposerGhostPill(active: showingModelPicker))
        }
        .buttonStyle(.plain)
        .fixedSize(horizontal: false, vertical: true)
        .help("Model & reasoning effort")
        .popover(isPresented: $showingModelPicker, arrowEdge: .top) {
            ChatModelEffortPickerPopover(
                state: state,
                selectedHarness: $selectedHarness,
                selectedModel: $selectedModel,
                selectedEffort: $selectedEffort,
                onDismiss: { showingModelPicker = false }
            )
        }
    }

    private var repositoryPickerMenu: some View {
        let p = theme.palette
        let activeRepo = selectedRepoUrl ?? session?.pendingRepoUrl ?? session?.repoUrl
        let shortName = activeRepo.map { Self.repoShortName($0) } ?? "Repo"
        let allRepos = mergedRepositoryNames()

        return Menu {
            if chatId == nil {
                Button("No repository") { selectedRepoUrl = nil }
                Divider()
            }
            if allRepos.isEmpty {
                Text("No saved repositories")
            } else {
                ForEach(allRepos, id: \.url) { repo in
                    Button {
                        if chatId != nil {
                            Task {
                                if let err = await onSetRepository(repo.url) {
                                    errorMessage = err
                                }
                            }
                        } else {
                            selectedRepoUrl = repo.url
                        }
                    } label: {
                        if activeRepo == repo.url || activeRepo == repo.name {
                            Label(repo.name, systemImage: "checkmark")
                        } else {
                            Text(repo.name)
                        }
                    }
                }
            }
        } label: {
            HStack(spacing: 4) {
                Image(systemName: "arrow.triangle.branch")
                    .imageScale(.small)
                Text(shortName)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Image(systemName: "chevron.down")
                    .font(.system(size: 8, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
            }
            .font(.system(size: theme.pointSize(.micro), weight: .medium))
            .foregroundStyle(p.secondaryText)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .modifier(ChatComposerGhostPill(active: false))
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize(horizontal: false, vertical: true)
        .help("Active repository")
    }

    // MARK: - Completions (@mention, [[context, & /slash)

    private enum CompletionMode: Equatable {
        case mention(ChatMentionTrigger)
        case wikiLink(ChatWikiLinkTrigger)
        case slashCommand
        case slashArg(commandName: String)
    }

    private struct ResolvedCompletion: Equatable {
        let heading: String
        let mode: CompletionMode
        let items: [ChatCompletionItem]
    }

    private func handleDraftChange(text: String, cursorUTF16: Int, save: Bool) {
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

    private func handleSelectionChange(text: String, cursorUTF16: Int) {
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

    private func dismissCompletion() {
        completionDismissedText = editor.text
        if activeCompletion != nil {
            activeCompletion = nil
        }
    }

    private func setDraftProgrammatically(_ text: String, cursorUTF16: Int? = nil, save: Bool = true) {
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

    private func applyCompletion(_ item: ChatCompletionItem, mode: CompletionMode) {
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

    private func chipTint(for kind: ChatContextChip.Kind, p: NativePalette) -> Color {
        switch kind {
        case .recording: return Color.pink
        case .mail: return theme.swiftUIColor("pill-human-fg", fallback: .orange)
        case .calendar: return Color.blue
        case .annotation: return Color.yellow
        case .sheet: return theme.swiftUIColor("state-done", fallback: .green)
        default: return p.accent
        }
    }

    private func insertAtMention(name: String) {
        let current = editor.text
        let prefix = current.isEmpty || current.hasSuffix(" ") || current.hasSuffix("\n") ? "" : " "
        setDraftProgrammatically(current + "\(prefix)@\(name) ")
    }

    // MARK: - Submission & Slash Commands

    private func submit() {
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

    private func cancelTurn() {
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

    // MARK: - Attachments & Quick Look

    private static let importerTypes: [UTType] = [
        .pdf, .png, .jpeg, .gif, .webP, .plainText, .commaSeparatedText, .json, .zip, .data,
    ]

    private func handleFileImport(_ result: Result<[URL], any Error>) {
        switch result {
        case .failure(let error):
            errorMessage = error.localizedDescription
        case .success(let urls):
            var incoming: [ChatComposerIncomingFile] = []
            for url in urls {
                let accessed = url.startAccessingSecurityScopedResource()
                defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                guard let data = try? Data(contentsOf: url) else { continue }
                let name = url.lastPathComponent
                incoming.append(ChatComposerIncomingFile(
                    filename: name,
                    contentType: ChatAttachmentRules.mimeType(for: name),
                    data: data,
                    localURL: url
                ))
            }
            handleIncomingFiles(incoming)
        }
    }

    private func handleIncomingFiles(_ incoming: [ChatComposerIncomingFile]) {
        for file in incoming {
            if let problem = ChatAttachmentRules.canAdd(
                currentCount: attachments.count,
                filename: file.filename,
                sizeBytes: file.data.count
            ) {
                errorMessage = "\(file.filename): \(problem)"
                continue
            }
            let item = ChatComposerAttachment(
                filename: file.filename,
                contentType: file.contentType,
                sizeBytes: file.data.count,
                localURL: file.localURL,
                uploadState: .uploading
            )
            if item.isImage, let thumb = Self.makeAttachmentThumbnail(from: file.data) {
                attachmentThumbnails[item.id] = thumb
            }
            attachments.append(item)
            uploadAttachment(item, data: file.data)
        }
    }

    /// Downsamples pasted/dropped image bytes to a tiny Retina-ready thumbnail (56 px max) so
    /// multi-screenshot prompts stay scannable without keeping full-resolution bitmaps in memory.
    static func makeAttachmentThumbnail(from data: Data, maxPixelSize: Int = 56) -> NSImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else {
            return NSImage(data: data)
        }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: max(16, maxPixelSize),
            kCGImageSourceShouldCacheImmediately: true,
        ]
        guard let cgImage = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else {
            return NSImage(data: data)
        }
        return NSImage(cgImage: cgImage, size: NSSize(width: cgImage.width, height: cgImage.height))
    }

    private func uploadAttachment(_ item: ChatComposerAttachment, data: Data) {
        Task {
            var form = APIMultipartForm()
            form.addFile("file", filename: item.filename, contentType: item.contentType, data: data)
            do {
                let uploaded = try await context.store.mutate(API.uploadChatAttachment(body: form))
                if let idx = attachments.firstIndex(where: { $0.id == item.id }) {
                    attachments[idx].uploadState = .uploaded(id: uploaded.id)
                }
            } catch {
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                if let idx = attachments.firstIndex(where: { $0.id == item.id }) {
                    attachments[idx].uploadState = .failed(msg)
                }
                errorMessage = "Upload failed for \(item.filename): \(msg)"
            }
        }
    }

    private func previewAttachment(_ item: ChatComposerAttachment) {
        let previewURL: String?
        if let uploadedId = item.uploadedId {
            previewURL = "/api/v1/chat-attachments/\(uploadedId)/content"
        } else if let local = item.localURL {
            previewURL = local.absoluteString
        } else {
            previewURL = nil
        }
        guard let url = previewURL else { return }
        context.showQuickLook(
            [QuickLookItem(url: url, title: item.filename, filename: item.filename, contentType: item.contentType)],
            index: 0
        )
    }

    // MARK: - Drafts & Helpers

    private func loadDraft(for id: String?) {
        if let saved = draftStore.load(chatId: id) {
            contextChips = saved.chips
            setDraftProgrammatically(saved.text, save: false)
        } else {
            contextChips = []
            setDraftProgrammatically("", cursorUTF16: 0, save: false)
        }
    }

    /// Runs after `loadDraft` on appear, so a saved draft can't overwrite the prefill.
    private func applyPrefill() {
        guard let prefill else { return }
        setDraftProgrammatically(ChatComposerPrefill.merge(prefill.text, into: editor.text), save: false)
        saveDraftImmediately(for: chatId)
        onPrefillApplied?(prefill.token)
        // The text view may not be in a window yet on first appear.
        DispatchQueue.main.async { editor.focus() }
    }

    private func focusComposerIfEligible() {
        guard !inline, autoFocusOnSwitch, session?.archived != true, context.isActiveTab else { return }
        DispatchQueue.main.async {
            guard context.isActiveTab, session?.archived != true else { return }
            guard let win = context.window()?.window, win.isKeyWindow, win.attachedSheet == nil else { return }
            editor.focus()
        }
    }

    private func syncFollowupsWatch() {
        stopWatchingFollowups()
        guard let req = followupsRequest else { return }
        context.store.observe(req)
        context.store.load(req)
        watchedFollowupsKey = req.key
    }

    private func stopWatchingFollowups() {
        if let key = watchedFollowupsKey {
            context.store.stopObserving(key)
            watchedFollowupsKey = nil
        }
    }

    private func sendFollowupNow(_ body: String) async -> String? {
        await onSend(ChatComposerSubmission(
            body: body,
            mode: isRunning ? .interrupt : .send,
            attachmentIds: [],
            contextRefs: nil,
            research: false
        ))
    }

    private func editFollowupInComposer(_ body: String) {
        let merged = ChatFollowupLogic.mergeIntoDraft(body, existingDraft: editor.text)
        setDraftProgrammatically(merged, save: false)
        saveDraftImmediately(for: chatId)
        sendModeWhileRunning = .queue
        DispatchQueue.main.async { editor.focus() }
    }

    private func sendSuggestedPrompt(_ item: API.ChatSuggestedPrompt, messageId: String) {
        guard !isSending else { return }
        isSending = true
        errorMessage = nil
        Task {
            defer { isSending = false }
            let err = await onSend(ChatComposerSubmission(
                body: item.prompt,
                mode: .send,
                attachmentIds: [],
                contextRefs: nil,
                research: false
            ))
            if let err {
                errorMessage = err
            } else {
                dismissedSuggestedMessageId = messageId
            }
        }
    }

    private func prefillSuggestedPrompt(_ item: API.ChatSuggestedPrompt) {
        setDraftProgrammatically(item.prompt, save: false)
        saveDraftImmediately(for: chatId)
        DispatchQueue.main.async { editor.focus() }
    }

    private func scheduleDraftSave(for id: String?) {
        draftSaveTask?.cancel()
        let snapshot = ChatComposerDraft(text: editor.text, chips: contextChips)
        let store = draftStore
        draftSaveTask = Task {
            try? await Task.sleep(for: .milliseconds(300))
            guard !Task.isCancelled else { return }
            store.save(snapshot, chatId: id)
        }
    }

    private func saveDraftImmediately(for id: String?) {
        draftSaveTask?.cancel()
        draftSaveTask = nil
        draftStore.save(ChatComposerDraft(text: editor.text, chips: contextChips), chatId: id)
    }

    // MARK: - Dictation

    private func startDictation() {
        dictationFinishTask?.cancel()
        dictationFinishTask = nil
        dictationStartTask?.cancel()
        speech.clearProblem()
        errorMessage = nil
        dictationSettingsURL = nil
        isPreparingDictation = true

        dictationStartTask = Task {
            let ok = await speech.prepare()
            isPreparingDictation = false
            dictationStartTask = nil
            guard !Task.isCancelled, ok else { return }

            dictationAnchor = ChatComposerDictationLogic.anchor(in: editor.text, cursorUTF16: editor.cursorUTF16)
            lastDictatedText = editor.text
            speech.start()
            if !speech.listening {
                dictationAnchor = nil
                lastDictatedText = nil
                pendingReleaseStop = false
            } else if pendingReleaseStop {
                pendingReleaseStop = false
                stopAndCommitDictation()
            } else {
                editor.focus()
            }
        }
    }

    private func stopAndCommitDictation() {
        let anchor = dictationAnchor
        let settle = speech.finish()
        dictationFinishTask?.cancel()
        dictationFinishTask = Task {
            let finalText = await settle.value
            guard !Task.isCancelled else { return }
            if let anchor, !finalText.isEmpty {
                let composed = ChatComposerDictationLogic.compose(anchor: anchor, spoken: finalText)
                isApplyingDictation = true
                setDraftProgrammatically(composed.text, cursorUTF16: composed.cursorUTF16, save: true)
                isApplyingDictation = false
            } else {
                saveDraftImmediately(for: chatId)
            }
            dictationAnchor = nil
            lastDictatedText = nil
            dictationFinishTask = nil
            editor.focus()
        }
    }

    private func cancelDictation() {
        dictationStartTask?.cancel()
        dictationStartTask = nil
        dictationFinishTask?.cancel()
        dictationFinishTask = nil
        isPreparingDictation = false
        micPressStart = nil
        micWasListeningBeforePress = false
        pendingReleaseStop = false
        dictationAnchor = nil
        lastDictatedText = nil
        speech.stop()
    }

    private func applyDictatedTranscript(_ spoken: String, save: Bool) {
        guard let anchor = dictationAnchor else { return }
        let composed = ChatComposerDictationLogic.compose(anchor: anchor, spoken: spoken)
        isApplyingDictation = true
        lastDictatedText = composed.text
        setDraftProgrammatically(composed.text, cursorUTF16: composed.cursorUTF16, save: save)
        isApplyingDictation = false
    }

    private func compareOptions() -> [ChatCompareOption] {
        harnessModels.filter(\.available).flatMap { group in
            group.models.map { m in
                ChatCompareOption(
                    name: "\(group.label) \(m.label)",
                    harness: group.harness.rawValue,
                    harnessLabel: group.label,
                    model: m.id,
                    modelLabel: m.label,
                    isDefault: m.default
                )
            }
        }
    }

    private func mergedRepositoryNames() -> [API.RepositoryEntry] {
        var seen = Set<String>()
        var list: [API.RepositoryEntry] = []
        for repo in repositories {
            if seen.insert(repo.url).inserted { list.append(repo) }
        }
        for repo in activePersona?.repos ?? [] {
            if seen.insert(repo).inserted {
                list.append(API.RepositoryEntry(name: Self.repoShortName(repo), url: repo))
            }
        }
        return list
    }

    private static func repoShortName(_ url: String) -> String {
        let trimmed = url.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
            .replacingOccurrences(of: ".git", with: "")
        let parts = trimmed.split(separator: "/")
        if parts.count >= 2 { return "\(parts[parts.count - 2])/\(parts[parts.count - 1])" }
        return trimmed
    }
}

/// Layout role tag for each control in `ChatComposerView.controlsBar`.
private struct ChatComposerControlGroupKey: LayoutValueKey {
    static let defaultValue: ChatComposerControlsLayoutLogic.ControlGroup = .leadingTool
}

/// Width-aware toolbar layout for `ChatComposerView.controlsBar`.
/// Keeps a single left/right split row at wide chat widths and wraps into semantic rows
/// strictly within the proposed width for narrow right-rail side chats and popped-out panels.
private struct ChatComposerControlsLayout: Layout {
    var spacing: CGFloat = 6
    var rowSpacing: CGFloat = 6
    var minGap: CGFloat = 8

    func sizeThatFits(
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) -> CGSize {
        let result = compute(proposal: proposal, subviews: subviews)
        return CGSize(width: result.width, height: result.height)
    }

    func placeSubviews(
        in bounds: CGRect,
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) {
        let result = compute(
            proposal: ProposedViewSize(width: bounds.width, height: bounds.height),
            subviews: subviews
        )
        for (idx, subview) in subviews.enumerated() where idx < result.frames.count {
            let f = result.frames[idx]
            subview.place(
                at: CGPoint(x: bounds.minX + f.x, y: bounds.minY + f.y),
                anchor: .topLeading,
                proposal: ProposedViewSize(width: f.width, height: f.height)
            )
        }
    }

    private func compute(proposal: ProposedViewSize, subviews: Subviews) -> ChatComposerControlsLayoutLogic.Result {
        let items = subviews.map { subview -> ChatComposerControlsLayoutLogic.Item in
            let ideal = subview.sizeThatFits(.unspecified)
            return ChatComposerControlsLayoutLogic.Item(
                group: subview[ChatComposerControlGroupKey.self],
                width: Double(ideal.width),
                height: Double(ideal.height)
            )
        }
        return ChatComposerControlsLayoutLogic.layout(
            items: items,
            availableWidth: proposal.width.map(Double.init),
            spacing: Double(spacing),
            rowSpacing: Double(rowSpacing),
            minGap: Double(minGap)
        )
    }
}

/// Borderless-at-rest pill modifier for composer controls: reveals `p.hover` on pointer hover
/// and reserves tinted fills + accent stroke for active states (e.g. Research mode).
private struct ChatComposerGhostPill: ViewModifier {
    @Environment(\.vesperTheme) private var theme
    let active: Bool
    @State private var isHovered = false

    func body(content: Content) -> some View {
        let p = theme.palette
        content
            .background(
                (active ? p.selected : (isHovered ? p.hover : Color.clear)),
                in: Capsule()
            )
            .overlay(
                Capsule().stroke(active ? p.accent.opacity(0.5) : Color.clear)
            )
            .contentShape(Capsule())
            .onHover { isHovered = $0 }
    }
}

/// Primary composer submit button tinted to match the active send mode (matches web `SendButton` tones).
private struct ChatSendButtonStyle: ButtonStyle {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.isEnabled) private var isEnabled
    let mode: ChatSendMode

    func makeBody(configuration: Configuration) -> some View {
        let p = theme.palette
        let (fg, bg): (Color, Color) = switch mode {
        case .send, .queue:
            (theme.swiftUIColor("text-on-accent", fallback: .white), p.accent)
        case .steer:
            (theme.swiftUIColor("text-on-accent", fallback: .white), theme.swiftUIColor("state-done", fallback: .green))
        case .aside:
            (theme.swiftUIColor("text-on-accent", fallback: .white), theme.swiftUIColor("state-review", fallback: .blue))
        case .interrupt:
            (theme.swiftUIColor("approve-fg", fallback: .white), theme.swiftUIColor("state-human", fallback: .orange))
        }
        return configuration.label
            .font(.system(size: theme.pointSize(.body), weight: .medium))
            .foregroundStyle(fg)
            .padding(.horizontal, 10)
            .frame(minHeight: 28)
            .background(bg.opacity(configuration.isPressed ? 0.85 : 1), in: RoundedRectangle(cornerRadius: 7))
            .opacity(isEnabled ? 1 : 0.5)
            .contentShape(Rectangle())
    }
}

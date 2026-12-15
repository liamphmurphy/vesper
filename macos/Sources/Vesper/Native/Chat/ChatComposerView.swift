import AppKit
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
    @Environment(NativeScreenContext.self) var context
    @Environment(\.vesperTheme) var theme
    @AppStorage(ChatLiveThinkingPreference.defaultsKey) var showLiveThinking = false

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

    let draftStore = ChatDraftStore()

    @State var editor = ChatComposerController()
    @State var hasDraftText = false
    @State var parsedSlashCommand: ChatParsedCommand? = nil
    @State var activeCompletion: ResolvedCompletion? = nil
    @State private var editorHeight: CGFloat = 34
    @State var contextChips: [ChatContextChip] = []
    @State var attachments: [ChatComposerAttachment] = []
    @State var attachmentThumbnails: [String: NSImage] = [:]
    @State var sendModeWhileRunning: ChatSendMode = .queue
    @State var researchMode = false
    @State var isSending = false
    @State var isCancelling = false
    @State var errorMessage: String? = nil
    @State var dictationSettingsURL: URL? = nil
    @State private var showFileImporter = false
    @State private var showingGoal = false
    @State private var showingModelPicker = false
    @State private var showingContextPicker = false
    @State var wikiLinkResults: [SemanticRelatedItem] = []
    @State var wikiLinkQuery: String? = nil
    @State var wikiLinkSearchTask: Task<Void, Never>? = nil
    @State var completionIndex = 0
    @State var completionDismissedText: String? = nil
    @State var draftSaveTask: Task<Void, Never>? = nil
    @State var speech = LiveSpeechRecognizer()
    @State var isPreparingDictation = false
    @State var isApplyingDictation = false
    @State var dictationAnchor: ChatDictationAnchor? = nil
    @State var lastDictatedText: String? = nil
    @State var dictationStartTask: Task<Void, Never>? = nil
    @State var dictationFinishTask: Task<Void, Never>? = nil
    @State var micPressStart: Date? = nil
    @State var micWasListeningBeforePress = false
    @State var pendingReleaseStop = false
    @State var watchedFollowupsKey: QueryKey? = nil
    @State private var isEditorFocused = false
    @State private var isDragTargeted = false

    private var presentation: ChatComposerPresentation {
        ChatComposerPresentation(inline: inline, docked: docked, hasLivePlan: livePlan != nil)
    }

    var isRunning: Bool { session?.state == .running }
    private var personaName: String { activePersona?.name ?? session?.agent.name ?? "Vesper" }
    private var speakerName: String {
        session?.speaker?.name ?? session?.persona?.name ?? activePersona?.name ?? session?.agent.name ?? "Vesper"
    }
    var followupsRequest: APIRequest<API.ChatFollowupList>? {
        chatId.map { API.listChatFollowups(id: $0) }
    }
    private var activeHarnessId: String {
        selectedHarness?.rawValue ?? session?.harness.rawValue ?? activePersona?.defaultHarness?.rawValue ?? "claude-code"
    }
    private var effectiveHarness: API.Harness? {
        selectedHarness ?? session?.harness
    }

    private var activeHarnessCapabilities: API.HarnessCapabilities? {
        ChatHarnessCapabilityLogic.capabilities(for: effectiveHarness, in: harnessModels)
    }

    private var harnessSupportsSteer: Bool {
        ChatHarnessCapabilityLogic.supportsSteer(activeHarnessCapabilities)
    }

    private var harnessSupportsVision: Bool {
        ChatHarnessCapabilityLogic.supportsVision(activeHarnessCapabilities)
    }

    private var canCode: Bool { activePersona?.capabilities.code == true }
    var trimmedDraft: String { editor.text.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var isUploading: Bool {
        attachments.contains { if case .uploading = $0.uploadState { return true }; return false }
    }
    var canSubmit: Bool {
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

        VStack(alignment: .leading, spacing: 6) {
            if isRunning, presentation.showsLiveBars, let livePlan {
                ChatLivePlanBar(source: livePlan)
                ChatLiveDiffDockHost(source: livePlan)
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
                            ? ccChatCapabilityPlaceholder(mode: sendModeWhileRunning, personaName: personaName, supportsSteer: harnessSupportsSteer)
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
                .frame(height: max(editorHeight, presentation.standalone ? 49 : 34), alignment: .top)

                controlsBar
            }
            .padding(.horizontal, presentation.standalone ? 16 : (docked ? 10 : 12))
            .padding(.vertical, docked ? 8 : 10)
            .frame(minHeight: presentation.minHeight)
            .background {
                // Shadow belongs on the static opaque backdrop shape, not the VStack (which holds
                // the text view and animated harness canvas) and not `.ultraThinMaterial` (whose
                // live CABackdropLayer forces WindowServer to re-blur the scrolling transcript on
                // every scroll, diorama animation, and split-view resize frame).
                let focusGlow = isDragTargeted
                    ? p.accent.opacity(0.24)
                    : (isEditorFocused ? p.accent.opacity(theme.mode == .dark ? 0.14 : 0.10) : Color.black.opacity(theme.mode == .dark ? 0.24 : 0.10))
                RoundedRectangle(cornerRadius: presentation.cornerRadius)
                    .fill(theme.swiftUIColor("surface-raised", fallback: p.surface))
                    .shadow(color: focusGlow, radius: isEditorFocused || isDragTargeted ? 14 : 12, y: 4)
            }
            .overlay(
                RoundedRectangle(cornerRadius: presentation.cornerRadius)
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
        .frame(maxWidth: presentation.maxWidth, alignment: .leading)
        .frame(maxWidth: .infinity)
        .padding(.horizontal, inline ? 0 : (docked ? 10 : 24))
        .padding(.top, inline || docked ? 0 : 12)
        .padding(.bottom, inline ? 0 : (docked ? 10 : 20))
        .background {
            if presentation.standalone {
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
            sendModeWhileRunning = .queue
            showingGoal = false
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
        let showsStop = presentation.showsStop(isRunning: isRunning, hasContent: hasDraftText || !attachments.isEmpty)
        return ChatComposerControlsLayout(spacing: 6, rowSpacing: 6, minGap: 8) {
            // Keep the standalone pickers in source order even when the layout wraps.
            if presentation.standalone {
                addMenu
                    .popover(isPresented: $showingContextPicker, arrowEdge: .top) { contextPicker }
                    .layoutValue(key: ChatComposerControlGroupKey.self, value: .leadingPicker)
            } else {
                attachmentAndContextButtons
            }

            personaPickerMenu
                .layoutValue(key: ChatComposerControlGroupKey.self, value: .leadingPicker)

            if presentation.standalone {
                harnessUsage
                    .layoutValue(key: ChatComposerControlGroupKey.self, value: .leadingPicker)
                modelAndEffortMenu
                    .layoutValue(key: ChatComposerControlGroupKey.self, value: .leadingPicker)
            }

            if canCode {
                repositoryPickerMenu
                    .layoutValue(key: ChatComposerControlGroupKey.self, value: .leadingPicker)
            }

            if !presentation.standalone {
                secondaryControls
                modelAndEffortMenu
                    .layoutValue(key: ChatComposerControlGroupKey.self, value: .trailingPicker)
                harnessUsage
                    .layoutValue(key: ChatComposerControlGroupKey.self, value: .usage)
                if isRunning {
                    sendModeSwitcher
                        .layoutValue(key: ChatComposerControlGroupKey.self, value: .runningMode)
                }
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

            if showsStop {
                Button(action: cancelTurn) {
                    Label(isCancelling ? "Stopping…" : "Stop", systemImage: "stop.fill")
                }
                .buttonStyle(.vesper(.danger))
                .disabled(isCancelling)
                .layoutValue(key: ChatComposerControlGroupKey.self, value: .trailingAction)
            }
            if presentation.standalone || !showsStop {
                let resolvedMode = ChatComposerSendLogic.resolveSendMode(
                    isRunning: isRunning,
                    preferredWhileRunning: sendModeWhileRunning,
                    parsedCommand: parsedSlashCommand
                )
                if presentation.standalone && isRunning {
                    ChatRunningSendControls(
                        selection: $sendModeWhileRunning,
                        resolvedMode: resolvedMode,
                        supportsSteer: harnessSupportsSteer,
                        hasCommand: parsedSlashCommand != nil,
                        canSubmit: canSubmit,
                        isSending: isSending,
                        submit: submit
                    )
                    .layoutValue(key: ChatComposerControlGroupKey.self, value: .trailingAction)
                } else {
                    submitButton(mode: resolvedMode)
                        .layoutValue(key: ChatComposerControlGroupKey.self, value: .trailingAction)
                }
            }
        }
    }

    private func submitButton(mode: ChatSendMode) -> some View {
        let label = isSending ? "Sending…" : ccChatCapabilityActionLabel(mode: mode, supportsSteer: harnessSupportsSteer)
        return Button(action: submit) {
            if presentation.standalone {
                Image(systemName: "arrow.up")
                    .font(.system(size: 15, weight: .semibold))
                    .accessibilityLabel(label)
            } else {
                Label(label, systemImage: mode.sendButtonSystemImage)
            }
        }
        .buttonStyle(ChatSendButtonStyle(mode: mode, circular: presentation.standalone))
        .disabled(!canSubmit)
        .help(ccChatCapabilityModeHint(mode: mode, supportsSteer: harnessSupportsSteer))
        .keyboardShortcut(.return, modifiers: [.command])
    }

    private var harnessUsage: some View {
        ChatHarnessUsageButton(
            activeHarnessId: activeHarnessId,
            harnesses: harnesses,
            isWorking: isRunning,
            characterOnly: presentation.standalone
        )
    }

    @ViewBuilder
    private var attachmentAndContextButtons: some View {
        let p = theme.palette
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
        .help(ccChatCapabilityAttachmentHelp(supportsVision: harnessSupportsVision))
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
        .popover(isPresented: $showingContextPicker, arrowEdge: .top) { contextPicker }
        .layoutValue(key: ChatComposerControlGroupKey.self, value: .leadingTool)
    }

    @ViewBuilder
    private var addMenu: some View {
        if canCode, let chatId {
            let state = context.chatGoalState(chatId)
            let pending = state?.proposals.contains { $0.status == "pending" } == true
            addMenuButton(goalPending: pending)
                .observingChatGoal(chatId: chatId)
                .popover(isPresented: $showingGoal, arrowEdge: .top) {
                    ChatGoalContractPopover(
                        chatId: chatId,
                        personas: personas,
                        harnessModels: harnessModels,
                        repoName: (selectedRepoUrl ?? session?.pendingRepoUrl ?? session?.repoUrl).map { Self.repoShortName($0) },
                        initialDraftText: trimmedDraft,
                        initialSeed: nil,
                        onDismiss: { showingGoal = false },
                        onStarted: {
                            showingGoal = false
                            setDraftProgrammatically("", cursorUTF16: 0, save: false)
                        }
                    )
                    .environment(context)
                    .environment(\.vesperTheme, theme)
                }
        } else {
            addMenuButton(goalPending: false)
        }
    }

    private func addMenuButton(goalPending: Bool) -> some View {
        Menu {
            Button("Attach files…", systemImage: "paperclip") { showFileImporter = true }
                .help(ccChatCapabilityAttachmentHelp(supportsVision: harnessSupportsVision))
            Button("Pin context…", systemImage: "link.badge.plus") { showingContextPicker = true }
            Divider()
            Toggle("Research mode", isOn: $researchMode)
            if canCode, chatId != nil {
                Button(goalPending ? "Review goal proposal…" : "Manage goal…", systemImage: "scope") {
                    showingGoal = true
                }
            }
        } label: {
            Image(systemName: "plus")
                .font(.system(size: 15, weight: .medium))
                .foregroundStyle(theme.palette.secondaryText)
                .frame(width: 28, height: 28)
                .modifier(ChatComposerGhostPill(active: showingContextPicker || showingGoal || researchMode))
                .overlay(alignment: .topTrailing) {
                    if goalPending {
                        Circle().fill(theme.palette.accent).frame(width: 6, height: 6)
                    }
                }
        }
        .menuStyle(.button)
        .menuIndicator(.hidden)
        .buttonStyle(.plain)
        .accessibilityLabel("Attachments, context and tools")
        .help("Attachments, context and tools")
    }

    private var contextPicker: some View {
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

    @ViewBuilder
    private var secondaryControls: some View {
        let p = theme.palette
        if canCode, let chatId {
            ChatGoalComposerPill(
                chatId: chatId,
                personas: personas,
                harnessModels: harnessModels,
                repoName: (selectedRepoUrl ?? session?.pendingRepoUrl ?? session?.repoUrl).map { Self.repoShortName($0) },
                draftText: trimmedDraft,
                onGoalStarted: {
                    setDraftProgrammatically("", cursorUTF16: 0, save: false)
                }
            )
            .layoutValue(key: ChatComposerControlGroupKey.self, value: .leadingTool)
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
                    let action = ccChatDictationReleaseAction(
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
        let canSteerInFlight = harnessSupportsSteer
        return HStack(spacing: 2) {
            ForEach(ChatSendMode.runningModes) { mode in
                let isSelected = sendModeWhileRunning == mode
                let colors = sendModeColors(for: mode)
                let modeLabel = ccChatCapabilityModeLabel(mode: mode, supportsSteer: canSteerInFlight)
                let modeHint = ccChatCapabilityModeHint(mode: mode, supportsSteer: canSteerInFlight)
                let isDegradedSteer = mode == .steer && !canSteerInFlight
                Button {
                    sendModeWhileRunning = mode
                } label: {
                    Image(systemName: mode.systemImage)
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(isSelected ? colors.fg : p.secondaryText)
                        .opacity(isDegradedSteer && !isSelected ? 0.55 : 1.0)
                        .frame(width: 24, height: 22)
                        .background(isSelected ? colors.bg : .clear, in: Capsule())
                        .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                .disabled(isSending)
                .help("\(modeLabel): \(modeHint)")
                .accessibilityLabel(modeLabel)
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
                WorkPersonaAvatarView(id: activePersona?.id, handle: nil, name: personaName, size: 17)
                Text(personaName)
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)
                    .truncationMode(.tail)
                if participants.count > 1 {
                    Text("+\(participants.count - 1)")
                        .font(.system(size: theme.pointSize(presentation.standalone ? .body : .micro), weight: .semibold))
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

        let offlineSummary = ChatHarnessCapabilityLogic.offlineTierBadgeSummary(activeHarnessCapabilities)
        let harness = harnessModels.first { $0.harness.rawValue == activeHarnessId }?.label ?? activeHarnessId
        let effort = (selectedEffort ?? session?.effort).map(ChatModelEffortPickerLogic.effortLabel)
        let shortLabel = [harness, effort].compactMap { $0 }.joined(separator: " · ")
        return Button {
            showingModelPicker.toggle()
        } label: {
            HStack(spacing: 4) {
                if !presentation.standalone || offlineSummary != nil {
                    Image(systemName: offlineSummary != nil ? "desktopcomputer" : "slider.horizontal.3")
                        .imageScale(.small)
                }
                Text(presentation.standalone ? shortLabel : state.pillLabel)
                    .lineLimit(1)
                    .truncationMode(.tail)
                if offlineSummary != nil {
                    Text("Offline")
                        .font(.system(size: max(9, theme.pointSize(.micro) - 1), weight: .semibold))
                        .foregroundStyle(p.accent)
                        .padding(.horizontal, 4)
                        .padding(.vertical, 1)
                        .background(p.accent.opacity(0.14), in: Capsule())
                }
                Image(systemName: "chevron.down")
                    .font(.system(size: 8, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
            }
            .font(.system(size: theme.pointSize(presentation.standalone ? .body : .micro), weight: .medium))
            .foregroundStyle(p.secondaryText)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .modifier(ChatComposerGhostPill(active: showingModelPicker))
        }
        .buttonStyle(.plain)
        .fixedSize(horizontal: false, vertical: true)
        .help(offlineSummary ?? "Model & reasoning effort · \(state.pillLabel)")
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
                Text(presentation.standalone ? String(shortName.split(separator: "/").last ?? Substring(shortName)) : shortName)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Image(systemName: "chevron.down")
                    .font(.system(size: 8, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
            }
            .font(.system(size: theme.pointSize(presentation.standalone ? .body : .micro), weight: .medium))
            .foregroundStyle(p.secondaryText)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .modifier(ChatComposerGhostPill(active: false))
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize(horizontal: false, vertical: true)
        .help("Active repository · \(shortName)")
    }
}

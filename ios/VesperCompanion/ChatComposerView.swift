import PhotosUI
import SwiftUI
import UIKit
import UniformTypeIdentifiers
import VesperCore

// MARK: - Sending

/// A file waiting in the composer: a photo from the camera or library, or a document.
struct ChatComposerAttachmentItem: Identifiable {
    let id = UUID()
    let fileName: String
    let mime: String
    let data: Data
    let thumbnail: UIImage?

    init(photo: ImageUploadHelper.PreparedPhoto) {
        fileName = photo.fileName
        mime = photo.mime
        data = photo.data
        thumbnail = photo.thumbnail
    }

    init(fileName: String, mime: String, data: Data) {
        self.fileName = fileName
        self.mime = mime
        self.data = data
        thumbnail = mime.hasPrefix("image/") ? UIImage(data: data) : nil
    }
}

/// Sends composer messages and keeps the local cache in step, the way the desktop's
/// `ChatScreen.sendMessage` seeds the session and message list before the refetch lands.
@MainActor
struct ChatComposerSender {
    enum Outcome {
        case sent
        case queuedOffline
        case queuedFollowup
        case steered
        case asideStarted
    }

    let connection: CompanionConnectionManager
    let chatId: String

    func send(
        body: String,
        attachments: [ChatComposerAttachmentItem] = [],
        harness: API.Harness? = nil,
        model: String? = nil,
        effort: API.ChatEffort? = nil,
        interrupt: Bool = false
    ) async throws -> Outcome {
        guard let client = connection.apiClient else {
            if interrupt { throw APIError.unreachable }
            return try queueOffline(body: body, error: nil, hasClient: false, hasAttachments: !attachments.isEmpty)
        }
        var attachmentIds: [String] = []
        for item in attachments {
            attachmentIds.append(try await client.uploadAttachment(fileName: item.fileName, mime: item.mime, data: item.data))
        }
        let overrides = CompanionChatActionsLogic.modelOverrides(
            selectedHarness: harness,
            selectedModel: model,
            selectedEffort: effort
        )
        let message = API.NewChatMessage(
            attachmentIds: attachmentIds.isEmpty ? nil : attachmentIds,
            body: body.isEmpty ? "Attached \(attachments.count == 1 ? "a file" : "\(attachments.count) files")." : body,
            effort: overrides.effort,
            harness: overrides.harness,
            model: overrides.model
        )
        do {
            let posted = try await client.send(API.postChatMessage(id: chatId, body: message))
            let store = connection.queryStore
            CompanionChatStreamTap.shared.store.beginNewTurn(chatId: chatId)
            store.setData(posted.chat, for: CompanionChatQueries.chat(chatId))
            let listRequest = CompanionChatQueries.messages(chatId)
            if var existing = store.entry(listRequest).data {
                existing.messages = CompanionChatActionsLogic.messagesAfterSend(existing.messages, posted: posted.message)
                store.setData(existing, for: listRequest)
            }
            store.invalidate(QueryInvalidation(resources: ["chats"]))
            return .sent
        } catch let error as APIError {
            if interrupt { throw error }
            return try queueOffline(body: body, error: error, hasClient: true, hasAttachments: !attachments.isEmpty)
        }
    }

    func sendMidTurn(body: String, mode: ChatSendMode) async throws -> Outcome {
        guard let client = connection.apiClient else { throw APIError.unreachable }
        switch mode {
        case .queue:
            let queued = try await client.send(API.queueChatFollowup(id: chatId, body: API.ChatMessageEdit(body: body)))
            let request = CompanionChatQueries.followups(chatId)
            connection.queryStore.setData(
                ChatFollowupLogic.appending(queued, to: connection.queryStore.entry(request).data),
                for: request
            )
            return .queuedFollowup
        case .steer:
            _ = try await client.send(API.steerChat(id: chatId, body: API.ChatSteerCreate(body: body)))
            connection.queryStore.invalidate(QueryInvalidation(resources: ["chats"]))
            return .steered
        case .aside:
            _ = try await client.send(API.startChatAside(id: chatId, body: API.ChatAsideStart(body: body)))
            _ = await connection.queryStore.refetch(CompanionChatQueries.asides(chatId))
            return .asideStarted
        case .interrupt, .send:
            return try await send(body: body, interrupt: mode == .interrupt)
        }
    }

    private func queueOffline(body: String, error: APIError?, hasClient: Bool, hasAttachments: Bool) throws -> Outcome {
        guard CompanionChatActionsLogic.shouldQueueOffline(
            hasClient: hasClient,
            error: error,
            hasAttachments: hasAttachments,
            midTurn: false
        ), connection.offlineQueue.enqueueChatDraft(chatId: chatId, body: body) != nil else {
            if let error { throw error }
            throw APIError.unreachable
        }
        return .queuedOffline
    }
}

// MARK: - Composer

/// The chat composer: text with @mention completion, the next-speaker and model pickers, photo,
/// camera and document attachments, dictation, and delivery modes while a turn runs
/// (desktop `ChatComposerView` + `ChatComposerPopovers`).
struct ChatComposerView: View {
    let connection: CompanionConnectionManager
    let chatId: String
    let session: API.ChatSession?
    let personas: [API.Persona]
    @Binding var draft: String
    let stopping: Bool
    let onOutcome: (ChatComposerSender.Outcome) -> Void
    let onError: (String?) -> Void
    let onStop: () -> Void
    let onSetSpeaker: (String) -> Void
    let onManageParticipants: () -> Void

    @State private var midTurnMode: ChatSendMode = .queue
    @State private var preview: ChatMediaPreview?
    @State private var attachments: [ChatComposerAttachmentItem] = []
    @State private var selectedPhotoItems: [PhotosPickerItem] = []
    @State private var showPhotoPicker = false
    @State private var showCamera = false
    @State private var showFileImporter = false
    @State private var sending = false
    @State private var selection: TextSelection?
    @State private var selectedHarness: API.Harness?
    @State private var selectedModel: String?
    @State private var selectedEffort: API.ChatEffort?
    @State private var dictation = IOSDictationController()
    @State private var sendHapticTick = 0

    private static let modelsRequest = API.listChatModels()

    private static let importableTypes: [UTType] = {
        var types: [UTType] = [.pdf, .png, .jpeg, .gif, .webP, .plainText, .commaSeparatedText, .json, .zip]
        if let markdown = UTType(filenameExtension: "md") { types.append(markdown) }
        return types
    }()

    private var isRunning: Bool { session?.state == .running }

    private var trimmedDraft: String { draft.trimmingCharacters(in: .whitespacesAndNewlines) }

    private var canSend: Bool {
        guard !sending else { return false }
        if isRunning && midTurnMode != .interrupt { return !trimmedDraft.isEmpty && attachments.isEmpty }
        return !trimmedDraft.isEmpty || !attachments.isEmpty
    }

    var body: some View {
        let harnessModels = connection.queryStore.entry(Self.modelsRequest).data ?? []
        let modelState = ChatModelEffortPickerLogic.resolve(
            harnessModels: harnessModels,
            selectedHarness: isRunning ? nil : selectedHarness,
            selectedModel: isRunning ? nil : selectedModel,
            selectedEffort: isRunning ? nil : selectedEffort,
            sessionHarness: session?.harness,
            sessionModel: session?.model,
            sessionEffort: session?.effort
        )
        let effectiveHarness = isRunning ? session?.harness : (selectedHarness ?? session?.harness)
        let activeCaps = ChatHarnessCapabilityLogic.capabilities(for: effectiveHarness, in: harnessModels)
        let supportsSteer = activeCaps?.steer == true
        let supportsVision = ChatHarnessCapabilityLogic.supportsVision(activeCaps)
        let offlineTierSummary = ChatHarnessCapabilityLogic.offlineTierBadgeSummary(activeCaps)
        let mentions = CompanionChatActionsLogic.mentionSuggestions(
            draft: draft,
            cursorUTF16: cursorUTF16,
            personas: personas,
            session: session
        )

        VStack(spacing: 0) {
            if let mentions {
                mentionBar(mentions.candidates, trigger: mentions.trigger)
            }

            if isRunning {
                midTurnBar(model: modelState.pillLabel, supportsSteer: supportsSteer)
            } else if session != nil {
                pickerBar(modelState: modelState, offlineTierSummary: offlineTierSummary)
            }

            if !attachments.isEmpty {
                attachmentStrip
            }

            inputRow(supportsSteer: supportsSteer, supportsVision: supportsVision)
                .padding(.horizontal, 12)
                .padding(.top, 6)
                .padding(.bottom, 8)
        }
        .background(Dusk.bg)
        .sensoryFeedback(.impact(weight: .light), trigger: sendHapticTick)
        .sensoryFeedback(.selection, trigger: midTurnMode)
        .task { connection.queryStore.load(Self.modelsRequest) }
        .onDisappear { dictation.stop() }
        .onChange(of: isRunning) { _, _ in midTurnMode = .queue }
        .fullScreenCover(item: $preview) { item in
            ChatMediaPreviewSheet(preview: item)
                .onDisappear { try? FileManager.default.removeItem(at: item.url) }
        }
        .onChange(of: dictation.errorMessage) { _, message in
            if let message { onError(message) }
        }
        .fullScreenCover(isPresented: $showCamera) {
            CameraCaptureSheet { image in
                if let prepared = ImageUploadHelper.prepare(image) {
                    add(ChatComposerAttachmentItem(photo: prepared))
                }
            }
            .ignoresSafeArea()
        }
        .photosPicker(
            isPresented: $showPhotoPicker,
            selection: $selectedPhotoItems,
            maxSelectionCount: ChatAttachmentRules.maxCount,
            matching: .images
        )
        .onChange(of: selectedPhotoItems) { _, items in
            guard !items.isEmpty else { return }
            Task { await loadPickedPhotos(items) }
        }
        .fileImporter(
            isPresented: $showFileImporter,
            allowedContentTypes: Self.importableTypes,
            allowsMultipleSelection: true
        ) { result in
            switch result {
            case .success(let urls): importFiles(urls)
            case .failure(let error): onError(error.localizedDescription)
            }
        }
    }

    // MARK: Rows

    private func mentionBar(_ candidates: [ChatMentionCandidate], trigger: ChatMentionTrigger) -> some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(candidates) { candidate in
                    Button {
                        let inserted = ChatMentionLogic.insertMention(candidate, into: draft, trigger: trigger)
                        draft = inserted.text
                        selection = TextSelection(
                            insertionPoint: String.Index(utf16Offset: inserted.cursorUTF16, in: inserted.text)
                        )
                    } label: {
                        Label("@\(candidate.name)", systemImage: "at")
                            .font(.caption.weight(.medium))
                            .padding(.horizontal, 10)
                            .padding(.vertical, 6)
                            .background(Dusk.accent.opacity(0.12), in: Capsule())
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(Dusk.accent)
                }
            }
            .padding(.horizontal, 12)
            .padding(.top, 8)
        }
    }

    private func midTurnBar(model: String, supportsSteer: Bool) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Text(CompanionChatActionsLogic.speakerName(session))
                    .fontWeight(.semibold)
                    .foregroundStyle(Dusk.text)
                Text(model).foregroundStyle(Dusk.soft)
                Spacer()
                Button(action: onStop) {
                    Label(stopping ? "Stopping…" : "Stop", systemImage: "stop.fill")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Dusk.blocked)
                        .padding(.horizontal, 10)
                        .frame(minHeight: 30)
                        .background(Dusk.negative, in: Capsule())
                }
                .buttonStyle(.plain)
                .disabled(stopping)
            }
            .font(.caption)
            if midTurnMode == .steer && !supportsSteer {
                Text("Live steering unavailable. Choose Queue or Interrupt.")
                    .font(.caption)
                    .foregroundStyle(Dusk.human)
            } else if !attachments.isEmpty && midTurnMode != .interrupt {
                Text("Choose Interrupt to send attachments now.")
                    .font(.caption)
                    .foregroundStyle(Dusk.muted)
            }
        }
        .padding(.horizontal, 14)
        .padding(.top, 8)
    }

    /// Queue, Steer or Interrupt for a message sent mid-turn, as one segmented capsule.
    private var midTurnModes: some View {
        HStack(spacing: 2) {
            ForEach(ChatSendMode.runningModes) { mode in
                let selected = mode == midTurnMode
                Button {
                    midTurnMode = mode
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: mode.systemImage)
                        if selected { Text(mode.label) }
                    }
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(selected ? Dusk.text : Dusk.soft)
                    .padding(.horizontal, 10)
                    .frame(minWidth: 44, minHeight: 32)
                    .background(selected ? Dusk.selected : .clear, in: Capsule())
                    .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(mode.label)
                .accessibilityHint(mode.hint)
                .accessibilityAddTraits(selected ? .isSelected : [])
            }
        }
        .padding(2)
        .background(Dusk.sunken, in: Capsule())
    }

    private func pickerBar(modelState: ChatModelEffortState, offlineTierSummary: String?) -> some View {
        let participants = CompanionChatActionsLogic.participants(session)
        let speaker = CompanionChatActionsLogic.nextSpeaker(session)
        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                Menu {
                    Section("Next speaker") {
                        ForEach(participants, id: \.id) { part in
                            Button {
                                onSetSpeaker(part.id)
                            } label: {
                                if part.id == speaker?.id {
                                    Label(part.name, systemImage: "checkmark")
                                } else {
                                    Text(part.name)
                                }
                            }
                        }
                    }
                    Button {
                        onManageParticipants()
                    } label: {
                        Label("Add or Remove Personas…", systemImage: "person.2.badge.gearshape")
                    }
                } label: {
                    pickerChip(
                        icon: participants.count > 1 ? "person.2.fill" : "person.fill",
                        text: CompanionChatActionsLogic.speakerName(session)
                    )
                }

                Menu {
                    Button {
                        selectedHarness = nil
                        selectedModel = nil
                        selectedEffort = nil
                    } label: {
                        if selectedModel == nil {
                            Label("Chat default", systemImage: "checkmark")
                        } else {
                            Text("Chat default")
                        }
                    }
                    ForEach(modelState.availableGroups, id: \.harness.rawValue) { group in
                        Section(group.label) {
                            ForEach(group.models, id: \.id) { item in
                                Button {
                                    let result = ChatModelEffortPickerLogic.selectModel(
                                        item,
                                        harness: group.harness,
                                        currentEffort: selectedEffort
                                    )
                                    selectedHarness = result.harness
                                    selectedModel = result.model
                                    selectedEffort = result.effort
                                } label: {
                                    if item.id == modelState.currentModelId {
                                        Label(item.label, systemImage: "checkmark")
                                    } else {
                                        Text(item.label)
                                    }
                                }
                            }
                        }
                    }
                    if !modelState.availableEfforts.isEmpty {
                        Menu("Reasoning Effort") {
                            Button {
                                selectedEffort = nil
                            } label: {
                                let hint = modelState.currentModel?.defaultEffort.map(ChatModelEffortPickerLogic.effortLabel)
                                let title = hint.map { "Default (\($0))" } ?? "Default"
                                if selectedEffort == nil {
                                    Label(title, systemImage: "checkmark")
                                } else {
                                    Text(title)
                                }
                            }
                            ForEach(modelState.availableEfforts, id: \.rawValue) { effort in
                                Button {
                                    selectedEffort = effort
                                } label: {
                                    if effort == modelState.currentEffort {
                                        Label(ChatModelEffortPickerLogic.effortLabel(effort), systemImage: "checkmark")
                                    } else {
                                        Text(ChatModelEffortPickerLogic.effortLabel(effort))
                                    }
                                }
                            }
                        }
                    }
                } label: {
                    pickerChip(icon: "cpu", text: modelState.pillLabel)
                }

                if let offlineTierSummary {
                    HStack(spacing: 4) {
                        Image(systemName: "laptopcomputer")
                            .font(.caption2)
                        Text(offlineTierSummary)
                            .font(.caption2.weight(.medium))
                            .lineLimit(1)
                    }
                    .padding(.horizontal, 9)
                    .padding(.vertical, 5)
                    .foregroundStyle(.orange)
                    .background(Color.orange.opacity(0.12), in: Capsule())
                }
            }
            .padding(.horizontal, 12)
            .padding(.top, 8)
        }
    }

    private func pickerChip(icon: String, text: String) -> some View {
        HStack(spacing: 4) {
            Image(systemName: icon)
                .font(.caption2)
            Text(text)
                .font(.caption.weight(.medium))
                .lineLimit(1)
            Image(systemName: "chevron.down")
                .font(.system(size: 8, weight: .semibold))
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
        .foregroundStyle(.secondary)
        .background(Dusk.surface, in: Capsule())
    }

    private func showPreview(_ item: ChatComposerAttachmentItem) {
        var url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let suffix = (item.fileName as NSString).pathExtension
        if !suffix.isEmpty && suffix.allSatisfy({ $0.isLetter || $0.isNumber }) {
            url.appendPathExtension(suffix)
        }
        do {
            try item.data.write(to: url, options: [.atomic, .completeFileProtection])
            preview = ChatMediaPreview(url: url, title: item.fileName, kind: item.mime == "application/pdf" ? .pdf : .other)
        } catch {
            onError(error.localizedDescription)
        }
    }

    private var attachmentStrip: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(attachments) { item in
                    ZStack(alignment: .topTrailing) {
                        Button { showPreview(item) } label: {
                            if let thumbnail = item.thumbnail {
                                Image(uiImage: thumbnail)
                                    .resizable()
                                    .scaledToFit()
                                    .frame(width: 128, height: 80)
                                    .clipShape(RoundedRectangle(cornerRadius: 8))
                            } else {
                                VStack(spacing: 4) {
                                    Image(systemName: item.mime == "application/pdf" ? "doc.richtext.fill" : "doc.fill")
                                        .font(.title3)
                                        .foregroundStyle(.secondary)
                                    Text(ccChatComposerAttachmentBadge(filename: item.fileName))
                                        .font(.system(size: 9, weight: .bold))
                                        .foregroundStyle(.secondary)
                                }
                                .frame(width: 128, height: 80)
                                .background(Dusk.surface, in: RoundedRectangle(cornerRadius: 8))
                                .accessibilityLabel(item.fileName)
                            }
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Preview \(item.fileName)")
                        Button {
                            attachments.removeAll { $0.id == item.id }
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .font(.title3)
                                .foregroundStyle(.white, .black.opacity(0.7))
                                .frame(width: 44, height: 44)
                        }
                        .offset(x: 4, y: -4)
                        .accessibilityLabel("Remove \(item.fileName)")
                    }
                }
            }
            .padding(.horizontal, 12)
            .padding(.top, 8)
        }
    }

    private func inputRow(supportsSteer: Bool, supportsVision: Bool) -> some View {
        let placeholderText: String = {
            if isRunning {
                let sendMode = midTurnMode
                return ccChatCapabilityPlaceholder(
                    mode: sendMode,
                    personaName: CompanionChatActionsLogic.speakerName(session),
                    supportsSteer: supportsSteer
                )
            }
            return "Message…"
        }()

        let steerBlocked = isRunning && midTurnMode == .steer && !supportsSteer
        let ready = canSend && !steerBlocked
        return VStack(alignment: .leading, spacing: 6) {
            TextField(
                placeholderText,
                text: $draft,
                selection: $selection,
                axis: .vertical
            )
            .lineLimit(1...6)
            .foregroundStyle(Dusk.text)
            .padding(.horizontal, 4)
            .padding(.top, 4)

            HStack(spacing: 6) {
                Menu {
                    if CameraCaptureSheet.isCameraAvailable {
                        Button {
                            showCamera = true
                        } label: {
                            Label("Take Photo", systemImage: "camera")
                        }
                        .disabled(!supportsVision)
                    }
                    Button {
                        showPhotoPicker = true
                    } label: {
                        Label("Choose Photos", systemImage: "photo.on.rectangle")
                    }
                    .disabled(!supportsVision)
                    Button {
                        showFileImporter = true
                    } label: {
                        Label("Attach File", systemImage: "doc")
                    }
                    if !supportsVision {
                        Divider()
                        Text(ccChatCapabilityAttachmentHelp(supportsVision: false))
                    }
                } label: {
                    Image(systemName: "plus")
                        .font(.body.weight(.medium))
                        .foregroundStyle(Dusk.muted)
                        .frame(width: 34, height: 34)
                        .background(Dusk.raised, in: Circle())
                }
                .disabled(sending || connection.apiClient == nil)
                .accessibilityLabel(ccChatCapabilityAttachmentHelp(supportsVision: supportsVision))

                if isRunning {
                    midTurnModes
                }

                Spacer(minLength: 4)

                Button {
                    dictation.toggle(currentDraft: draft) { updated in
                        draft = updated
                    }
                } label: {
                    Image(systemName: dictation.isListening ? "stop.fill" : "mic")
                        .font(.body.weight(.medium))
                        .foregroundStyle(dictation.isListening ? Dusk.blocked : Dusk.muted)
                        .frame(width: 34, height: 34)
                }
                .disabled(sending)
                .accessibilityLabel(dictation.isListening ? "Stop dictation" : "Dictate")

                Button {
                    Task { await submit(supportsSteer: supportsSteer) }
                } label: {
                    Group {
                        if sending {
                            ProgressView()
                        } else {
                            Image(systemName: isRunning && midTurnMode == .steer ? "arrow.turn.up.right" : "arrow.up")
                                .font(.body.weight(.semibold))
                                .foregroundStyle(ready ? Dusk.bg : Dusk.soft)
                        }
                    }
                    .frame(width: 34, height: 34)
                    .background(ready ? Dusk.accent : Dusk.raised, in: Circle())
                }
                .disabled(!ready)
                .accessibilityLabel(isRunning ? midTurnMode.actionLabel : "Send")
            }
        }
        .padding(8)
        .duskCard(radius: 18)
    }

    // MARK: Cursor

    /// The caret as a UTF-16 offset, for mention detection; the end of the draft when unknown.
    private var cursorUTF16: Int? {
        guard let selection, case .selection(let range) = selection.indices,
              range.upperBound <= draft.endIndex
        else { return nil }
        return range.upperBound.utf16Offset(in: draft)
    }

    // MARK: Actions

    private func add(_ item: ChatComposerAttachmentItem) {
        if let problem = ChatAttachmentRules.canAdd(
            currentCount: attachments.count,
            filename: item.fileName,
            sizeBytes: item.data.count
        ) {
            onError("\(item.fileName): \(problem)")
            return
        }
        attachments.append(item)
    }

    private func loadPickedPhotos(_ items: [PhotosPickerItem]) async {
        defer { selectedPhotoItems = [] }
        for item in items {
            do {
                guard let data = try await item.loadTransferable(type: Data.self),
                      let image = UIImage(data: data),
                      let prepared = ImageUploadHelper.prepare(image)
                else {
                    onError("Couldn't load a selected photo.")
                    continue
                }
                add(ChatComposerAttachmentItem(photo: prepared))
            } catch {
                onError(error.localizedDescription)
            }
        }
    }

    private func importFiles(_ urls: [URL]) {
        for url in urls {
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            do {
                let data = try Data(contentsOf: url)
                let name = url.lastPathComponent
                add(ChatComposerAttachmentItem(fileName: name, mime: ccChatComposerAttachmentMimeType(filename: name), data: data))
            } catch {
                onError("\(url.lastPathComponent): \(error.localizedDescription)")
            }
        }
    }

    private func submit(supportsSteer: Bool) async {
        if dictation.isListening { dictation.stop() }
        let text = trimmedDraft
        let pending = attachments
        guard canSend, !isRunning || midTurnMode != .steer || supportsSteer else { return }
        let sender = ChatComposerSender(connection: connection, chatId: chatId)
        sending = true
        draft = ""
        attachments = []
        onError(nil)
        defer { sending = false }
        do {
            let outcome: ChatComposerSender.Outcome
            if isRunning && midTurnMode != .interrupt {
                outcome = try await sender.sendMidTurn(body: text, mode: midTurnMode)
            } else {
                outcome = try await sender.send(
                    body: text,
                    attachments: pending,
                    harness: selectedHarness,
                    model: selectedModel,
                    effort: selectedEffort,
                    interrupt: isRunning
                )
            }
            midTurnMode = .queue
            sendHapticTick += 1
            onOutcome(outcome)
        } catch {
            draft = draft.isEmpty ? text : text + "\n" + draft
            attachments = pending + attachments
            onError((error as? APIError)?.userMessage ?? error.localizedDescription)
        }
    }
}

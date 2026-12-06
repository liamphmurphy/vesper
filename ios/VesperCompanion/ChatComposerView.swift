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
    }

    let connection: CompanionConnectionManager
    let chatId: String

    func send(
        body: String,
        attachments: [ChatComposerAttachmentItem] = [],
        harness: API.Harness? = nil,
        model: String? = nil,
        effort: API.ChatEffort? = nil
    ) async throws -> Outcome {
        guard let client = connection.apiClient else {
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
            return try queueOffline(body: body, error: error, hasClient: true, hasAttachments: !attachments.isEmpty)
        }
    }

    func sendMidTurn(body: String, mode: CompanionChatFilterLogic.MidTurnSendMode) async throws -> Outcome {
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
/// camera and document attachments, dictation, and queue/steer while a turn runs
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

    @State private var midTurnMode: CompanionChatFilterLogic.MidTurnSendMode = .queue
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
        if isRunning { return !trimmedDraft.isEmpty }
        return !trimmedDraft.isEmpty || !attachments.isEmpty
    }

    var body: some View {
        let harnessModels = connection.queryStore.entry(Self.modelsRequest).data ?? []
        let modelState = ChatModelEffortPickerLogic.resolve(
            harnessModels: harnessModels,
            selectedHarness: selectedHarness,
            selectedModel: selectedModel,
            selectedEffort: selectedEffort,
            sessionHarness: session?.harness,
            sessionModel: session?.model,
            sessionEffort: session?.effort
        )
        let effectiveHarness = selectedHarness ?? session?.harness
        let activeCaps = ChatHarnessCapabilityLogic.capabilities(for: effectiveHarness, in: harnessModels)
        let supportsSteer = ChatHarnessCapabilityLogic.supportsSteer(activeCaps)
        let supportsVision = ChatHarnessCapabilityLogic.supportsVision(activeCaps)
        let offlineTierSummary = ChatHarnessCapabilityLogic.offlineTierBadgeSummary(activeCaps)
        let mentions = CompanionChatActionsLogic.mentionSuggestions(
            draft: draft,
            cursorUTF16: cursorUTF16,
            personas: personas,
            session: session
        )

        VStack(spacing: 0) {
            Divider()

            if let mentions {
                mentionBar(mentions.candidates, trigger: mentions.trigger)
            }

            if isRunning {
                midTurnBar(supportsSteer: supportsSteer)
            } else if session != nil {
                pickerBar(modelState: modelState, offlineTierSummary: offlineTierSummary)
            }

            if !attachments.isEmpty {
                attachmentStrip
            }

            inputRow(supportsSteer: supportsSteer, supportsVision: supportsVision)
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
        }
        .background(.bar)
        .sensoryFeedback(.impact(weight: .light), trigger: sendHapticTick)
        .sensoryFeedback(.selection, trigger: midTurnMode)
        .task { connection.queryStore.load(Self.modelsRequest) }
        .onDisappear { dictation.stop() }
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
                            .background(Color.accentColor.opacity(0.12), in: Capsule())
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(Color.accentColor)
                }
            }
            .padding(.horizontal, 12)
            .padding(.top, 8)
        }
    }

    private func midTurnBar(supportsSteer: Bool) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                Picker("Mid-turn mode", selection: $midTurnMode) {
                    ForEach(CompanionChatFilterLogic.MidTurnSendMode.allCases) { mode in
                        let sendMode: ChatSendMode = mode == .steer ? .steer : .queue
                        Text(ChatHarnessCapabilityLogic.modeLabel(sendMode, supportsSteer: supportsSteer)).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                .frame(maxWidth: 180)

                Spacer()

                Button(role: .destructive, action: onStop) {
                    Label(stopping ? "Stopping…" : "Stop", systemImage: "stop.circle.fill")
                        .font(.caption.weight(.semibold))
                }
                .buttonStyle(.bordered)
                .tint(.red)
                .controlSize(.small)
                .disabled(stopping)
            }

            if midTurnMode == .steer && !supportsSteer {
                Text(ChatHarnessCapabilityLogic.modeHint(.steer, supportsSteer: false))
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(.horizontal, 12)
        .padding(.top, 8)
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
        .background(Color(.secondarySystemBackground), in: Capsule())
    }

    private var attachmentStrip: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(attachments) { item in
                    ZStack(alignment: .topTrailing) {
                        if let thumbnail = item.thumbnail {
                            Image(uiImage: thumbnail)
                                .resizable()
                                .scaledToFill()
                                .frame(width: 58, height: 58)
                                .clipShape(RoundedRectangle(cornerRadius: 8))
                        } else {
                            VStack(spacing: 4) {
                                Image(systemName: item.mime == "application/pdf" ? "doc.richtext.fill" : "doc.fill")
                                    .font(.title3)
                                    .foregroundStyle(.secondary)
                                Text(ChatAttachmentRules.badge(for: item.fileName))
                                    .font(.system(size: 9, weight: .bold))
                                    .foregroundStyle(.secondary)
                            }
                            .frame(width: 58, height: 58)
                            .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
                            .accessibilityLabel(item.fileName)
                        }
                        Button {
                            attachments.removeAll { $0.id == item.id }
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .font(.caption)
                                .foregroundStyle(.white, .black.opacity(0.7))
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
                let sendMode: ChatSendMode = midTurnMode == .steer ? .steer : .queue
                return ChatHarnessCapabilityLogic.placeholder(
                    sendMode,
                    personaName: CompanionChatActionsLogic.speakerName(session),
                    supportsSteer: supportsSteer
                )
            }
            return "Message…"
        }()

        return HStack(alignment: .bottom, spacing: 8) {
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
                    Text(ChatHarnessCapabilityLogic.attachmentHelpText(supportsVision: false))
                }
            } label: {
                Image(systemName: "plus.circle.fill")
                    .font(.system(size: 28))
                    .foregroundStyle(.secondary)
            }
            .disabled(sending || isRunning || connection.apiClient == nil)
            .accessibilityLabel(ChatHarnessCapabilityLogic.attachmentHelpText(supportsVision: supportsVision))

            TextField(
                placeholderText,
                text: $draft,
                selection: $selection,
                axis: .vertical
            )
            .lineLimit(1...5)
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(.secondary.opacity(0.12), in: RoundedRectangle(cornerRadius: 18))

            Button {
                dictation.toggle(currentDraft: draft) { updated in
                    draft = updated
                }
            } label: {
                Image(systemName: dictation.isListening ? "stop.circle.fill" : "mic.circle.fill")
                    .font(.system(size: 28))
                    .foregroundStyle(dictation.isListening ? Color.red : Color.secondary)
            }
            .disabled(sending)
            .accessibilityLabel(dictation.isListening ? "Stop dictation" : "Dictate")

            Button {
                Task { await submit() }
            } label: {
                if sending {
                    ProgressView()
                        .frame(width: 30, height: 30)
                } else {
                    Image(systemName: isRunning && midTurnMode == .steer ? "arrow.turn.up.right.circle.fill" : "arrow.up.circle.fill")
                        .font(.system(size: 30))
                }
            }
            .disabled(!canSend)
            .accessibilityLabel("Send")
        }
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
                add(ChatComposerAttachmentItem(fileName: name, mime: ChatAttachmentRules.mimeType(for: name), data: data))
            } catch {
                onError("\(url.lastPathComponent): \(error.localizedDescription)")
            }
        }
    }

    private func submit() async {
        if dictation.isListening { dictation.stop() }
        let text = trimmedDraft
        let pending = attachments
        guard canSend else { return }
        let sender = ChatComposerSender(connection: connection, chatId: chatId)
        sending = true
        draft = ""
        attachments = []
        onError(nil)
        defer { sending = false }
        do {
            let outcome: ChatComposerSender.Outcome
            if isRunning {
                outcome = try await sender.sendMidTurn(body: text, mode: midTurnMode)
            } else {
                outcome = try await sender.send(
                    body: text,
                    attachments: pending,
                    harness: selectedHarness,
                    model: selectedModel,
                    effort: selectedEffort
                )
            }
            sendHapticTick += 1
            onOutcome(outcome)
        } catch {
            draft = text
            attachments = pending
            onError((error as? APIError)?.userMessage ?? error.localizedDescription)
        }
    }
}

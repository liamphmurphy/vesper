import AppKit
import ImageIO
import SwiftUI
import UniformTypeIdentifiers
import VesperCore

extension ChatComposerView {
    // MARK: - Attachments & Quick Look

    static let importerTypes: [UTType] = [
        .pdf, .png, .jpeg, .gif, .webP, .plainText, .commaSeparatedText, .json, .zip, .data,
    ]

    func handleFileImport(_ result: Result<[URL], any Error>) {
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
                    contentType: ccChatComposerAttachmentMimeType(filename: name),
                    data: data,
                    localURL: url
                ))
            }
            handleIncomingFiles(incoming)
        }
    }

    func handleIncomingFiles(_ incoming: [ChatComposerIncomingFile]) {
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

    func previewAttachment(_ item: ChatComposerAttachment) {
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

    func loadDraft(for id: String?) {
        if let saved = draftStore.load(chatId: id) {
            contextChips = saved.chips
            setDraftProgrammatically(saved.text, save: false)
        } else {
            contextChips = []
            setDraftProgrammatically("", cursorUTF16: 0, save: false)
        }
    }

    /// Runs after `loadDraft` on appear, so a saved draft can't overwrite the prefill.
    func applyPrefill() {
        guard let prefill else { return }
        setDraftProgrammatically(ccChatComposerMergePrefill(prefill: prefill.text, draft: editor.text), save: false)
        saveDraftImmediately(for: chatId)
        onPrefillApplied?(prefill.token)
        // The text view may not be in a window yet on first appear.
        DispatchQueue.main.async { editor.focus() }
    }

    func focusComposerIfEligible() {
        guard !inline, autoFocusOnSwitch, session?.archived != true, context.isActiveTab else { return }
        DispatchQueue.main.async {
            guard context.isActiveTab, session?.archived != true else { return }
            guard let win = context.window()?.window, win.isKeyWindow, win.attachedSheet == nil else { return }
            editor.focus()
        }
    }

    func syncFollowupsWatch() {
        stopWatchingFollowups()
        guard let req = followupsRequest else { return }
        context.store.observe(req)
        context.store.load(req)
        watchedFollowupsKey = req.key
    }

    func stopWatchingFollowups() {
        if let key = watchedFollowupsKey {
            context.store.stopObserving(key)
            watchedFollowupsKey = nil
        }
    }

    func sendFollowupNow(_ body: String) async -> String? {
        await onSend(ChatComposerSubmission(
            body: body,
            mode: isRunning ? .interrupt : .send,
            attachmentIds: [],
            contextRefs: nil,
            research: false
        ))
    }

    func editFollowupInComposer(_ body: String) {
        let merged = ccChatFollowupMergeIntoDraft(body: body, existingDraft: editor.text)
        setDraftProgrammatically(merged, save: false)
        saveDraftImmediately(for: chatId)
        sendModeWhileRunning = .queue
        DispatchQueue.main.async { editor.focus() }
    }

    func scheduleDraftSave(for id: String?) {
        draftSaveTask?.cancel()
        let snapshot = ChatComposerDraft(text: editor.text, chips: contextChips)
        let store = draftStore
        draftSaveTask = Task {
            try? await Task.sleep(for: .milliseconds(300))
            guard !Task.isCancelled else { return }
            store.save(snapshot, chatId: id)
        }
    }

    func saveDraftImmediately(for id: String?) {
        draftSaveTask?.cancel()
        draftSaveTask = nil
        draftStore.save(ChatComposerDraft(text: editor.text, chips: contextChips), chatId: id)
    }

    // MARK: - Dictation

    func startDictation() {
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

    func stopAndCommitDictation() {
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

    func cancelDictation() {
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

    func applyDictatedTranscript(_ spoken: String, save: Bool) {
        guard let anchor = dictationAnchor else { return }
        let composed = ChatComposerDictationLogic.compose(anchor: anchor, spoken: spoken)
        isApplyingDictation = true
        lastDictatedText = composed.text
        setDraftProgrammatically(composed.text, cursorUTF16: composed.cursorUTF16, save: save)
        isApplyingDictation = false
    }

    func compareOptions() -> [ChatCompareOption] {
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

    func mergedRepositoryNames() -> [API.RepositoryEntry] {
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

    static func repoShortName(_ url: String) -> String {
        let trimmed = url.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
            .replacingOccurrences(of: ".git", with: "")
        let parts = trimmed.split(separator: "/")
        if parts.count >= 2 { return "\(parts[parts.count - 2])/\(parts[parts.count - 1])" }
        return trimmed
    }
}

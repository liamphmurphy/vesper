import Foundation
import Testing
import VesperCore
@testable import Vesper

@Suite("EditorDraftSafety")
struct EditorDraftSafetyTests {
    // MARK: - Knowledge Editor Version Sync & Disappear Flush

    @Test("KnowledgeEditorVersionSync ignores identical version IDs")
    func knowledgeVersionSyncIgnoresSameVersion() {
        #expect(
            KnowledgeEditorVersionSync.resolveRemoteVersionChange(
                currentVersionId: "v1",
                incomingVersionId: "v1",
                hasUnsavedChanges: false
            ) == .ignore
        )
        #expect(
            KnowledgeEditorVersionSync.resolveRemoteVersionChange(
                currentVersionId: "v1",
                incomingVersionId: "v1",
                hasUnsavedChanges: true
            ) == .ignore
        )
    }

    @Test("KnowledgeEditorVersionSync adopts remote version when editor is clean")
    func knowledgeVersionSyncAdoptsRemoteWhenClean() {
        #expect(
            KnowledgeEditorVersionSync.resolveRemoteVersionChange(
                currentVersionId: "v1",
                incomingVersionId: "v2",
                hasUnsavedChanges: false
            ) == .adoptRemote(versionId: "v2")
        )
    }

    @Test("KnowledgeEditorVersionSync pins currentVersionId and flags conflict when editor is dirty")
    func knowledgeVersionSyncPinsBaseVersionWhenDirty() {
        #expect(
            KnowledgeEditorVersionSync.resolveRemoteVersionChange(
                currentVersionId: "v1",
                incomingVersionId: "v2",
                hasUnsavedChanges: true
            ) == .flagConflict(pinnedVersionId: "v1", remoteVersionId: "v2")
        )
    }

    @Test("KnowledgeEditorVersionSync builds flush payload on disappear only when dirty and not saving")
    func knowledgePendingDisappearFlush() {
        let payload = KnowledgeEditorVersionSync.pendingDisappearFlush(
            pageId: "page-1",
            serializedBody: "Updated draft",
            lastSavedMarkdown: "Original",
            hasUnsavedChanges: true,
            isDocumentDirty: true,
            isSavingInFlight: false,
            baseVersionId: "v1"
        )
        #expect(
            payload == KnowledgeEditorVersionSync.PendingSavePayload(
                pageId: "page-1",
                bodyMd: "Updated draft",
                baseVersionId: "v1"
            )
        )

        // Do not double-save if saveNow() is already in flight.
        #expect(
            KnowledgeEditorVersionSync.pendingDisappearFlush(
                pageId: "page-1",
                serializedBody: "Updated draft",
                lastSavedMarkdown: "Original",
                hasUnsavedChanges: true,
                isDocumentDirty: true,
                isSavingInFlight: true,
                baseVersionId: "v1"
            ) == nil
        )

        // Do not flush when clean or unchanged.
        #expect(
            KnowledgeEditorVersionSync.pendingDisappearFlush(
                pageId: "page-1",
                serializedBody: "Original",
                lastSavedMarkdown: "Original",
                hasUnsavedChanges: false,
                isDocumentDirty: false,
                isSavingInFlight: false,
                baseVersionId: "v1"
            ) == nil
        )
        #expect(
            KnowledgeEditorVersionSync.pendingDisappearFlush(
                pageId: "page-1",
                serializedBody: "Original",
                lastSavedMarkdown: "Original",
                hasUnsavedChanges: true,
                isDocumentDirty: true,
                isSavingInFlight: false,
                baseVersionId: "v1"
            ) == nil
        )

        // Do not auto-flush when a remote conflict banner is active.
        #expect(
            KnowledgeEditorVersionSync.pendingDisappearFlush(
                pageId: "page-1",
                serializedBody: "Updated draft",
                lastSavedMarkdown: "Original",
                hasUnsavedChanges: true,
                isDocumentDirty: true,
                isSavingInFlight: false,
                baseVersionId: "v1",
                hasRemoteConflict: true
            ) == nil
        )
    }

    // MARK: - Recorder Scratchpad Flush

    @Test("RecorderScratchpadFlush flushes dirty debounced notes on navigation or selection switch")
    func recorderScratchpadFlushWhenDirty() {
        let payload = RecorderScratchpadFlush.pendingFlush(
            recordingId: "rec-1",
            draft: "- Follow up with design",
            persistedNotes: "",
            saveState: .saving,
            hasPendingSaveTask: true
        )
        #expect(
            payload == RecorderScratchpadFlush.Payload(
                recordingId: "rec-1",
                notesMd: "- Follow up with design"
            )
        )

        // Clearing previously saved notes still flushes the empty string.
        let cleared = RecorderScratchpadFlush.pendingFlush(
            recordingId: "rec-1",
            draft: "",
            persistedNotes: "Old note",
            saveState: .saving,
            hasPendingSaveTask: true
        )
        #expect(
            cleared == RecorderScratchpadFlush.Payload(
                recordingId: "rec-1",
                notesMd: ""
            )
        )

        // Previous save error retries flush on navigation.
        let retryOnError = RecorderScratchpadFlush.pendingFlush(
            recordingId: "rec-1",
            draft: "Unsaved note",
            persistedNotes: "Unsaved note",
            saveState: .error,
            hasPendingSaveTask: false
        )
        #expect(
            retryOnError == RecorderScratchpadFlush.Payload(
                recordingId: "rec-1",
                notesMd: "Unsaved note"
            )
        )
    }

    @Test("RecorderScratchpadFlush skips clean, already-saved, or unattached drafts")
    func recorderScratchpadFlushSkipsWhenCleanOrSaved() {
        #expect(
            RecorderScratchpadFlush.pendingFlush(
                recordingId: "rec-1",
                draft: "Same notes",
                persistedNotes: "Same notes",
                saveState: .idle,
                hasPendingSaveTask: false
            ) == nil
        )
        #expect(
            RecorderScratchpadFlush.pendingFlush(
                recordingId: "rec-1",
                draft: "Live notes",
                persistedNotes: nil,
                saveState: .saved,
                hasPendingSaveTask: false
            ) == nil
        )
        #expect(
            RecorderScratchpadFlush.pendingFlush(
                recordingId: nil,
                draft: "Orphan notes",
                persistedNotes: nil,
                saveState: .saving,
                hasPendingSaveTask: true
            ) == nil
        )
        #expect(
            RecorderScratchpadFlush.pendingFlush(
                recordingId: "",
                draft: "Orphan notes",
                persistedNotes: nil,
                saveState: .saving,
                hasPendingSaveTask: true
            ) == nil
        )
    }

    // MARK: - Mail Draft Dirty Flush

    private func makeDraft(
        id: String = "draft-1",
        to: [String] = ["alice@example.com"],
        cc: [String] = [],
        bcc: [String] = [],
        subject: String = "Original subject",
        bodyText: String = "Original body"
    ) throws -> MailDraft {
        let payload: [String: Any] = [
            "id": id,
            "workspace_id": "ws-1",
            "user_id": "u-1",
            "session_id": "sess-1",
            "persona_id": "p-1",
            "to": to,
            "cc": cc,
            "bcc": bcc,
            "subject": subject,
            "body_text": bodyText,
            "in_reply_to": "<msg-1@example.com>",
            "references_hdr": "<msg-1@example.com>",
            "thread_folder": "INBOX",
            "thread_uid": 42,
            "status": "pending_approval",
            "reason": "Follow-up",
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z",
        ]
        let data = try JSONSerialization.data(withJSONObject: payload)
        return try JSONDecoder().decode(MailDraft.self, from: data)
    }

    @Test("MailDraftDirtyFlush returns nil when composer and inline edits match persisted draft")
    func mailDraftDirtyFlushSkipsCleanDraft() throws {
        let draft = try makeDraft()
        let fields = MailDraftDirtyFlush.EditorFields(
            to: "alice@example.com",
            cc: "",
            bcc: "",
            subject: "Original subject",
            bodyText: "Original body"
        )
        let input = MailDraftDirtyFlush.pendingUpdateInput(
            for: draft,
            selectedDraftId: draft.id,
            editorFields: fields,
            pendingBodyEdit: "Original body"
        )
        #expect(input == nil)
    }

    @Test("MailDraftDirtyFlush captures dirty composer recipients, subject, and body before send/approve")
    func mailDraftDirtyFlushCapturesComposerEdits() throws {
        let draft = try makeDraft()
        let fields = MailDraftDirtyFlush.EditorFields(
            to: "bob@example.com, carol@example.com",
            cc: "cc@example.com",
            bcc: "bcc@example.com",
            subject: "Updated subject",
            bodyText: "Updated body"
        )
        let input = MailDraftDirtyFlush.pendingUpdateInput(
            for: draft,
            selectedDraftId: draft.id,
            editorFields: fields,
            pendingBodyEdit: nil
        )
        #expect(input != nil)
        #expect(input?.to == ["bob@example.com", "carol@example.com"])
        #expect(input?.cc == ["cc@example.com"])
        #expect(input?.bcc == ["bcc@example.com"])
        #expect(input?.subject == "Updated subject")
        #expect(input?.bodyText == "Updated body")
        #expect(input?.inReplyTo == "<msg-1@example.com>")
        #expect(input?.threadFolder == "INBOX")
        #expect(input?.threadUid == 42)
    }

    @Test("MailDraftDirtyFlush captures inline pending-strip body edits for non-selected and selected drafts")
    func mailDraftDirtyFlushCapturesInlineEdits() throws {
        let draft = try makeDraft()
        let inlineOnly = MailDraftDirtyFlush.pendingUpdateInput(
            for: draft,
            selectedDraftId: "other-draft",
            editorFields: MailDraftDirtyFlush.EditorFields(
                to: "other@example.com",
                cc: "",
                bcc: "",
                subject: "Other",
                bodyText: "Other body"
            ),
            pendingBodyEdit: "Inline edited body",
            preferInlineBody: true
        )
        #expect(inlineOnly != nil)
        #expect(inlineOnly?.to == ["alice@example.com"])
        #expect(inlineOnly?.subject == "Original subject")
        #expect(inlineOnly?.bodyText == "Inline edited body")

        let preferredInline = MailDraftDirtyFlush.pendingUpdateInput(
            for: draft,
            selectedDraftId: draft.id,
            editorFields: MailDraftDirtyFlush.EditorFields(
                to: "alice@example.com",
                cc: "",
                bcc: "",
                subject: "Original subject",
                bodyText: "Original body"
            ),
            pendingBodyEdit: "Inline override body",
            preferInlineBody: true
        )
        #expect(preferredInline?.bodyText == "Inline override body")
    }

    // MARK: - Recorder Lifecycle Cleanup

    @MainActor
    @Test("RecorderLifecycleCleanup tears down all engine callbacks to break retain cycles")
    func recorderLifecycleClearsCallbacks() {
        let engine = MeetingAudioCaptureEngine()
        engine.onFinalSegment = { _ in }
        engine.onRetractSegments = { _ in }
        engine.onRelabelSegments = { _ in }

        RecorderLifecycleCleanup.tearDownCallbacks(on: engine)

        #expect(engine.onFinalSegment == nil)
        #expect(engine.onRetractSegments == nil)
        #expect(engine.onRelabelSegments == nil)
    }

    @MainActor
    @Test("RecorderLifecycleCleanup stops orphaned capture and removes temporary audio file on failed create")
    func recorderLifecycleCleansUpOrphanedCapture() async throws {
        let tempURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-orphan-recording-\(UUID().uuidString).m4a")
        try Data("audio-bytes".utf8).write(to: tempURL)
        #expect(FileManager.default.fileExists(atPath: tempURL.path))

        var stopCalled = false
        await RecorderLifecycleCleanup.cleanupOrphanedCapture(stopEngine: {
            stopCalled = true
            return tempURL
        })

        #expect(stopCalled)
        #expect(!FileManager.default.fileExists(atPath: tempURL.path))
    }

    @Test("RecorderLifecycleCleanup avoids double-stopping on disappear when stopRecording is already in flight")
    func recorderLifecyclePreventsDoubleStop() {
        #expect(RecorderLifecycleCleanup.shouldStopOnDisappear(isRecording: true, isSavingRecording: false))
        #expect(!RecorderLifecycleCleanup.shouldStopOnDisappear(isRecording: true, isSavingRecording: true))
        #expect(!RecorderLifecycleCleanup.shouldStopOnDisappear(isRecording: false, isSavingRecording: false))
        #expect(!RecorderLifecycleCleanup.shouldStopOnDisappear(isRecording: false, isSavingRecording: true))
    }
}

import Foundation
import Testing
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
}

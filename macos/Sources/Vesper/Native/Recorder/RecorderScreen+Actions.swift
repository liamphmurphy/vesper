import Foundation
import SwiftUI
import VesperCore

extension RecorderScreen {
    // MARK: - Recording Lifecycle Actions

    func startRecording() async {
        guard let client = context.store.client else {
            context.showToast(ToastItemModel(id: "recorder.unauth", title: APIError.unauthorized.userMessage, tone: .error))
            return
        }

        player.stop()
        pendingSegments = []
        lastCopilotSegmentCount = 0
        copilotHints = []
        copilotLastQuery = ""
        syncScratchpad(from: "")

        let started = await engine.start(captureSystemAudio: captureSystemAudio)
        guard started else { return }

        let title = draftTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        let effectiveTitle = title.isEmpty ? defaultRecordingTitle() : title
        if draftTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            draftTitle = effectiveTitle
        }

        do {
            let created = try await client.send(
                RecordingsAPI.create(
                    title: effectiveTitle,
                    sourceKind: sourceKind.rawValue,
                    hasSystemAudio: engine.systemAudioEnabled,
                    calendarEventId: linkedCalendarEventId,
                    notesMd: scratchpadDraft.isEmpty ? nil : scratchpadDraft,
                    autoDetected: autoDetectedSession,
                    diarizationStatus: "live"
                )
            )
            activeRecordingId = created.id
            recordings.insert(created, at: 0)
            selectedId = created.id
            selectedRecording = created
            copilotHints = created.copilotContext
            // Kick off an initial context fetch if linked to a calendar event or titled meeting.
            if linkedCalendarEventId != nil || !effectiveTitle.isEmpty {
                Task { await queryCopilotContext(recordingId: created.id, explicitQuery: nil) }
            }
        } catch {
            await RecorderLifecycleCleanup.cleanupOrphanedCapture(stopEngine: {
                await engine.stop()
            })
            activeRecordingId = nil
            pendingSegments = []
            lastCopilotSegmentCount = 0
            copilotHints = []
            copilotLastQuery = ""
            pulseActive = false
            context.showToast(
                ToastItemModel(
                    id: "recorder.create.err",
                    title: "Couldn't create recording entry",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    func stopRecording() async {
        savingRecording = true
        defer { savingRecording = false }

        copilotAutoTask?.cancel()
        copilotAutoTask = nil
        scratchpadSaveTask?.cancel()
        scratchpadSaveTask = nil

        let fileURL = await engine.stop()
        let capturedClusters = engine.currentSpeakerClusters()
        let finalDurationMs = engine.elapsedMs
        let allSegments = engine.liveSegments

        guard let client = context.store.client, let recId = activeRecordingId else {
            return
        }
        activeRecordingId = nil

        if !capturedClusters.isEmpty {
            cachedClustersByRecording[recId] = capturedClusters
        }

        do {
            // 1. Flush private scratchpad notes if non-empty
            if !scratchpadDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                let withNotes = try await client.send(
                    RecordingsAPI.upsertNotes(id: recId, notesMd: scratchpadDraft, append: false)
                )
                applyUpdatedRecording(withNotes)
                scratchpadSaveState = .saved
            }

            // 2. Flush all finalized segments
            if !allSegments.isEmpty {
                let withSegs = try await client.send(
                    RecordingsAPI.appendSegments(id: recId, segments: allSegments, replace: true)
                )
                applyUpdatedRecording(withSegs)
            }

            // 3. Upload local audio file
            if let fileURL {
                let withAudio = try await engine.uploadAudio(fileURL: fileURL, recordingId: recId, client: client)
                applyUpdatedRecording(withAudio)
                try? FileManager.default.removeItem(at: fileURL)
            }

            // 4. Mark recording ready with final duration
            let finalized = try await client.send(
                RecordingsAPI.update(
                    id: recId,
                    status: RecordingStatus.ready.rawValue,
                    durationMs: finalDurationMs
                )
            )
            applyUpdatedRecording(finalized)
            showingCapture = false
            draftTitle = ""
            linkedCalendarEventId = nil
            autoDetectedSession = false
            pendingSegments = []
            context.showToast(
                ToastItemModel(
                    id: "recorder.saved.\(recId)",
                    title: "Recording saved",
                    description: "\(finalized.segments.count) transcript segments captured locally.",
                    tone: .success
                )
            )
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "recorder.save.err",
                    title: "Couldn't finish saving recording",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    func handleLiveSegment(_ segment: RecordingTranscriptSegment) {
        pendingSegments.append(segment)
        if let recId = activeRecordingId {
            scheduleLiveCopilotRefresh(recordingId: recId)
        }
        guard pendingSegments.count >= 4,
              let recId = activeRecordingId,
              let client = context.store.client
        else { return }
        let batch = pendingSegments
        pendingSegments = []
        Task {
            if let updated = try? await client.send(RecordingsAPI.appendSegments(id: recId, segments: batch)) {
                applyUpdatedRecording(updated)
            }
        }
    }

    func handleRetractedSegments(_ ids: [String]) {
        guard !ids.isEmpty else { return }
        let idSet = Set(ids)
        let beforeCount = pendingSegments.count
        pendingSegments.removeAll { idSet.contains($0.id) }
        // If any retracted bleed segment had already been flushed in an earlier batch,
        // replace the live server snapshot so the in-progress recording stays clean.
        if beforeCount - pendingSegments.count < ids.count,
           let recId = activeRecordingId,
           let client = context.store.client
        {
            let snapshot = engine.liveSegments
            pendingSegments = []
            Task {
                if let updated = try? await client.send(
                    RecordingsAPI.appendSegments(id: recId, segments: snapshot, replace: true)
                ) {
                    applyUpdatedRecording(updated)
                }
            }
        }
    }

    func handleRelabeledSegments(_ snapshot: [RecordingTranscriptSegment]) {
        guard !snapshot.isEmpty else { return }
        let byID = Dictionary(uniqueKeysWithValues: snapshot.map { ($0.id, $0) })
        var updatedPendingOnly = true
        for idx in pendingSegments.indices {
            if let updated = byID[pendingSegments[idx].id] {
                pendingSegments[idx] = updated
            }
        }
        let pendingIDs = Set(pendingSegments.map(\.id))
        if snapshot.contains(where: { !pendingIDs.contains($0.id) }) {
            updatedPendingOnly = false
        }
        guard !updatedPendingOnly,
              let recId = activeRecordingId,
              let client = context.store.client
        else { return }
        pendingSegments = []
        Task {
            if let updated = try? await client.send(
                RecordingsAPI.appendSegments(id: recId, segments: snapshot, replace: true)
            ) {
                applyUpdatedRecording(updated)
            }
        }
    }

    // MARK: - Private Scratchpad Auto-Save

    func syncScratchpad(from notesMd: String) {
        isSyncingScratchpadFromModel = true
        scratchpadDraft = notesMd
        scratchpadSaveState = .idle
        isSyncingScratchpadFromModel = false
    }

    func scheduleScratchpadSave(recordingId: String?, text: String) {
        guard let recId = recordingId else { return }
        scratchpadSaveTask?.cancel()
        scratchpadSaveState = .saving
        scratchpadSaveTask = Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(850))
            guard !Task.isCancelled else { return }
            await saveScratchpad(recordingId: recId, text: text)
        }
    }

    private func saveScratchpad(recordingId: String, text: String) async {
        guard let client = context.store.client else {
            scratchpadSaveState = .error
            return
        }
        do {
            let updated = try await client.send(
                RecordingsAPI.upsertNotes(id: recordingId, notesMd: text, append: false)
            )
            applyUpdatedRecording(updated)
            scratchpadSaveState = .saved
        } catch is CancellationError {
            return
        } catch {
            scratchpadSaveState = .error
        }
    }

    // MARK: - Live Context Whisperer Queries

    private func scheduleLiveCopilotRefresh(recordingId: String) {
        guard copilotAutoTask == nil else { return }
        copilotAutoTask = Task { @MainActor in
            try? await Task.sleep(for: .seconds(12))
            copilotAutoTask = nil
            guard !Task.isCancelled, engine.isRecording, activeRecordingId == recordingId else { return }
            let count = engine.liveSegments.count
            guard count > lastCopilotSegmentCount else { return }
            lastCopilotSegmentCount = count
            let tailText = engine.liveSegments.suffix(4).map(\.text).joined(separator: " ")
            await queryCopilotContext(recordingId: recordingId, explicitQuery: nil, recentTranscript: tailText)
        }
    }

    func queryCopilotContext(
        recordingId: String,
        explicitQuery: String?,
        recentTranscript: String? = nil
    ) async {
        guard let client = context.store.client else { return }
        copilotLoading = true
        defer { copilotLoading = false }
        do {
            let res = try await client.send(
                RecordingsAPI.fetchCopilotContext(
                    id: recordingId,
                    query: explicitQuery,
                    recentTranscript: recentTranscript,
                    limit: 8
                )
            )
            copilotHints = res.hints
            copilotLastQuery = res.query
            if var rec = selectedRecording, rec.id == recordingId {
                rec.copilotContext = res.hints
                applyUpdatedRecording(rec)
            }
        } catch is CancellationError {
            return
        } catch {
            if explicitQuery != nil {
                context.showToast(
                    ToastItemModel(
                        id: "recorder.copilot.err",
                        title: "Couldn't recall context",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    // MARK: - Speaker & Voiceprint Matching

    func openSpeakerMatcher() {
        showingSpeakerMatcher = true
        Task { await loadVoiceprints() }
    }

    func activeRecordingForSheet() -> MeetingRecording? {
        if engine.isRecording, let id = activeRecordingId {
            return recordings.first(where: { $0.id == id }) ?? selectedRecording
        }
        return selectedRecording
    }

    func speakerClustersForSheet(recording: MeetingRecording) -> [SpeakerClusterInput] {
        var byLabel: [String: SpeakerClusterInput] = [:]
        var orderedLabels: [String] = []

        let acousticClusters = engine.isRecording && activeRecordingId == recording.id
            ? engine.currentSpeakerClusters()
            : (cachedClustersByRecording[recording.id] ?? [])

        for cluster in acousticClusters {
            byLabel[cluster.clusterLabel] = cluster
            orderedLabels.append(cluster.clusterLabel)
        }

        let segments = (engine.isRecording && activeRecordingId == recording.id)
            ? engine.liveSegments
            : recording.segments
        for speaker in RecordingsLogic.uniqueSpeakers(in: segments) {
            let trimmed = speaker.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty,
                  trimmed.lowercased() != "me",
                  !OnDeviceSpeakerDiarizer.isOverlapLabel(trimmed)
            else { continue }
            if byLabel[trimmed] == nil {
                byLabel[trimmed] = SpeakerClusterInput(clusterLabel: trimmed)
                orderedLabels.append(trimmed)
            }
        }

        return orderedLabels.compactMap { byLabel[$0] }
    }

    private func loadVoiceprints() async {
        guard let client = context.store.client else { return }
        loadingVoiceprints = true
        defer { loadingVoiceprints = false }
        do {
            let res = try await client.send(RecordingsAPI.listVoiceprints())
            voiceprints = res.voiceprints
        } catch {
            // Keep existing list on transient error.
        }
    }

    func runMatchSpeakers(recording: MeetingRecording, clusters: [SpeakerClusterInput]) async {
        guard let client = context.store.client, !clusters.isEmpty else { return }
        matchingSpeakers = true
        defer { matchingSpeakers = false }
        do {
            let res = try await client.send(
                RecordingsAPI.matchSpeakers(
                    id: recording.id,
                    clusters: clusters,
                    attendeeHints: recording.attendees.isEmpty ? nil : recording.attendees,
                    threshold: engine.diarizationSettings.similarityThreshold
                )
            )
            applyUpdatedRecording(res.recording)
            await loadVoiceprints()
            let matchedCount = res.matches.filter { $0.source != "unmatched" }.count
            let enrolledCount = res.matches.filter(\.enrolled).count
            var detail = "\(matchedCount) of \(res.matches.count) speaker\(res.matches.count == 1 ? "" : "s") matched."
            if enrolledCount > 0 {
                detail += " Saved \(enrolledCount) voiceprint\(enrolledCount == 1 ? "" : "s")."
            }
            context.showToast(
                ToastItemModel(
                    id: "recorder.match.\(recording.id)",
                    title: "Speakers updated",
                    description: detail,
                    tone: .success
                )
            )
            showingSpeakerMatcher = false
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "recorder.match.err",
                    title: "Couldn't match speakers",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    func deleteVoiceprint(id: String) async {
        guard let client = context.store.client else { return }
        do {
            _ = try await client.send(RecordingsAPI.deleteVoiceprint(id: id))
            voiceprints.removeAll { $0.id == id }
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "recorder.vp.del.err",
                    title: "Couldn't delete voiceprint",
                    description: (error as? APIError)?.userMessage,
                    tone: .error
                )
            )
        }
    }

    // MARK: - Commitments & Fused Knowledge Export

    func runExtractCommitments(_ recording: MeetingRecording) async {
        guard let client = context.store.client else { return }
        extractingCommitments = true
        defer { extractingCommitments = false }
        do {
            let res = try await client.send(
                RecordingsAPI.extractCommitments(id: recording.id, createReminders: true)
            )
            applyUpdatedRecording(res.recording)
            let desc: String = {
                if res.addedCount == 0 {
                    return "No new commitments found in notes or transcript."
                }
                let remText = res.remindersCreated.isEmpty
                    ? ""
                    : " Synced \(res.remindersCreated.count) to Reminders."
                return "Added \(res.addedCount) commitment\(res.addedCount == 1 ? "" : "s").\(remText)"
            }()
            context.showToast(
                ToastItemModel(
                    id: "recorder.commitments.\(recording.id)",
                    title: "Commitments extracted",
                    description: desc,
                    tone: .success
                )
            )
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "recorder.commitments.err",
                    title: "Couldn't extract commitments",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    func runFuseExport(_ recording: MeetingRecording) async {
        guard let client = context.store.client else { return }
        fusingExport = true
        defer { fusingExport = false }
        do {
            // Flush any pending scratchpad edits before fusing so notes are included.
            if scratchpadSaveState == .saving {
                scratchpadSaveTask?.cancel()
                await saveScratchpad(recordingId: recording.id, text: scratchpadDraft)
            }
            let res = try await client.send(
                RecordingsAPI.fuseExport(id: recording.id, syncReminders: true)
            )
            applyUpdatedRecording(res.recording)
            if !res.pageId.isEmpty {
                exportedPageIds[recording.id] = res.pageId
            }
            var desc = res.path
            if !res.remindersCreated.isEmpty {
                desc += " \u{00B7} \(res.remindersCreated.count) reminder\(res.remindersCreated.count == 1 ? "" : "s") synced"
            }
            context.showToast(
                ToastItemModel(
                    id: "recorder.fuse.\(recording.id)",
                    title: res.created ? "Fused & exported to Knowledge" : "Updated fused Knowledge page",
                    description: desc,
                    tone: .success
                )
            )
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "recorder.fuse.err",
                    title: "Couldn't fuse & export to Knowledge",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    // MARK: - API Calls

    func loadRecordings() async {
        loadingList = true
        listError = nil
        guard let client = context.store.client else {
            listError = APIError.unauthorized.userMessage
            loadingList = false
            return
        }
        do {
            let res = try await client.send(RecordingsAPI.list(limit: 100))
            recordings = res.recordings
            if selectedId == nil, let first = res.recordings.first {
                selectedId = first.id
                selectedRecording = first
                syncScratchpad(from: first.notesMd)
                copilotHints = first.copilotContext
            }
            loadingList = false
        } catch is CancellationError {
            return
        } catch {
            listError = (error as? APIError)?.userMessage ?? error.localizedDescription
            loadingList = false
        }
    }

    func loadRecordingDetail(id: String) async {
        guard let client = context.store.client else { return }
        do {
            let loaded = try await client.send(RecordingsAPI.get(id: id))
            guard selectedId == id else { return }
            applyUpdatedRecording(loaded)
            if !engine.isRecording {
                syncScratchpad(from: loaded.notesMd)
                copilotHints = loaded.copilotContext
            }
        } catch {
            // Keep list preview if detail refresh fails.
        }
    }

    func runSearch() async {
        let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else {
            searchHits = []
            searching = false
            return
        }
        guard let client = context.store.client else { return }
        searching = true
        try? await Task.sleep(for: .milliseconds(220))
        guard !Task.isCancelled else { return }
        do {
            let res = try await client.send(RecordingsAPI.search(query: q, limit: 30))
            guard !Task.isCancelled else { return }
            searchHits = res.hits
            searching = false
        } catch is CancellationError {
            return
        } catch {
            searching = false
        }
    }

    func applySpeakerRename(recording: MeetingRecording, from: String, to: String) async {
        let cleanTo = to.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanTo.isEmpty, cleanTo != from, let client = context.store.client else {
            renamingSpeaker = nil
            return
        }
        savingRename = true
        defer { savingRename = false }
        do {
            let updated = try await client.send(
                RecordingsAPI.update(id: recording.id, speakerMap: [from: cleanTo])
            )
            applyUpdatedRecording(updated)
            renamingSpeaker = nil
            renameDraft = ""
            context.showToast(
                ToastItemModel(id: "recorder.rename", title: "Renamed \(from) \u{2192} \(cleanTo)", tone: .success)
            )
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "recorder.rename.err",
                    title: "Couldn't rename speaker",
                    description: (error as? APIError)?.userMessage,
                    tone: .error
                )
            )
        }
    }

    func toggleActionItem(_ item: RecordingActionItem, in recording: MeetingRecording) async {
        guard let client = context.store.client else { return }
        var items = recording.actionItems
        guard let idx = items.firstIndex(where: { $0.id == item.id }) else { return }
        items[idx].done.toggle()
        do {
            let updated = try await client.send(RecordingsAPI.update(id: recording.id, actionItems: items))
            applyUpdatedRecording(updated)
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "recorder.action.err",
                    title: "Couldn't update action item",
                    description: (error as? APIError)?.userMessage,
                    tone: .error
                )
            )
        }
    }

    func addActionItem(to recording: MeetingRecording) async {
        let text = newActionItemText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, let client = context.store.client else { return }
        var items = recording.actionItems
        items.append(RecordingActionItem(id: UUID().uuidString, text: text, owner: "", done: false))
        newActionItemText = ""
        do {
            let updated = try await client.send(RecordingsAPI.update(id: recording.id, actionItems: items))
            applyUpdatedRecording(updated)
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "recorder.addaction.err",
                    title: "Couldn't add action item",
                    description: (error as? APIError)?.userMessage,
                    tone: .error
                )
            )
        }
    }

    func deleteRecording(_ recording: MeetingRecording) async {
        guard let client = context.store.client else { return }
        do {
            _ = try await client.send(RecordingsAPI.delete(id: recording.id))
            recordings.removeAll { $0.id == recording.id }
            if selectedId == recording.id {
                player.stop()
                selectedId = recordings.first?.id
                selectedRecording = recordings.first
            }
            context.showToast(ToastItemModel(id: "recorder.del.\(recording.id)", title: "Recording deleted", tone: .success))
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "recorder.del.err",
                    title: "Couldn't delete recording",
                    description: (error as? APIError)?.userMessage,
                    tone: .error
                )
            )
        }
    }

    func askPersonaToSummarize(_ recording: MeetingRecording) {
        let prompt = RecordingsLogic.summarizePrompt(for: recording)
        context.copyToClipboard(prompt)
        if let win = context.window() {
            win.openCompanionChat(win.companionChatId)
            context.showToast(
                ToastItemModel(
                    id: "recorder.summarize.\(recording.id)",
                    title: "Summary prompt copied for Chat",
                    description: "Paste into Companion Chat to summarize \"\(recording.title)\".",
                    tone: .success
                )
            )
        } else {
            context.navigate("/chat?new")
            context.showToast(
                ToastItemModel(
                    id: "recorder.summarize.\(recording.id)",
                    title: "Summary prompt copied to clipboard",
                    tone: .success
                )
            )
        }
    }

    // MARK: - Playback

    func togglePlayback(for recording: MeetingRecording) async {
        if player.loadedRecordingId == recording.id && player.isLoaded {
            player.togglePlayPause()
            return
        }
        guard let client = context.store.client else { return }
        await player.loadAndPlay(recordingId: recording.id, client: client)
    }

    func seekAndPlay(recording: MeetingRecording, toMs: Int64) async {
        let seconds = Double(max(0, toMs)) / 1000.0
        if player.loadedRecordingId == recording.id && player.isLoaded {
            player.seek(to: seconds)
            if !player.isPlaying {
                player.togglePlayPause()
            }
            return
        }
        guard let client = context.store.client else { return }
        await player.loadAndPlay(recordingId: recording.id, client: client, startAt: seconds)
    }

    // MARK: - Helpers

    static func liveCaptureStatusLabel(systemAudioEnabled: Bool) -> String {
        systemAudioEnabled ? "Mic (Me) + Diarized System Audio" : "In-Person \u{00B7} Diarized Mic"
    }

    nonisolated static func validatePlayableAudio(data: Data, duration: TimeInterval) -> String? {
        if data.isEmpty {
            return "This recording has no audio data."
        }
        if !duration.isFinite || duration <= 0 {
            return "This recording's audio is empty and can't be played."
        }
        return nil
    }

    static func speakerClusterCountText(count: Int, systemAudioEnabled: Bool) -> String {
        if systemAudioEnabled {
            return "\(count) remote speaker\(count == 1 ? "" : "s")"
        }
        return "\(count) speaker\(count == 1 ? "" : "s")"
    }

    static func shouldShowScreenRecordingBanner(
        captureSystemAudio: Bool,
        screenCaptureAllowed: Bool,
        permissionNeeded: Bool
    ) -> Bool {
        permissionNeeded || (captureSystemAudio && !screenCaptureAllowed)
    }

    private func applyUpdatedRecording(_ updated: MeetingRecording) {
        if let idx = recordings.firstIndex(where: { $0.id == updated.id }) {
            recordings[idx] = updated
        } else {
            recordings.insert(updated, at: 0)
        }
        if selectedId == updated.id {
            selectedRecording = updated
        }
    }

    private func defaultRecordingTitle() -> String {
        let formatter = DateFormatter()
        formatter.dateFormat = "MMM d, HH:mm"
        return "\(sourceKind.label) \u{00B7} \(formatter.string(from: Date()))"
    }
}

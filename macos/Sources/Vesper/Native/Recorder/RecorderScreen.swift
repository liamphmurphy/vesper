import AppKit
import CoreGraphics
import SwiftUI
import VesperCore

/// Pure lifecycle cleanup helpers for `RecorderScreen` capture teardown and failed-start recovery.
enum RecorderLifecycleCleanup {
    /// Clears all engine callbacks that capture `RecorderScreen` state to prevent retain cycles
    /// when the view disappears.
    @MainActor
    static func tearDownCallbacks(on engine: MeetingAudioCaptureEngine) {
        engine.onFinalSegment = nil
        engine.onRetractSegments = nil
        engine.onRelabelSegments = nil
    }

    /// Returns `true` when `.onDisappear` should stop an active capture session without racing an
    /// in-flight `stopRecording()` call.
    nonisolated static func shouldStopOnDisappear(isRecording: Bool, isSavingRecording: Bool) -> Bool {
        isRecording && !isSavingRecording
    }

    /// Stops an orphaned capture session (e.g. when `RecordingsAPI.create` fails after
    /// `engine.start()` succeeded) and deletes any temporary local audio file left on disk.
    @MainActor
    static func cleanupOrphanedCapture(
        stopEngine: () async -> URL?,
        removeFile: (URL) -> Void = { try? FileManager.default.removeItem(at: $0) }
    ) async {
        if let orphanedURL = await stopEngine() {
            removeFile(orphanedURL)
        }
    }
}

/// Pure draft-flush helper for `RecorderScreen`'s debounced private scratchpad.
enum RecorderScratchpadFlush {
    struct Payload: Equatable, Sendable {
        let recordingId: String
        let notesMd: String
    }

    /// Returns the outgoing scratchpad payload to flush before navigation or recording switch,
    /// or `nil` when there are no unsaved edits for `recordingId`.
    nonisolated static func pendingFlush(
        recordingId: String?,
        draft: String,
        persistedNotes: String?,
        saveState: RecorderScreen.ScratchpadSaveState,
        hasPendingSaveTask: Bool
    ) -> Payload? {
        guard let recordingId, !recordingId.isEmpty else { return nil }
        guard saveState != .saved else { return nil }
        let persisted = persistedNotes ?? ""
        let isDirty = draft != persisted
        guard isDirty || saveState == .error else { return nil }
        return Payload(recordingId: recordingId, notesMd: draft)
    }
}

/// Bot-Free Local Meeting Co-Pilot & Audio Recorder workbench (`/recorder`).
/// Uses the left native nav bar (`RecorderNav`) for capture entry, transcript search, and
/// recordings history, giving the main pane a Granola-style Co-Pilot workspace:
/// Private Scratchpad + Color-Coded Diarized Transcript + collapsible Live Context Whisperer rail,
/// Speaker & Voiceprint Matcher sheet, and 1-click Commitments → Reminders & Fused Knowledge Export.
struct RecorderScreen: View {
    @Environment(NativeScreenContext.self) var context
    @Environment(\.vesperTheme) var theme

    @State var engine = MeetingAudioCaptureEngine()
    @State var player = RecordingAudioPlayer()

    enum CaptureMode: String, CaseIterable, Identifiable {
        case callWithSystemAudio
        case inPersonMicOnly

        var id: String { rawValue }

        var capturesSystemAudio: Bool {
            self == .callWithSystemAudio
        }

        var label: String {
            switch self {
            case .callWithSystemAudio: return "Call / Desktop"
            case .inPersonMicOnly: return "In-Person / Mic Only"
            }
        }

        var symbolName: String {
            switch self {
            case .callWithSystemAudio: return "headphones"
            case .inPersonMicOnly: return "mic.fill"
            }
        }

        var subtitle: String {
            switch self {
            case .callWithSystemAudio:
                return "Mic as Me + System Audio diarized locally into Speaker 1, 2\u{2026}"
            case .inPersonMicOnly:
                return "Single room mic diarized locally into Speaker 1, 2, 3\u{2026} (all match voiceprints)"
            }
        }
    }

    // Capture form state
    @State var draftTitle = ""
    @State var sourceKind: RecordingSourceKind = .meeting
    @State private var captureMode: CaptureMode = .callWithSystemAudio
    @State var screenCaptureAllowed = CGPreflightScreenCaptureAccess()

    var captureSystemAudio: Bool {
        captureMode.capturesSystemAudio
    }
    @State var linkedCalendarEventId: String?
    @State var autoDetectedSession = false
    @State private var handledAutoStartKey: String?
    @State var activeRecordingId: String?
    @State var pendingSegments: [RecordingTranscriptSegment] = []
    @State var savingRecording = false
    @State var pulseActive = false
    @State var showingCapture = false

    // Library & search state
    @State var recordings: [MeetingRecording] = []
    @State var selectedId: String?
    @State var selectedRecording: MeetingRecording?
    @State var loadingList = true
    @State var listError: String?

    @State var searchQuery = ""
    @State var searchHits: [RecordingSearchHit] = []
    @State var searching = false
    @State var highlightedSegmentId: String?
    @State private var pendingHighlightSegmentId: String?

    // Private Scratchpad (Granola-style) state
    @State var scratchpadDraft = ""
    @State var scratchpadSaveState: ScratchpadSaveState = .idle
    @State var scratchpadSaveTask: Task<Void, Never>?
    @State var isSyncingScratchpadFromModel = false

    // Live Context Whisperer rail state
    @State var showCopilotRail = true
    @State var copilotHints: [RecordingCopilotHint] = []
    @State var copilotQueryDraft = ""
    @State var copilotLoading = false
    @State var copilotLastQuery = ""
    @State var copilotAutoTask: Task<Void, Never>?
    @State var lastCopilotSegmentCount = 0

    // Speaker & Voiceprint Matcher state
    @State var showingSpeakerMatcher = false
    @State var showingDiarizationTuning = false
    @State private var showingPreRecordTuning = false
    @State var voiceprints: [SpeakerVoiceprint] = []
    @State var loadingVoiceprints = false
    @State var matchingSpeakers = false
    @State var cachedClustersByRecording: [String: [SpeakerClusterInput]] = [:]

    // Detail interaction state
    @State var renamingSpeaker: String?
    @State var renameDraft = ""
    @State var savingRename = false
    @State var newActionItemText = ""
    @State var extractingCommitments = false
    @State var fusingExport = false
    @State var exportedPageIds: [String: String] = [:]

    enum ScratchpadSaveState: Equatable, Sendable {
        case idle
        case saving
        case saved
        case error
    }

    private var currentChrome: NativeChrome {
        var toolbar: [ShellToolbarItem] = [
            ShellToolbarItem(
                id: "recorder.copilot",
                label: showCopilotRail ? "Hide Context" : "Context Rail",
                icon: "sparkles",
                kind: .button,
                accent: showCopilotRail,
                showsLabel: true
            ),
            ShellToolbarItem(id: "recorder.refresh", label: "Refresh", icon: "refresh", kind: .button, accent: false, showsLabel: false),
        ]
        if !engine.isRecording && !showingCapture && selectedRecording != nil {
            toolbar.append(
                ShellToolbarItem(id: "recorder.new", label: "New Recording", icon: "mic", kind: .button, accent: false, showsLabel: true)
            )
        }
        toolbar.append(
            ShellToolbarItem(
                id: "recorder.toggle",
                label: engine.isRecording ? "Stop & Save" : "Start Recording",
                icon: engine.isRecording ? "stop" : "record",
                kind: .button,
                disabled: savingRecording,
                accent: true,
                showsLabel: true
            )
        )
        return NativeChrome(
            title: "Meeting Co-Pilot",
            subtitle: engine.isRecording
                ? "Recording locally \u{00B7} \(RecordingsLogic.formatDuration(ms: engine.elapsedMs))"
                : "Private scratchpad, on-device diarization & live context",
            toolbarItems: toolbar,
            navigator: RecorderNav.navModel(
                recordings: recordings,
                selectedId: showingCapture ? nil : selectedId,
                isRecording: engine.isRecording,
                savingRecording: savingRecording,
                elapsedMs: engine.elapsedMs,
                search: searchQuery,
                searchHits: searchHits,
                searching: searching,
                loading: loadingList
            )
        )
    }

    private var activeCoPilotRecordingId: String? {
        engine.isRecording ? activeRecordingId : selectedRecording?.id
    }

    private var recorderFindTexts: [String] {
        if !showingCapture, let rec = selectedRecording, !rec.segments.isEmpty {
            return rec.segments.map { "\($0.speaker) \($0.text)" }
        }
        return recordings.map { "\($0.title) \($0.summaryMd)" }
    }

    var body: some View {
        let currentFindTexts = recorderFindTexts
        rightColumn
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(theme.palette.background)
            .onChange(of: currentFindTexts, initial: true) { _, next in
                context.find.texts = next
            }
            .onChange(of: context.find.current) { _, idx in
                guard let idx else { return }
                if !showingCapture, let rec = selectedRecording, !rec.segments.isEmpty {
                    if idx < rec.segments.count {
                        highlightedSegmentId = rec.segments[idx].id
                    }
                } else if idx < recordings.count {
                    showingCapture = false
                    selectedId = recordings[idx].id
                }
            }
            .onChange(of: currentChrome, initial: true) { _, next in
                context.chrome = next
            }
            .onAppear {
                context.chrome = currentChrome
                context.onCommand = { command in handleCommand(command) }
                screenCaptureAllowed = CGPreflightScreenCaptureAccess()
                engine.onFinalSegment = { segment in
                    handleLiveSegment(segment)
                }
                engine.onRetractSegments = { ids in
                    handleRetractedSegments(ids)
                }
                engine.onRelabelSegments = { snapshot in
                    handleRelabeledSegments(snapshot)
                }
                applyRouteQueryParams()
            }
            .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
                screenCaptureAllowed = CGPreflightScreenCaptureAccess()
            }
            .onDisappear {
                flushPendingScratchpad(for: activeCoPilotRecordingId ?? selectedId)
                scratchpadSaveTask?.cancel()
                scratchpadSaveTask = nil
                copilotAutoTask?.cancel()
                copilotAutoTask = nil
                player.stop()
                RecorderLifecycleCleanup.tearDownCallbacks(on: engine)
                if RecorderLifecycleCleanup.shouldStopOnDisappear(
                    isRecording: engine.isRecording,
                    isSavingRecording: savingRecording
                ) {
                    let captureEngine = engine
                    let client = context.store.client
                    let recId = activeRecordingId
                    activeRecordingId = nil
                    Task { @MainActor in
                        let fileURL = await captureEngine.stop()
                        let allSegments = captureEngine.liveSegments
                        let finalDurationMs = captureEngine.elapsedMs
                        if let client, let recId {
                            if !allSegments.isEmpty {
                                _ = try? await client.send(
                                    RecordingsAPI.appendSegments(id: recId, segments: allSegments, replace: true)
                                )
                            }
                            if let fileURL {
                                _ = try? await captureEngine.uploadAudio(fileURL: fileURL, recordingId: recId, client: client)
                                try? FileManager.default.removeItem(at: fileURL)
                            }
                            _ = try? await client.send(
                                RecordingsAPI.update(
                                    id: recId,
                                    status: RecordingStatus.ready.rawValue,
                                    durationMs: finalDurationMs
                                )
                            )
                        } else if let fileURL {
                            try? FileManager.default.removeItem(at: fileURL)
                        }
                    }
                }
                context.onCommand = nil
                context.find.texts = []
            }
            .onChange(of: context.match.query) { _, _ in
                applyRouteQueryParams()
            }
            .task {
                async let loadList: Void = loadRecordings()
                async let loadModel: Void = engine.prepareSpeakerModel(downloadIfMissing: false)
                _ = await (loadList, loadModel)
            }
            .task(id: searchQuery) {
                await runSearch()
            }
            .onChange(of: engine.isRecording) { _, recording in
                if recording {
                    showingCapture = false
                    withAnimation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true)) {
                        pulseActive = true
                    }
                } else {
                    pulseActive = false
                    copilotAutoTask?.cancel()
                    copilotAutoTask = nil
                }
            }
            .onChange(of: selectedId) { oldId, nextId in
                flushPendingScratchpad(for: oldId ?? selectedRecording?.id)
                highlightedSegmentId = pendingHighlightSegmentId
                pendingHighlightSegmentId = nil
                renamingSpeaker = nil
                renameDraft = ""
                player.stop()
                scratchpadSaveTask?.cancel()
                scratchpadSaveTask = nil
                guard let nextId else {
                    selectedRecording = nil
                    syncScratchpad(from: "")
                    copilotHints = []
                    return
                }
                if let existing = recordings.first(where: { $0.id == nextId }) {
                    selectedRecording = existing
                    syncScratchpad(from: existing.notesMd)
                    copilotHints = existing.copilotContext
                }
                Task { await loadRecordingDetail(id: nextId) }
            }
            .sheet(isPresented: $showingSpeakerMatcher) {
                if let targetRec = activeRecordingForSheet() {
                    SpeakerVoiceprintMatcherSheet(
                        recording: targetRec,
                        clusters: speakerClustersForSheet(recording: targetRec),
                        voiceprints: voiceprints,
                        loadingVoiceprints: loadingVoiceprints,
                        submitting: matchingSpeakers,
                        onAutoMatch: { clusters in
                            Task { await runMatchSpeakers(recording: targetRec, clusters: clusters) }
                        },
                        onApplyMatches: { clusters in
                            Task { await runMatchSpeakers(recording: targetRec, clusters: clusters) }
                        },
                        onDeleteVoiceprint: { vpId in
                            Task { await deleteVoiceprint(id: vpId) }
                        },
                        onClose: {
                            showingSpeakerMatcher = false
                        }
                    )
                    .environment(\.vesperTheme, theme)
                }
            }
    }

    // MARK: - Scratchpad Draft Flush

    /// Flushes any dirty scratchpad notes for `recordingId` via an unstructured task before
    /// a debounced save task is cancelled on navigation or recording switch.
    private func flushPendingScratchpad(for recordingId: String?) {
        let persistedNotes: String?
        if let recordingId {
            if selectedRecording?.id == recordingId {
                persistedNotes = selectedRecording?.notesMd
            } else {
                persistedNotes = recordings.first(where: { $0.id == recordingId })?.notesMd
            }
        } else {
            persistedNotes = nil
        }
        guard let payload = RecorderScratchpadFlush.pendingFlush(
            recordingId: recordingId,
            draft: scratchpadDraft,
            persistedNotes: persistedNotes,
            saveState: scratchpadSaveState,
            hasPendingSaveTask: scratchpadSaveTask != nil
        ) else {
            return
        }
        guard let client = context.store.client else { return }
        if let idx = recordings.firstIndex(where: { $0.id == payload.recordingId }) {
            recordings[idx].notesMd = payload.notesMd
        }
        Task { @MainActor in
            _ = try? await client.send(
                RecordingsAPI.upsertNotes(id: payload.recordingId, notesMd: payload.notesMd, append: false)
            )
        }
    }

    // MARK: - Route Query Params (Auto-Call Detection Deep Link)

    private func applyRouteQueryParams() {
        let query = context.match.query
        let autoTitle = query["auto_title"]?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let calEventId = query["calendar_event_id"]?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let autoStart = query["auto_start"] == "1"

        guard !autoTitle.isEmpty || !calEventId.isEmpty || autoStart else { return }

        let key = "\(autoTitle)|\(calEventId)|\(autoStart)"
        if !autoTitle.isEmpty && !engine.isRecording {
            draftTitle = autoTitle
            sourceKind = .meeting
            showingCapture = true
        }
        if !calEventId.isEmpty && !engine.isRecording {
            linkedCalendarEventId = calEventId
            autoDetectedSession = true
        }
        if autoStart && !engine.isRecording && !savingRecording && handledAutoStartKey != key {
            handledAutoStartKey = key
            autoDetectedSession = true
            Task { await startRecording() }
        }
    }

    // MARK: - Native Shell Commands

    private func handleCommand(_ command: NativeCommand) {
        if case .toolbarAction(let itemId, _) = command {
            switch itemId {
            case "recorder.toggle":
                if engine.isRecording {
                    Task { await stopRecording() }
                } else {
                    Task { await startRecording() }
                }
            case "recorder.copilot":
                withAnimation(.easeInOut(duration: 0.18)) {
                    showCopilotRail.toggle()
                }
            case "recorder.new":
                showingCapture = true
                highlightedSegmentId = nil
                player.stop()
            case "recorder.refresh":
                Task { await loadRecordings() }
            default:
                break
            }
            return
        }
        guard let action = RecorderNav.action(for: command) else { return }
        switch action {
        case .toggleRecord:
            if engine.isRecording {
                Task { await stopRecording() }
            } else {
                Task { await startRecording() }
            }
        case .refresh:
            Task { await loadRecordings() }
        case .openCapture:
            showingCapture = true
            highlightedSegmentId = nil
            player.stop()
        case .selectRecording(let id):
            showingCapture = false
            pendingHighlightSegmentId = nil
            selectedId = id
        case .selectSearchHit(let recordingId, let segmentId):
            showingCapture = false
            if selectedId == recordingId {
                highlightedSegmentId = segmentId
            } else {
                pendingHighlightSegmentId = segmentId
                selectedId = recordingId
            }
        case .deleteRecording(let id):
            if let rec = recordings.first(where: { $0.id == id }) {
                Task { await deleteRecording(rec) }
            }
        case .search(let query):
            searchQuery = query
        }
    }

    // MARK: - Capture Card (shown in main pane when New Recording is active)

    private var recordCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Circle()
                    .fill(engine.isRecording ? Color.red : theme.palette.accent)
                    .frame(width: 8, height: 8)
                    .scaleEffect(engine.isRecording && pulseActive ? 1.35 : 1.0)
                    .opacity(engine.isRecording && pulseActive ? 0.55 : 1.0)
                Text(engine.isRecording ? "Recording Live" : "New Recording")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(theme.palette.text)
                Spacer()
                if linkedCalendarEventId != nil {
                    pill(text: "Calendar Linked", icon: "calendar.badge.checkmark", accent: true)
                }
                if engine.isRecording {
                    Text(RecordingsLogic.formatDuration(ms: engine.elapsedMs))
                        .font(.system(size: theme.pointSize(.body), weight: .semibold, design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(Color.red)
                }
            }

            TextField("Title (e.g. Weekly Design Sync)", text: $draftTitle)
                .textFieldStyle(.plain)
                .vesperText(.body, theme)
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
                .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).stroke(theme.palette.border))
                .disabled(engine.isRecording || savingRecording)

            // Source Kind Picker
            HStack(spacing: 4) {
                ForEach(RecordingSourceKind.allCases, id: \.self) { kind in
                    let selected = sourceKind == kind
                    Button {
                        sourceKind = kind
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: kind.symbolName)
                                .font(.system(size: 10))
                            Text(kind.label)
                                .font(.system(size: theme.pointSize(.small), weight: selected ? .semibold : .regular))
                                .lineLimit(1)
                        }
                        .foregroundStyle(selected ? theme.palette.accent : theme.palette.secondaryText)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 5)
                        .frame(maxWidth: .infinity)
                        .background(
                            selected ? theme.swiftUIColor("accent-soft", fallback: theme.palette.selected) : Color.clear,
                            in: RoundedRectangle(cornerRadius: 6)
                        )
                    }
                    .buttonStyle(.plain)
                    .disabled(engine.isRecording || savingRecording)
                }
            }
            .padding(3)
            .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))

            // Audio Capture Mode Picker (Call/Desktop vs In-Person Room Mic)
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 4) {
                    ForEach(CaptureMode.allCases) { mode in
                        let selected = captureMode == mode
                        Button {
                            captureMode = mode
                            screenCaptureAllowed = CGPreflightScreenCaptureAccess()
                            if mode.capturesSystemAudio && !screenCaptureAllowed {
                                _ = ScreenRecordingAccess.ensure(what: "capture system audio")
                                screenCaptureAllowed = CGPreflightScreenCaptureAccess()
                            }
                        } label: {
                            HStack(spacing: 5) {
                                Image(systemName: mode.symbolName)
                                    .font(.system(size: 10))
                                Text(mode.label)
                                    .font(.system(size: theme.pointSize(.small), weight: selected ? .semibold : .regular))
                                    .lineLimit(1)
                            }
                            .foregroundStyle(selected ? theme.palette.accent : theme.palette.secondaryText)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .frame(maxWidth: .infinity)
                            .background(
                                selected ? theme.swiftUIColor("accent-soft", fallback: theme.palette.selected) : Color.clear,
                                in: RoundedRectangle(cornerRadius: 6)
                            )
                        }
                        .buttonStyle(.plain)
                        .disabled(engine.isRecording || savingRecording)
                    }
                }
                .padding(3)
                .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))

                Text(captureMode.subtitle)
                    .font(.system(size: 10))
                    .foregroundStyle(theme.palette.tertiaryText)

                if Self.shouldShowScreenRecordingBanner(
                    captureSystemAudio: captureSystemAudio,
                    screenCaptureAllowed: screenCaptureAllowed,
                    permissionNeeded: engine.systemAudioPermissionNeeded
                ) {
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                            .padding(.top, 2)
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Screen Recording permission isn't active for remote audio.")
                                .font(.system(size: 11, weight: .medium))
                                .foregroundStyle(theme.palette.text)
                            Text("Enable Vesper in System Settings \u{2192} Screen & System Audio Recording, then quit & relaunch. If already switched on after a local rebuild, remove with \u{201C}-\u{201D} and re-add Vesper.")
                                .font(.system(size: 10))
                                .foregroundStyle(theme.palette.secondaryText)
                        }
                        Spacer()
                        Button("Grant") {
                            _ = ScreenRecordingAccess.ensure(what: "capture system audio")
                            screenCaptureAllowed = CGPreflightScreenCaptureAccess()
                        }
                        .buttonStyle(.vesper())
                        .controlSize(.small)
                    }
                    .padding(8)
                    .background(theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.12)), in: RoundedRectangle(cornerRadius: 7))
                }

                // CoreML WeSpeaker Neural Diarization Model Row + Live Tuning button
                speakerModelStatusRow
            }

            if engine.downloadingModel {
                HStack(spacing: 6) {
                    ProgressView().controlSize(.small)
                    Text("Downloading on-device speech model\u{2026}")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
            }

            if let err = engine.errorMessage {
                HStack(alignment: .top, spacing: 6) {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(Color.red)
                    Text(err)
                        .font(.system(size: 11))
                        .foregroundStyle(theme.palette.text)
                    Spacer()
                    Button {
                        engine.clearError()
                    } label: {
                        Image(systemName: "xmark")
                            .font(.system(size: 10))
                    }
                    .buttonStyle(.plain)
                }
                .padding(8)
                .background(Color.red.opacity(0.1), in: RoundedRectangle(cornerRadius: 7))
            }

            // Start / Stop Button
            Button {
                if engine.isRecording {
                    Task { await stopRecording() }
                } else {
                    Task { await startRecording() }
                }
            } label: {
                HStack(spacing: 8) {
                    if savingRecording {
                        ProgressView().controlSize(.small)
                        Text("Saving recording\u{2026}")
                    } else if engine.isRecording {
                        Image(systemName: "stop.circle.fill")
                        Text("Stop & Save")
                            .fontWeight(.semibold)
                    } else {
                        Image(systemName: "record.circle")
                        Text("Start Meeting Co-Pilot")
                            .fontWeight(.semibold)
                    }
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 6)
                .foregroundStyle(Color.white)
                .background(
                    engine.isRecording ? Color.red : theme.palette.accent,
                    in: RoundedRectangle(cornerRadius: 8)
                )
            }
            .buttonStyle(.plain)
            .disabled(savingRecording)
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.background.opacity(0.6)), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(engine.isRecording ? Color.red.opacity(0.5) : theme.palette.border))
    }


    private var speakerModelStatusRow: some View {
        HStack(spacing: 8) {
            switch engine.speakerModelStatus {
            case .ready(let name, let dim, let segActive):
                Image(systemName: "checkmark.circle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                Text(segActive ? "\(name) \u{00B7} \(dim)-D + overlap ready" : "\(name) \u{00B7} \(dim)-D ready")
                    .font(.system(size: 10.5, weight: .medium))
                    .foregroundStyle(theme.palette.secondaryText)
                    .lineLimit(1)
                Spacer()
                if !segActive {
                    Button("Add Overlap") {
                        Task { await engine.prepareSpeakerModel(downloadIfMissing: true) }
                    }
                    .buttonStyle(.vesper())
                    .controlSize(.small)
                }
            case .downloading(let progress, let detail):
                VStack(alignment: .leading, spacing: 3) {
                    HStack {
                        Text(detail)
                            .font(.system(size: 10.5, weight: .medium))
                            .foregroundStyle(theme.palette.text)
                            .lineLimit(1)
                        Spacer()
                        Text("\(Int((progress * 100).rounded()))%")
                            .font(.system(size: 10, design: .monospaced))
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                    ProgressView(value: progress)
                        .controlSize(.small)
                }
            case .loading:
                ProgressView().controlSize(.small)
                Text("Loading CoreML speaker models\u{2026}")
                    .font(.system(size: 10.5))
                    .foregroundStyle(theme.palette.secondaryText)
                Spacer()
            case .notDownloaded:
                Image(systemName: "waveform.badge.magnifyingglass")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.accent)
                Text("WeSpeaker + Pyannote CoreML (~32 MB, auto-downloads on record)")
                    .font(.system(size: 10.5))
                    .foregroundStyle(theme.palette.secondaryText)
                    .lineLimit(1)
                Spacer()
                Button("Download") {
                    Task { await engine.prepareSpeakerModel(downloadIfMissing: true) }
                }
                .buttonStyle(.vesper())
                .controlSize(.small)
            case .failed(let msg):
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                Text(msg)
                    .font(.system(size: 10.5))
                    .foregroundStyle(theme.palette.secondaryText)
                    .lineLimit(1)
                Spacer()
                Button("Retry") {
                    Task { await engine.prepareSpeakerModel(downloadIfMissing: true) }
                }
                .buttonStyle(.vesper())
                .controlSize(.small)
            }

            Button {
                showingPreRecordTuning.toggle()
            } label: {
                Label("Tune", systemImage: "slider.horizontal.3")
            }
            .buttonStyle(.vesper())
            .controlSize(.small)
            .popover(isPresented: $showingPreRecordTuning, arrowEdge: .bottom) {
                DiarizationTuningPopover(engine: engine)
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).stroke(theme.palette.border))
    }

    // MARK: - Main Pane

    @ViewBuilder
    private var rightColumn: some View {
        if engine.isRecording {
            liveCoPilotWorkspace
        } else if !showingCapture, let rec = selectedRecording {
            recordingDetailWorkspace(rec)
        } else {
            captureSetupPane
        }
    }

    private var captureSetupPane: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                if let listError, recordings.isEmpty {
                    QueryErrorView(message: listError) {
                        Task { await loadRecordings() }
                    }
                }

                VStack(alignment: .leading, spacing: 6) {
                    Text("Bot-Free Live Meeting Co-Pilot")
                        .vesperText(.heading, theme)
                    Text("Capture microphone and system audio with on-device speaker diarization, take private Granola-style Markdown notes, and surface live context from your Wiki, Mail, Calendar, and prior meetings.")
                        .vesperText(.body, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }

                recordCard
            }
            .padding(28)
            .frame(maxWidth: 640, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .center)
        }
    }
}

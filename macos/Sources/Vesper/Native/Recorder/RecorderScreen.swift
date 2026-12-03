import AppKit
import AVFoundation
import CoreGraphics
import SwiftUI
import VesperCore

/// Bot-Free Local Meeting Co-Pilot & Audio Recorder workbench (`/recorder`).
/// Uses the left native nav bar (`RecorderNav`) for capture entry, transcript search, and
/// recordings history, giving the main pane a Granola-style Co-Pilot workspace:
/// Private Scratchpad + Color-Coded Diarized Transcript + collapsible Live Context Whisperer rail,
/// Speaker & Voiceprint Matcher sheet, and 1-click Commitments → Reminders & Fused Knowledge Export.
struct RecorderScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var engine = MeetingAudioCaptureEngine()
    @State private var player = RecordingAudioPlayer()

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
    @State private var draftTitle = ""
    @State private var sourceKind: RecordingSourceKind = .meeting
    @State private var captureMode: CaptureMode = .callWithSystemAudio
    @State private var screenCaptureAllowed = CGPreflightScreenCaptureAccess()

    private var captureSystemAudio: Bool {
        captureMode.capturesSystemAudio
    }
    @State private var linkedCalendarEventId: String?
    @State private var autoDetectedSession = false
    @State private var handledAutoStartKey: String?
    @State private var activeRecordingId: String?
    @State private var pendingSegments: [RecordingTranscriptSegment] = []
    @State private var savingRecording = false
    @State private var pulseActive = false
    @State private var showingCapture = false

    // Library & search state
    @State private var recordings: [MeetingRecording] = []
    @State private var selectedId: String?
    @State private var selectedRecording: MeetingRecording?
    @State private var loadingList = true
    @State private var listError: String?

    @State private var searchQuery = ""
    @State private var searchHits: [RecordingSearchHit] = []
    @State private var searching = false
    @State private var highlightedSegmentId: String?
    @State private var pendingHighlightSegmentId: String?

    // Private Scratchpad (Granola-style) state
    @State private var scratchpadDraft = ""
    @State private var scratchpadSaveState: ScratchpadSaveState = .idle
    @State private var scratchpadSaveTask: Task<Void, Never>?
    @State private var isSyncingScratchpadFromModel = false

    // Live Context Whisperer rail state
    @State private var showCopilotRail = true
    @State private var copilotHints: [RecordingCopilotHint] = []
    @State private var copilotQueryDraft = ""
    @State private var copilotLoading = false
    @State private var copilotLastQuery = ""
    @State private var copilotAutoTask: Task<Void, Never>?
    @State private var lastCopilotSegmentCount = 0

    // Speaker & Voiceprint Matcher state
    @State private var showingSpeakerMatcher = false
    @State private var showingDiarizationTuning = false
    @State private var showingPreRecordTuning = false
    @State private var voiceprints: [SpeakerVoiceprint] = []
    @State private var loadingVoiceprints = false
    @State private var matchingSpeakers = false
    @State private var cachedClustersByRecording: [String: [SpeakerClusterInput]] = [:]

    // Detail interaction state
    @State private var renamingSpeaker: String?
    @State private var renameDraft = ""
    @State private var savingRename = false
    @State private var newActionItemText = ""
    @State private var extractingCommitments = false
    @State private var fusingExport = false
    @State private var exportedPageIds: [String: String] = [:]

    private enum ScratchpadSaveState: Equatable {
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

    var body: some View {
        rightColumn
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(theme.palette.background)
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
                scratchpadSaveTask?.cancel()
                copilotAutoTask?.cancel()
                player.stop()
                context.onCommand = nil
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
            .onChange(of: selectedId) { _, nextId in
                highlightedSegmentId = pendingHighlightSegmentId
                pendingHighlightSegmentId = nil
                renamingSpeaker = nil
                renameDraft = ""
                player.stop()
                scratchpadSaveTask?.cancel()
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

    // MARK: - Live Meeting Co-Pilot Workspace (Recording Stage)

    private var liveCoPilotWorkspace: some View {
        HStack(spacing: 0) {
            // Left/Main Co-Pilot Split: Header + Scratchpad + Live Diarized Transcript
            VStack(alignment: .leading, spacing: 0) {
                liveHeaderBar

                Divider().overlay(theme.palette.border)

                ScrollView {
                    VStack(alignment: .leading, spacing: 16) {
                        privateScratchpadCard(recordingId: activeRecordingId, minHeight: 170)

                        liveTranscriptCard
                    }
                    .padding(20)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            if showCopilotRail {
                Divider().overlay(theme.palette.border)
                copilotWhispererRail(recordingId: activeRecordingId, isLive: true)
                    .frame(width: 320)
            }
        }
    }

    private var liveHeaderBar: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 12) {
                HStack(spacing: 6) {
                    Circle()
                        .fill(Color.red)
                        .frame(width: 9, height: 9)
                        .opacity(pulseActive ? 0.45 : 1.0)
                    Text("REC")
                        .font(.system(size: 11, weight: .bold, design: .monospaced))
                        .foregroundStyle(Color.red)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .background(Color.red.opacity(0.12), in: Capsule())

                VStack(alignment: .leading, spacing: 2) {
                    Text(draftTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "Untitled Recording" : draftTitle)
                        .vesperText(.heading, theme)
                        .lineLimit(1)
                    HStack(spacing: 6) {
                        Text(Self.liveCaptureStatusLabel(systemAudioEnabled: engine.systemAudioEnabled))
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        if !engine.detectedSpeakerClusters.isEmpty {
                            Text("\u{00B7} \(Self.speakerClusterCountText(count: engine.detectedSpeakerClusters.count, systemAudioEnabled: engine.systemAudioEnabled))")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.accent)
                        }
                        if linkedCalendarEventId != nil {
                            Text("\u{00B7} Calendar linked")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                        }
                    }
                }

                Spacer()

                Button {
                    showingDiarizationTuning.toggle()
                } label: {
                    Label("Tune", systemImage: "slider.horizontal.3")
                }
                .buttonStyle(.vesper())
                .popover(isPresented: $showingDiarizationTuning, arrowEdge: .bottom) {
                    DiarizationTuningPopover(engine: engine)
                }

                if !engine.detectedSpeakerClusters.isEmpty, activeRecordingId != nil {
                    Button {
                        openSpeakerMatcher()
                    } label: {
                        Label("Match Speakers", systemImage: "person.wave.2")
                    }
                    .buttonStyle(.vesper())
                }

                Text(RecordingsLogic.formatDuration(ms: engine.elapsedMs))
                    .font(.system(size: 18, weight: .semibold, design: .monospaced))
                    .monospacedDigit()
                    .foregroundStyle(theme.palette.text)

                Button {
                    Task { await stopRecording() }
                } label: {
                    Label("Stop & Save", systemImage: "stop.fill")
                }
                .buttonStyle(.vesper(.primary))
                .disabled(savingRecording)
            }

            // Live Mic Level Bar
            HStack(spacing: 10) {
                Text("Mic")
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
                GeometryReader { geo in
                    ZStack(alignment: .leading) {
                        Capsule()
                            .fill(theme.palette.border.opacity(0.45))
                        Capsule()
                            .fill(engine.micLevel > 0.78 ? Color.red : theme.palette.accent)
                            .frame(width: max(4, geo.size.width * CGFloat(engine.micLevel)))
                            .animation(.linear(duration: 0.08), value: engine.micLevel)
                    }
                }
                .frame(height: 5)
            }

            if case .ready(_, _, true) = engine.speakerModelStatus {
                // Both WeSpeaker and Pyannote overlap models are active.
            } else {
                speakerModelLiveBanner
            }

            if let sysErr = engine.systemAudioError {
                HStack(alignment: .center, spacing: 8) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                    Text(sysErr)
                        .font(.system(size: 11))
                        .foregroundStyle(theme.palette.secondaryText)
                        .lineLimit(2)
                    Spacer()
                    if engine.systemAudioPermissionNeeded {
                        Button("Grant") {
                            _ = ScreenRecordingAccess.ensure(what: "capture system audio")
                            screenCaptureAllowed = CGPreflightScreenCaptureAccess()
                        }
                        .buttonStyle(.vesper())
                        .controlSize(.small)
                    }
                    Button {
                        engine.clearSystemAudioError()
                    } label: {
                        Image(systemName: "xmark")
                            .font(.system(size: 10))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    .buttonStyle(.plain)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .background(
                    theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.12)),
                    in: RoundedRectangle(cornerRadius: 7)
                )
            }
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 14)
        .background(theme.palette.surface)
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

    @ViewBuilder
    private var speakerModelLiveBanner: some View {
        HStack(spacing: 8) {
            switch engine.speakerModelStatus {
            case .downloading(let progress, let detail):
                ProgressView(value: progress)
                    .frame(width: 90)
                    .controlSize(.small)
                Text("Downloading speaker models: \(detail)")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.secondaryText)
                    .lineLimit(1)
                Spacer()
            case .loading:
                ProgressView().controlSize(.small)
                Text("Compiling CoreML WeSpeaker + Pyannote models on Neural Engine\u{2026}")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.secondaryText)
                Spacer()
            case .failed(let msg):
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                Text("Speaker models unavailable: \(msg)")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.secondaryText)
                    .lineLimit(1)
                Spacer()
                Button("Retry") {
                    Task { await engine.prepareSpeakerModel(downloadIfMissing: true) }
                }
                .buttonStyle(.vesper())
                .controlSize(.small)
            case .notDownloaded:
                Image(systemName: "arrow.down.circle")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.accent)
                Text("Download WeSpeaker + Pyannote CoreML models to separate speakers and detect crosstalk live.")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.secondaryText)
                    .lineLimit(1)
                Spacer()
                Button("Download") {
                    Task { await engine.prepareSpeakerModel(downloadIfMissing: true) }
                }
                .buttonStyle(.vesper())
                .controlSize(.small)
            case .ready(_, _, false):
                Image(systemName: "person.2.wave.2")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.accent)
                Text("Add the ~6 MB Pyannote overlap model for automatic crosstalk detection.")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.secondaryText)
                    .lineLimit(1)
                Spacer()
                Button("Download") {
                    Task { await engine.prepareSpeakerModel(downloadIfMissing: true) }
                }
                .buttonStyle(.vesper())
                .controlSize(.small)
            case .ready(_, _, true):
                EmptyView()
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).stroke(theme.palette.border))
    }

    private var liveTranscriptCard: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Label("Live Diarized Transcript", systemImage: "waveform")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(theme.palette.text)
                Spacer()
                if !engine.detectedSpeakerClusters.isEmpty {
                    HStack(spacing: 4) {
                        ForEach(engine.detectedSpeakerClusters, id: \.self) { label in
                            let color = speakerColor(label)
                            Text(label)
                                .font(.system(size: 10, weight: .semibold))
                                .foregroundStyle(color)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(color.opacity(0.12), in: Capsule())
                        }
                    }
                }
            }

            ScrollViewReader { proxy in
                LazyVStack(alignment: .leading, spacing: 8) {
                    if engine.liveSegments.isEmpty && engine.partialText.isEmpty {
                        VStack(spacing: 6) {
                            Image(systemName: "waveform")
                                .font(.system(size: 24))
                                .foregroundStyle(theme.palette.accent)
                            Text("Listening locally\u{2026}")
                                .vesperText(.body, theme)
                                .fontWeight(.semibold)
                            Text("Speech stays on this Mac. Diarized segments appear here as you speak.")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 36)
                    } else {
                        ForEach(engine.liveSegments) { seg in
                            transcriptSegmentRow(seg, canSeek: false, highlighted: false)
                                .id(seg.id)
                        }
                        if !engine.partialText.isEmpty {
                            HStack(alignment: .top, spacing: 10) {
                                Text(RecordingsLogic.formatTimestamp(ms: engine.elapsedMs))
                                    .font(.system(size: 11, design: .monospaced))
                                    .foregroundStyle(theme.palette.tertiaryText)
                                Text(engine.partialText)
                                    .vesperText(.body, theme)
                                    .italic()
                                    .foregroundStyle(theme.palette.secondaryText)
                            }
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(theme.palette.background.opacity(0.6), in: RoundedRectangle(cornerRadius: 8))
                            .id("live-partial")
                        }
                    }
                }
                .onChange(of: engine.liveSegments.count) { _, _ in
                    if let last = engine.liveSegments.last {
                        withAnimation(.easeOut(duration: 0.15)) {
                            proxy.scrollTo(last.id, anchor: .bottom)
                        }
                    }
                }
                .onChange(of: engine.partialText) { _, next in
                    if !next.isEmpty {
                        proxy.scrollTo("live-partial", anchor: .bottom)
                    }
                }
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    // MARK: - Detail Review Co-Pilot Workspace

    private func recordingDetailWorkspace(_ rec: MeetingRecording) -> some View {
        HStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    detailHeader(rec)

                    commitmentsAndExportBar(rec)

                    if rec.hasAudio {
                        audioPlaybackBar(rec)
                    }

                    let speakers = RecordingsLogic.uniqueSpeakers(in: rec.segments)
                        .filter { !OnDeviceSpeakerDiarizer.isOverlapLabel($0) }
                    if !speakers.isEmpty || !(cachedClustersByRecording[rec.id]?.isEmpty ?? true) {
                        speakerRenameBar(recording: rec, speakers: speakers)
                    }

                    privateScratchpadCard(recordingId: rec.id, minHeight: 140)

                    summaryAndActionsSection(rec)

                    transcriptSection(rec)
                }
                .padding(24)
                .frame(maxWidth: 920, alignment: .leading)
                .frame(maxWidth: .infinity, alignment: .center)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            if showCopilotRail {
                Divider().overlay(theme.palette.border)
                copilotWhispererRail(recordingId: rec.id, isLive: false)
                    .frame(width: 320)
            }
        }
    }

    private func detailHeader(_ rec: MeetingRecording) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 6) {
                    Text(rec.title)
                        .font(.system(size: 22, weight: .semibold))
                        .foregroundStyle(theme.palette.text)

                    HStack(spacing: 8) {
                        pill(text: rec.parsedSourceKind.label, icon: rec.parsedSourceKind.symbolName, accent: true)
                        pill(text: RecordingsLogic.formatDuration(ms: rec.durationMs), icon: "clock", accent: false)
                        if rec.hasSystemAudio {
                            pill(text: "System Audio", icon: "speaker.wave.2", accent: false)
                        }
                        if rec.diarizationStatus == "matched" {
                            pill(text: "Speakers Matched", icon: "person.badge.shield.checkmark", accent: true)
                        } else if rec.diarizationStatus == "live" {
                            pill(text: "Diarized", icon: "person.2.wave.2", accent: false)
                        }
                        if rec.autoDetected {
                            pill(text: "Auto-Detected", icon: "bolt.fill", accent: false)
                        }
                        if !rec.startedAt.isEmpty {
                            Text(APIDate.timeline(rec.startedAt))
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.tertiaryText)
                        }
                    }
                }

                Spacer()

                HStack(spacing: 8) {
                    Button {
                        askPersonaToSummarize(rec)
                    } label: {
                        Label("Summarize", systemImage: "sparkles")
                    }
                    .buttonStyle(.vesper())

                    Button {
                        Task { await deleteRecording(rec) }
                    } label: {
                        Image(systemName: "trash")
                    }
                    .buttonStyle(.vesper())
                    .help("Delete recording")
                }
            }

            if !rec.knowledgePagePath.isEmpty || exportedPageIds[rec.id] != nil {
                HStack(spacing: 8) {
                    Image(systemName: "checkmark.circle.fill")
                        .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                    Text("Fused Knowledge Page: \(rec.knowledgePagePath)")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .lineLimit(1)
                    Spacer()
                    Button {
                        if let pageId = exportedPageIds[rec.id], !pageId.isEmpty {
                            context.navigate("/knowledge/\(pageId)")
                        } else {
                            context.navigate("/knowledge")
                        }
                    } label: {
                        Label("Open in Knowledge", systemImage: "arrow.up.right.square")
                    }
                    .buttonStyle(.vesper())
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(theme.swiftUIColor("pill-done-bg", fallback: Color.green.opacity(0.1)), in: RoundedRectangle(cornerRadius: 8))
            }
        }
    }

    // MARK: - Commitments & Fused Export Bar

    private func commitmentsAndExportBar(_ rec: MeetingRecording) -> some View {
        HStack(spacing: 10) {
            Button {
                Task { await runExtractCommitments(rec) }
            } label: {
                if extractingCommitments {
                    HStack(spacing: 6) {
                        ProgressView().controlSize(.small)
                        Text("Extracting\u{2026}")
                    }
                } else {
                    Label("Extract Commitments \u{2192} Reminders", systemImage: "checklist.checked")
                }
            }
            .buttonStyle(.vesper())
            .disabled(extractingCommitments)

            Button {
                Task { await runFuseExport(rec) }
            } label: {
                if fusingExport {
                    HStack(spacing: 6) {
                        ProgressView().controlSize(.small)
                        Text("Fusing\u{2026}")
                    }
                } else {
                    Label(
                        rec.knowledgePagePath.isEmpty ? "Fuse & Export to Knowledge" : "Re-Fuse & Export",
                        systemImage: "doc.text.magnifyingglass"
                    )
                }
            }
            .buttonStyle(.vesper(.primary))
            .disabled(fusingExport)

            Spacer()

            Button {
                openSpeakerMatcher()
            } label: {
                Label("Match Speakers", systemImage: "person.wave.2")
            }
            .buttonStyle(.vesper())
        }
        .padding(12)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    // MARK: - Granola-Style Private Scratchpad Card

    private func privateScratchpadCard(recordingId: String?, minHeight: CGFloat) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Label("Private Scratchpad", systemImage: "note.text")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(theme.palette.text)
                Text("Markdown \u{00B7} Fused with transcript on export")
                    .font(.system(size: 10))
                    .foregroundStyle(theme.palette.tertiaryText)
                Spacer()
                scratchpadStatusBadge
            }

            ZStack(alignment: .topLeading) {
                if scratchpadDraft.isEmpty {
                    Text("Jot down private bullets, key decisions, or follow-ups\u{2026}\n(e.g. \"- [ ] Send API spec to Julia by Friday\")")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.tertiaryText)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 8)
                        .allowsHitTesting(false)
                }

                TextEditor(text: $scratchpadDraft)
                    .font(.system(size: theme.pointSize(.body)))
                    .foregroundStyle(theme.palette.text)
                    .scrollContentBackground(.hidden)
                    .padding(4)
                    .frame(minHeight: minHeight, maxHeight: 280)
                    .onChange(of: scratchpadDraft) { _, next in
                        guard !isSyncingScratchpadFromModel else { return }
                        scheduleScratchpadSave(recordingId: recordingId, text: next)
                    }
            }
            .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    @ViewBuilder
    private var scratchpadStatusBadge: some View {
        switch scratchpadSaveState {
        case .idle:
            EmptyView()
        case .saving:
            HStack(spacing: 4) {
                ProgressView().controlSize(.mini)
                Text("Saving\u{2026}")
                    .font(.system(size: 10))
                    .foregroundStyle(theme.palette.tertiaryText)
            }
        case .saved:
            HStack(spacing: 4) {
                Image(systemName: "checkmark.circle.fill")
                    .font(.system(size: 10))
                    .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                Text("Saved")
                    .font(.system(size: 10, weight: .medium))
                    .foregroundStyle(theme.palette.secondaryText)
            }
        case .error:
            Text("Save failed")
                .font(.system(size: 10, weight: .medium))
                .foregroundStyle(Color.red)
        }
    }

    // MARK: - Live Context Fabric Whisperer Right Rail (320pt)

    private func copilotWhispererRail(recordingId: String?, isLive: Bool) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            // Rail Header
            HStack(spacing: 8) {
                Image(systemName: "sparkles")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(theme.palette.accent)
                VStack(alignment: .leading, spacing: 1) {
                    Text("Live Context Whisperer")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(theme.palette.text)
                    Text(isLive ? "Auto-recalling Wiki, Mail, Calendar & Meetings" : "Universal Context Fabric citations")
                        .font(.system(size: 10))
                        .foregroundStyle(theme.palette.tertiaryText)
                }
                Spacer()
                Button {
                    withAnimation(.easeInOut(duration: 0.18)) {
                        showCopilotRail = false
                    }
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(theme.palette.tertiaryText)
                }
                .buttonStyle(.plain)
                .help("Hide Context Rail")
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
            .background(theme.palette.surface)

            Divider().overlay(theme.palette.border)

            // Manual "Ask / Recall…" box
            HStack(spacing: 6) {
                TextField("Ask / Recall context\u{2026}", text: $copilotQueryDraft)
                    .textFieldStyle(.plain)
                    .vesperText(.small, theme)
                    .padding(.horizontal, 9)
                    .padding(.vertical, 6)
                    .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).stroke(theme.palette.border))
                    .onSubmit {
                        guard let recId = recordingId else { return }
                        let q = copilotQueryDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                        Task { await queryCopilotContext(recordingId: recId, explicitQuery: q.isEmpty ? nil : q) }
                    }

                Button {
                    guard let recId = recordingId else { return }
                    let q = copilotQueryDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                    Task { await queryCopilotContext(recordingId: recId, explicitQuery: q.isEmpty ? nil : q) }
                } label: {
                    if copilotLoading {
                        ProgressView().controlSize(.small)
                    } else {
                        Image(systemName: "magnifyingglass")
                            .font(.system(size: 12, weight: .semibold))
                    }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(recordingId == nil || copilotLoading)
            }
            .padding(12)
            .background(theme.palette.surface.opacity(0.6))

            if !copilotLastQuery.isEmpty {
                HStack(spacing: 4) {
                    Text("Topic:")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text(copilotLastQuery)
                        .font(.system(size: 10))
                        .foregroundStyle(theme.palette.secondaryText)
                        .lineLimit(1)
                }
                .padding(.horizontal, 12)
                .padding(.bottom, 8)
            }

            Divider().overlay(theme.palette.border)

            // Citation Cards List
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 10) {
                    if copilotHints.isEmpty {
                        VStack(spacing: 8) {
                            Image(systemName: "sparkle.magnifyingglass")
                                .font(.system(size: 22))
                                .foregroundStyle(theme.palette.tertiaryText)
                            Text(isLive ? "Listening for topics\u{2026}" : "No context citations yet")
                                .vesperText(.small, theme)
                                .fontWeight(.semibold)
                                .foregroundStyle(theme.palette.secondaryText)
                            Text("Relevant Wiki pages, PRs, Mail threads, Calendar events, and prior meetings surface here automatically or on demand.")
                                .font(.system(size: 11))
                                .foregroundStyle(theme.palette.tertiaryText)
                                .multilineTextAlignment(.center)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 40)
                        .padding(.horizontal, 16)
                    } else {
                        ForEach(copilotHints) { hint in
                            copilotHintCard(hint)
                        }
                    }
                }
                .padding(12)
            }
        }
        .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.background))
    }

    private func copilotHintCard(_ hint: RecordingCopilotHint) -> some View {
        let isUntrusted = hint.untrusted || hint.sourceKind.lowercased() == "mail"
        return Button {
            openCopilotHint(hint)
        } label: {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 6) {
                    Image(systemName: copilotSourceSymbol(hint.sourceKind))
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(theme.palette.accent)
                    Text(copilotSourceLabel(hint.sourceKind))
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(theme.palette.secondaryText)
                    Spacer()
                    if isUntrusted {
                        Text("Untrusted")
                            .font(.system(size: 9, weight: .bold))
                            .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(
                                theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.14)),
                                in: Capsule()
                            )
                    }
                }

                Text(hint.title)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(theme.palette.text)
                    .lineLimit(2)
                    .multilineTextAlignment(.leading)

                if !hint.snippet.isEmpty {
                    Text(hint.snippet)
                        .font(.system(size: 11))
                        .foregroundStyle(theme.palette.secondaryText)
                        .lineLimit(3)
                        .multilineTextAlignment(.leading)
                }

                if !hint.citation.isEmpty {
                    HStack(spacing: 4) {
                        Text(hint.citation)
                            .font(.system(size: 10, design: .monospaced))
                            .foregroundStyle(theme.palette.tertiaryText)
                            .lineLimit(1)
                        Spacer()
                        Image(systemName: "arrow.up.right")
                            .font(.system(size: 9))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                }
            }
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
            .overlay(
                RoundedRectangle(cornerRadius: 8)
                    .stroke(isUntrusted ? Color.orange.opacity(0.35) : theme.palette.border)
            )
        }
        .buttonStyle(.plain)
    }

    private func copilotSourceSymbol(_ kind: String) -> String {
        switch kind.lowercased() {
        case "page": return "doc.text"
        case "recording": return "waveform"
        case "mail": return "envelope"
        case "calendar": return "calendar"
        case "chat": return "bubble.left.and.bubble.right"
        case "sheet": return "tablecells"
        case "memory": return "brain"
        case "library", "artifact": return "books.vertical"
        default: return "sparkles"
        }
    }

    private func copilotSourceLabel(_ kind: String) -> String {
        switch kind.lowercased() {
        case "page": return "Wiki"
        case "recording": return "Meeting"
        case "mail": return "Mail"
        case "calendar": return "Calendar"
        case "chat": return "Chat"
        case "sheet": return "Sheet"
        case "memory": return "Memory"
        case "library": return "Library"
        default: return kind.isEmpty ? "Context" : kind.capitalized
        }
    }

    private func openCopilotHint(_ hint: RecordingCopilotHint) {
        switch hint.sourceKind.lowercased() {
        case "page":
            if !hint.sourceId.isEmpty {
                context.navigate("/knowledge/\(hint.sourceId)")
            } else {
                context.navigate("/knowledge")
            }
        case "recording":
            if !hint.sourceId.isEmpty && !engine.isRecording {
                showingCapture = false
                selectedId = hint.sourceId
            } else {
                context.navigate("/recorder")
            }
        case "mail":
            context.navigate("/mail")
        case "calendar":
            context.navigate("/calendar")
        case "chat":
            if !hint.sourceId.isEmpty {
                context.navigate("/chat/\(hint.sourceId)")
            } else {
                context.navigate("/chat")
            }
        case "sheet":
            context.navigate("/knowledge?kind=sheet")
        default:
            context.navigate("/knowledge")
        }
    }

    // MARK: - Playback, Speaker Bar, Summary, Transcript

    private func audioPlaybackBar(_ rec: MeetingRecording) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 12) {
                Button {
                    Task { await togglePlayback(for: rec) }
                } label: {
                    if player.loading {
                        ProgressView().controlSize(.small)
                            .frame(width: 28, height: 28)
                    } else {
                        Image(systemName: player.isPlaying ? "pause.fill" : "play.fill")
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(Color.white)
                            .frame(width: 28, height: 28)
                            .background(theme.palette.accent, in: Circle())
                    }
                }
                .buttonStyle(.plain)
                .disabled(player.loading)

                let totalSeconds = max(player.duration, Double(rec.durationMs) / 1000.0, 0.01)
                Slider(
                    value: Binding(
                        get: { min(player.currentTime, totalSeconds) },
                        set: { player.seek(to: $0) }
                    ),
                    in: 0...totalSeconds
                )
                .tint(theme.palette.accent)
                .disabled(!player.isLoaded)

                Text("\(RecordingsLogic.formatDuration(ms: Int64(player.currentTime * 1000))) / \(RecordingsLogic.formatDuration(ms: Int64(totalSeconds * 1000)))")
                    .font(.system(size: 11, design: .monospaced))
                    .monospacedDigit()
                    .foregroundStyle(theme.palette.secondaryText)
                    .frame(minWidth: 92, alignment: .trailing)
            }

            if let err = player.errorMessage {
                Text(err)
                    .vesperText(.small, theme)
                    .foregroundStyle(Color.red)
            }
        }
        .padding(14)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    private func speakerRenameBar(recording: MeetingRecording, speakers: [String]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Text("Speakers")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(theme.palette.secondaryText)
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(speakers, id: \.self) { speaker in
                            let color = speakerColor(speaker)
                            Button {
                                renamingSpeaker = speaker
                                renameDraft = speaker
                            } label: {
                                HStack(spacing: 5) {
                                    Circle()
                                        .fill(color)
                                        .frame(width: 7, height: 7)
                                    Text(speaker)
                                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                                    Image(systemName: "pencil")
                                        .font(.system(size: 9))
                                        .opacity(0.7)
                                }
                                .foregroundStyle(color)
                                .padding(.horizontal, 9)
                                .padding(.vertical, 4)
                                .background(color.opacity(0.12), in: Capsule())
                                .overlay(Capsule().stroke(renamingSpeaker == speaker ? color : Color.clear))
                            }
                            .buttonStyle(.plain)
                            .help("Rename \(speaker)")
                        }
                    }
                }
                Spacer()
                Button {
                    openSpeakerMatcher()
                } label: {
                    Label("Voiceprints", systemImage: "person.wave.2")
                }
                .buttonStyle(.vesper())
            }

            if let target = renamingSpeaker {
                HStack(spacing: 8) {
                    Text("Rename \"\(target)\" to")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    TextField("Speaker name (e.g. Julia)", text: $renameDraft)
                        .textFieldStyle(.plain)
                        .vesperText(.small, theme)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 5)
                        .frame(maxWidth: 220)
                        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                        .onSubmit {
                            Task { await applySpeakerRename(recording: recording, from: target, to: renameDraft) }
                        }
                    Button("Apply") {
                        Task { await applySpeakerRename(recording: recording, from: target, to: renameDraft) }
                    }
                    .buttonStyle(.vesper(.primary))
                    .disabled(savingRename || renameDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)

                    Button("Cancel") {
                        renamingSpeaker = nil
                        renameDraft = ""
                    }
                    .buttonStyle(.vesper())
                }
                .padding(.top, 2)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    private func summaryAndActionsSection(_ rec: MeetingRecording) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            // Summary
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Text("Summary")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(theme.palette.text)
                    Spacer()
                    if rec.summaryMd.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        Button("Generate with Persona") {
                            askPersonaToSummarize(rec)
                        }
                        .buttonStyle(.vesper())
                    }
                }

                if rec.summaryMd.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    Text("No summary yet. Click \"Summarize\" to generate key takeaways and action items.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.tertiaryText)
                } else {
                    MarkdownView(markdown: rec.summaryMd, textStyle: .reading)
                }
            }
            .padding(14)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))

            // Interactive Action Items Checklist
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Text("Action Items & Commitments")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(theme.palette.text)
                    let doneCount = rec.actionItems.filter(\.done).count
                    if !rec.actionItems.isEmpty {
                        Text("\(doneCount)/\(rec.actionItems.count)")
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    Spacer()
                }

                if rec.actionItems.isEmpty {
                    Text("No action items yet. Use \"Extract Commitments \u{2192} Reminders\" or add one below.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.tertiaryText)
                } else {
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(rec.actionItems) { item in
                            HStack(alignment: .top, spacing: 8) {
                                Button {
                                    Task { await toggleActionItem(item, in: rec) }
                                } label: {
                                    Image(systemName: item.done ? "checkmark.square.fill" : "square")
                                        .font(.system(size: 14))
                                        .foregroundStyle(item.done ? theme.palette.accent : theme.palette.tertiaryText)
                                }
                                .buttonStyle(.plain)

                                VStack(alignment: .leading, spacing: 2) {
                                    Text(item.text)
                                        .vesperText(.body, theme)
                                        .strikethrough(item.done)
                                        .foregroundStyle(item.done ? theme.palette.tertiaryText : theme.palette.text)
                                    if !item.owner.isEmpty {
                                        Text(item.owner)
                                            .font(.system(size: 11))
                                            .foregroundStyle(theme.palette.secondaryText)
                                    }
                                }
                                Spacer()
                            }
                            .padding(.vertical, 2)
                        }
                    }
                }

                HStack(spacing: 8) {
                    TextField("Add action item\u{2026}", text: $newActionItemText)
                        .textFieldStyle(.plain)
                        .vesperText(.small, theme)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 6)
                        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 7))
                        .overlay(RoundedRectangle(cornerRadius: 7).stroke(theme.palette.border))
                        .onSubmit {
                            Task { await addActionItem(to: rec) }
                        }
                    Button("Add") {
                        Task { await addActionItem(to: rec) }
                    }
                    .buttonStyle(.vesper())
                    .disabled(newActionItemText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
            .padding(14)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
        }
    }

    private func transcriptSection(_ rec: MeetingRecording) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Diarized Transcript")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(theme.palette.text)
                Spacer()
                if !rec.segments.isEmpty || !rec.transcriptText.isEmpty {
                    Button {
                        let text = rec.segments.isEmpty
                            ? rec.transcriptText
                            : RecordingsLogic.mergeTranscriptText(segments: rec.segments)
                        context.copyToClipboard(text)
                        context.showToast(ToastItemModel(id: "recorder.copy", title: "Transcript copied", tone: .success))
                    } label: {
                        Label("Copy", systemImage: "doc.on.doc")
                    }
                    .buttonStyle(.vesper())
                }
            }

            if !rec.segments.isEmpty {
                LazyVStack(alignment: .leading, spacing: 8) {
                    ForEach(rec.segments) { seg in
                        transcriptSegmentRow(
                            seg,
                            canSeek: rec.hasAudio,
                            highlighted: highlightedSegmentId == seg.id
                        ) {
                            Task { await seekAndPlay(recording: rec, toMs: seg.startMs) }
                        }
                    }
                }
            } else if !rec.transcriptText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                Text(rec.transcriptText)
                    .vesperText(.body, theme)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            } else {
                Text("No transcript segments captured for this recording.")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.tertiaryText)
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    private func transcriptSegmentRow(
        _ segment: RecordingTranscriptSegment,
        canSeek: Bool,
        highlighted: Bool,
        onSeek: (() -> Void)? = nil
    ) -> some View {
        let color = speakerColor(segment.speaker)
        let isMultiple = OnDeviceSpeakerDiarizer.isOverlapLabel(segment.speaker)
        return HStack(alignment: .top, spacing: 10) {
            Button {
                onSeek?()
            } label: {
                Text(RecordingsLogic.formatTimestamp(ms: segment.startMs))
                    .font(.system(size: 11, design: .monospaced))
                    .monospacedDigit()
                    .foregroundStyle(canSeek ? theme.palette.accent : theme.palette.tertiaryText)
            }
            .buttonStyle(.plain)
            .disabled(!canSeek)
            .frame(width: 56, alignment: .leading)

            HStack(spacing: 4) {
                if isMultiple {
                    Image(systemName: "person.2.fill")
                        .font(.system(size: 9))
                }
                Text(segment.speaker.isEmpty ? "Speaker" : segment.speaker)
                    .font(.system(size: 11, weight: .semibold))
            }
            .foregroundStyle(color)
            .padding(.horizontal, 7)
            .padding(.vertical, 2)
            .background(color.opacity(0.12), in: Capsule())

            Text(segment.text)
                .vesperText(.body, theme)
                .foregroundStyle(theme.palette.text)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 7)
        .background(
            highlighted ? theme.palette.selected : theme.palette.background.opacity(0.65),
            in: RoundedRectangle(cornerRadius: 8)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(highlighted ? theme.palette.accent : theme.palette.border.opacity(0.5))
        )
    }

    // MARK: - Recording Lifecycle Actions

    private func startRecording() async {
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

    private func stopRecording() async {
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

    private func handleLiveSegment(_ segment: RecordingTranscriptSegment) {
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

    private func handleRetractedSegments(_ ids: [String]) {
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

    private func handleRelabeledSegments(_ snapshot: [RecordingTranscriptSegment]) {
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

    private func syncScratchpad(from notesMd: String) {
        isSyncingScratchpadFromModel = true
        scratchpadDraft = notesMd
        scratchpadSaveState = .idle
        isSyncingScratchpadFromModel = false
    }

    private func scheduleScratchpadSave(recordingId: String?, text: String) {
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

    private func queryCopilotContext(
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

    private func openSpeakerMatcher() {
        showingSpeakerMatcher = true
        Task { await loadVoiceprints() }
    }

    private func activeRecordingForSheet() -> MeetingRecording? {
        if engine.isRecording, let id = activeRecordingId {
            return recordings.first(where: { $0.id == id }) ?? selectedRecording
        }
        return selectedRecording
    }

    private func speakerClustersForSheet(recording: MeetingRecording) -> [SpeakerClusterInput] {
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

    private func runMatchSpeakers(recording: MeetingRecording, clusters: [SpeakerClusterInput]) async {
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

    private func deleteVoiceprint(id: String) async {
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

    private func runExtractCommitments(_ recording: MeetingRecording) async {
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

    private func runFuseExport(_ recording: MeetingRecording) async {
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

    private func loadRecordings() async {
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

    private func loadRecordingDetail(id: String) async {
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

    private func runSearch() async {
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

    private func applySpeakerRename(recording: MeetingRecording, from: String, to: String) async {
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

    private func toggleActionItem(_ item: RecordingActionItem, in recording: MeetingRecording) async {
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

    private func addActionItem(to recording: MeetingRecording) async {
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

    private func deleteRecording(_ recording: MeetingRecording) async {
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

    private func askPersonaToSummarize(_ recording: MeetingRecording) {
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

    private func togglePlayback(for recording: MeetingRecording) async {
        if player.loadedRecordingId == recording.id && player.isLoaded {
            player.togglePlayPause()
            return
        }
        guard let client = context.store.client else { return }
        await player.loadAndPlay(recordingId: recording.id, client: client)
    }

    private func seekAndPlay(recording: MeetingRecording, toMs: Int64) async {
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

    private func pill(text: String, icon: String, accent: Bool) -> some View {
        HStack(spacing: 4) {
            Image(systemName: icon)
                .font(.system(size: 10))
            Text(text)
                .font(.system(size: theme.pointSize(.small), weight: .medium))
        }
        .foregroundStyle(accent ? theme.palette.accent : theme.palette.secondaryText)
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(
            accent ? theme.swiftUIColor("accent-soft", fallback: theme.palette.selected) : theme.palette.surface,
            in: Capsule()
        )
        .overlay(Capsule().stroke(accent ? theme.palette.accent.opacity(0.35) : theme.palette.border))
    }

    private func speakerColor(_ speaker: String) -> Color {
        let normalized = speaker.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if normalized == "me" {
            return theme.palette.accent
        }
        if OnDeviceSpeakerDiarizer.isOverlapLabel(normalized) {
            return theme.swiftUIColor("pill-human-fg", fallback: .orange)
        }
        if normalized == "remote" {
            return .purple
        }
        switch normalized {
        case "speaker 1": return .teal
        case "speaker 2": return .orange
        case "speaker 3": return .indigo
        case "speaker 4": return .pink
        case "speaker 5": return .mint
        case "speaker 6": return .blue
        case "speaker 7": return .purple
        case "speaker 8": return .brown
        default:
            let palette: [Color] = [.teal, .orange, .indigo, .pink, .mint, .blue, .purple]
            let hash = normalized.unicodeScalars.reduce(0) { ($0 &* 31) &+ Int($1.value) }
            return palette[abs(hash) % palette.count]
        }
    }
}

// MARK: - Speaker & Voiceprint Matcher Sheet

private struct SpeakerVoiceprintMatcherSheet: View {
    @Environment(\.vesperTheme) private var theme

    let recording: MeetingRecording
    let clusters: [SpeakerClusterInput]
    let voiceprints: [SpeakerVoiceprint]
    let loadingVoiceprints: Bool
    let submitting: Bool
    let onAutoMatch: ([SpeakerClusterInput]) -> Void
    let onApplyMatches: ([SpeakerClusterInput]) -> Void
    let onDeleteVoiceprint: (String) -> Void
    let onClose: () -> Void

    @State private var nameByCluster: [String: String] = [:]
    @State private var saveVoiceprintByCluster: [String: Bool] = [:]

    private var suggestionNames: [String] {
        var seen = Set<String>()
        var result: [String] = []
        for att in recording.attendees {
            let n = att.name.trimmingCharacters(in: .whitespacesAndNewlines)
            if !n.isEmpty, seen.insert(n.lowercased()).inserted {
                result.append(n)
            }
        }
        for vp in voiceprints {
            let n = vp.speakerName.trimmingCharacters(in: .whitespacesAndNewlines)
            if !n.isEmpty, seen.insert(n.lowercased()).inserted {
                result.append(n)
            }
        }
        return result
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Speaker & Voiceprint Matcher")
                        .vesperText(.heading, theme)
                    Text("Bind acoustic clusters to attendees and enroll local voiceprints for future meetings.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                Spacer()
                Button("Close") { onClose() }
                    .buttonStyle(.vesper())
            }
            .padding(16)
            .background(theme.palette.surface)

            Divider().overlay(theme.palette.border)

            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    // Detected Speaker Clusters
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Text("Detected Speaker Clusters")
                                .font(.system(size: theme.pointSize(.body), weight: .semibold))
                                .foregroundStyle(theme.palette.text)
                            Spacer()
                            if !clusters.isEmpty {
                                Button {
                                    let autoClusters = clusters.map { cluster in
                                        SpeakerClusterInput(
                                            clusterLabel: cluster.clusterLabel,
                                            embedding: cluster.embedding,
                                            explicitName: nil,
                                            email: nil,
                                            saveVoiceprint: false
                                        )
                                    }
                                    onAutoMatch(autoClusters)
                                } label: {
                                    Label("1-Click Auto-Match", systemImage: "wand.and.stars")
                                }
                                .buttonStyle(.vesper())
                                .disabled(submitting)
                            }
                        }

                        if clusters.isEmpty {
                            Text("No other speaker clusters detected for this recording yet.")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.tertiaryText)
                        } else {
                            ForEach(clusters, id: \.clusterLabel) { cluster in
                                VStack(alignment: .leading, spacing: 8) {
                                    HStack(spacing: 8) {
                                        Text(cluster.clusterLabel)
                                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                            .foregroundStyle(theme.palette.accent)
                                            .padding(.horizontal, 8)
                                            .padding(.vertical, 3)
                                            .background(theme.palette.accent.opacity(0.12), in: Capsule())

                                        if !cluster.embedding.isEmpty {
                                            Text("12-D acoustic fingerprint ready")
                                                .font(.system(size: 10, design: .monospaced))
                                                .foregroundStyle(theme.palette.tertiaryText)
                                        }
                                        Spacer()
                                    }

                                    HStack(spacing: 8) {
                                        TextField(
                                            "Attendee name (e.g. Julia Chen)",
                                            text: Binding(
                                                get: { nameByCluster[cluster.clusterLabel] ?? recording.speakerMap[cluster.clusterLabel] ?? "" },
                                                set: { nameByCluster[cluster.clusterLabel] = $0 }
                                            )
                                        )
                                        .textFieldStyle(.plain)
                                        .vesperText(.small, theme)
                                        .padding(.horizontal, 9)
                                        .padding(.vertical, 6)
                                        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 6))
                                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))

                                        if !suggestionNames.isEmpty {
                                            Menu("Pick") {
                                                ForEach(suggestionNames, id: \.self) { candidate in
                                                    Button(candidate) {
                                                        nameByCluster[cluster.clusterLabel] = candidate
                                                    }
                                                }
                                            }
                                            .fixedSize()
                                        }

                                        Toggle(
                                            "Save voiceprint",
                                            isOn: Binding(
                                                get: { saveVoiceprintByCluster[cluster.clusterLabel] ?? !cluster.embedding.isEmpty },
                                                set: { saveVoiceprintByCluster[cluster.clusterLabel] = $0 }
                                            )
                                        )
                                        .toggleStyle(.checkbox)
                                        .controlSize(.small)
                                        .disabled(cluster.embedding.isEmpty)
                                    }
                                }
                                .padding(10)
                                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                                .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
                            }
                        }
                    }

                    // Saved Voiceprints
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Text("Saved Voiceprints")
                                .font(.system(size: theme.pointSize(.body), weight: .semibold))
                                .foregroundStyle(theme.palette.text)
                            if loadingVoiceprints {
                                ProgressView().controlSize(.mini)
                            }
                            Spacer()
                        }

                        if voiceprints.isEmpty {
                            Text("No saved voiceprints yet. Confirm a speaker above with \"Save voiceprint\" enabled to auto-recognize them in future meetings.")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.tertiaryText)
                        } else {
                            ForEach(voiceprints) { vp in
                                HStack(spacing: 10) {
                                    Image(systemName: "waveform.circle.fill")
                                        .foregroundStyle(theme.palette.accent)
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(vp.speakerName)
                                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                            .foregroundStyle(theme.palette.text)
                                        Text("\(vp.sampleCount) sample\(vp.sampleCount == 1 ? "" : "s")" + (vp.email.isEmpty ? "" : " \u{00B7} \(vp.email)"))
                                            .font(.system(size: 10))
                                            .foregroundStyle(theme.palette.tertiaryText)
                                    }
                                    Spacer()
                                    Button {
                                        onDeleteVoiceprint(vp.id)
                                    } label: {
                                        Image(systemName: "trash")
                                            .font(.system(size: 11))
                                            .foregroundStyle(theme.palette.tertiaryText)
                                    }
                                    .buttonStyle(.plain)
                                    .help("Delete voiceprint")
                                }
                                .padding(9)
                                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                                .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
                            }
                        }
                    }
                }
                .padding(16)
            }

            Divider().overlay(theme.palette.border)

            HStack {
                Spacer()
                Button("Cancel") { onClose() }
                    .buttonStyle(.vesper())
                Button {
                    let payload = clusters.map { cluster -> SpeakerClusterInput in
                        let rawName = (nameByCluster[cluster.clusterLabel] ?? recording.speakerMap[cluster.clusterLabel] ?? "")
                            .trimmingCharacters(in: .whitespacesAndNewlines)
                        let shouldSave = !cluster.embedding.isEmpty
                            && (saveVoiceprintByCluster[cluster.clusterLabel] ?? !rawName.isEmpty)
                        return SpeakerClusterInput(
                            clusterLabel: cluster.clusterLabel,
                            embedding: cluster.embedding,
                            explicitName: rawName.isEmpty ? nil : rawName,
                            email: nil,
                            saveVoiceprint: shouldSave
                        )
                    }
                    onApplyMatches(payload)
                } label: {
                    if submitting {
                        ProgressView().controlSize(.small)
                    } else {
                        Text("Apply Speaker Matches")
                    }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(submitting || clusters.isEmpty)
            }
            .padding(14)
            .background(theme.palette.surface)
        }
        .frame(width: 560, height: 520)
        .background(theme.palette.background)
    }
}

// MARK: - Native AVAudioPlayer Controller

@MainActor
@Observable
private final class RecordingAudioPlayer {
    private(set) var loadedRecordingId: String?
    private(set) var isLoaded = false
    private(set) var loading = false
    private(set) var isPlaying = false
    private(set) var currentTime: TimeInterval = 0
    private(set) var duration: TimeInterval = 0
    private(set) var errorMessage: String?

    @ObservationIgnored private var avPlayer: AVAudioPlayer?
    @ObservationIgnored private var pollTask: Task<Void, Never>?

    func loadAndPlay(recordingId: String, client: APIClient, startAt: TimeInterval = 0) async {
        stop()
        loading = true
        errorMessage = nil
        defer { loading = false }

        do {
            let path = "/api/v1/recordings/\(APIPath.escape(recordingId))/audio"
            let data = try await client.fetchRaw(path, accept: "audio/*", timeout: 60)
            guard !data.isEmpty else {
                errorMessage = "This recording has no audio data."
                return
            }
            let audio = try AVAudioPlayer(data: data)
            if let validationError = RecorderScreen.validatePlayableAudio(data: data, duration: audio.duration) {
                errorMessage = validationError
                return
            }
            audio.prepareToPlay()
            avPlayer = audio
            loadedRecordingId = recordingId
            duration = audio.duration
            isLoaded = true
            if startAt > 0 && startAt < audio.duration {
                audio.currentTime = startAt
                currentTime = startAt
            }
            if audio.play() {
                isPlaying = true
                startPolling()
            } else {
                errorMessage = "Couldn't start audio playback."
            }
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? "Couldn't load audio: \(error.localizedDescription)"
        }
    }

    func togglePlayPause() {
        guard let avPlayer else { return }
        if avPlayer.isPlaying {
            avPlayer.pause()
            isPlaying = false
            pollTask?.cancel()
            pollTask = nil
        } else {
            if avPlayer.currentTime >= avPlayer.duration {
                avPlayer.currentTime = 0
            }
            if avPlayer.play() {
                errorMessage = nil
                isPlaying = true
                startPolling()
            } else {
                errorMessage = "Couldn't resume audio playback."
            }
        }
    }

    func seek(to time: TimeInterval) {
        guard let avPlayer else { return }
        let clamped = max(0, min(time, avPlayer.duration))
        avPlayer.currentTime = clamped
        currentTime = clamped
    }

    func stop() {
        pollTask?.cancel()
        pollTask = nil
        avPlayer?.stop()
        avPlayer = nil
        loadedRecordingId = nil
        isLoaded = false
        isPlaying = false
        currentTime = 0
        duration = 0
        errorMessage = nil
    }

    private func startPolling() {
        pollTask?.cancel()
        pollTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(120))
                guard let self, let avPlayer = self.avPlayer else { break }
                self.currentTime = avPlayer.currentTime
                if !avPlayer.isPlaying {
                    self.isPlaying = false
                    break
                }
            }
        }
    }
}

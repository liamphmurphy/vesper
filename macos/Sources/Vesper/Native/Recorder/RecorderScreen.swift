import AVFoundation
import CoreGraphics
import SwiftUI
import VesperCore

/// Bot-Free Local Meeting & Audio Recorder workbench (`/recorder`).
/// Uses the left native nav bar (`RecorderNav`) for capture entry, transcript search, and
/// recordings history, giving the full main pane to either capture setup, the live transcript
/// ticker, or recording playback/transcript/summary detail.
struct RecorderScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var engine = MeetingAudioCaptureEngine()
    @State private var player = RecordingAudioPlayer()

    // Capture form state
    @State private var draftTitle = ""
    @State private var sourceKind: RecordingSourceKind = .meeting
    @State private var captureSystemAudio = true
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

    // Detail interaction state
    @State private var renamingSpeaker: String?
    @State private var renameDraft = ""
    @State private var savingRename = false
    @State private var newActionItemText = ""
    @State private var exportingKnowledge = false
    @State private var exportedPageIds: [String: String] = [:]

    private var currentChrome: NativeChrome {
        var toolbar: [ShellToolbarItem] = [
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
            title: "Meeting Recorder",
            subtitle: engine.isRecording
                ? "Recording locally \u{00B7} \(RecordingsLogic.formatDuration(ms: engine.elapsedMs))"
                : "Bot-free local audio & live transcript",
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
                engine.onFinalSegment = { segment in
                    handleLiveSegment(segment)
                }
            }
            .onDisappear {
                player.stop()
                context.onCommand = nil
            }
            .task {
                await loadRecordings()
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
                }
            }
            .onChange(of: selectedId) { _, nextId in
                highlightedSegmentId = pendingHighlightSegmentId
                pendingHighlightSegmentId = nil
                renamingSpeaker = nil
                renameDraft = ""
                player.stop()
                guard let nextId else {
                    selectedRecording = nil
                    return
                }
                if let existing = recordings.first(where: { $0.id == nextId }) {
                    selectedRecording = existing
                }
                Task { await loadRecordingDetail(id: nextId) }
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

            // Bot-Free System Audio Toggle
            VStack(alignment: .leading, spacing: 6) {
                Toggle(isOn: $captureSystemAudio) {
                    VStack(alignment: .leading, spacing: 1) {
                        Text("Capture System Audio (bot-free)")
                            .font(.system(size: theme.pointSize(.small), weight: .medium))
                            .foregroundStyle(theme.palette.text)
                        Text("Transcribes remote speakers locally via ScreenCaptureKit")
                            .font(.system(size: 10))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                }
                .toggleStyle(.switch)
                .controlSize(.small)
                .disabled(engine.isRecording || savingRecording)
                .onChange(of: captureSystemAudio) { _, enabled in
                    if enabled && !CGPreflightScreenCaptureAccess() {
                        _ = ScreenRecordingAccess.ensure(what: "capture system audio")
                    }
                }

                if engine.systemAudioPermissionNeeded || (captureSystemAudio && !CGPreflightScreenCaptureAccess()) {
                    HStack(spacing: 6) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                        Text("Screen Recording permission needed for remote audio.")
                            .font(.system(size: 11))
                            .foregroundStyle(theme.palette.secondaryText)
                        Spacer()
                        Button("Grant") {
                            _ = ScreenRecordingAccess.ensure(what: "capture system audio")
                        }
                        .buttonStyle(.vesper())
                        .controlSize(.small)
                    }
                    .padding(8)
                    .background(theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.12)), in: RoundedRectangle(cornerRadius: 7))
                }
            }

            // Live Mic Level Meter
            if engine.isRecording {
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text("Mic level")
                            .font(.system(size: 10, design: .monospaced))
                            .foregroundStyle(theme.palette.tertiaryText)
                        Spacer()
                        Text(engine.systemAudioEnabled ? "Mic + System Audio" : "Mic Only")
                            .font(.system(size: 10, weight: .medium))
                            .foregroundStyle(engine.systemAudioEnabled ? theme.palette.accent : theme.palette.secondaryText)
                    }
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
                    .frame(height: 6)
                }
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
                        Text("Start Recording")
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
            liveTranscriptTicker
        } else if !showingCapture, let rec = selectedRecording {
            recordingDetailView(rec)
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
                    Text("Bot-Free Local Meeting Recorder")
                        .vesperText(.heading, theme)
                    Text("Capture microphone and system audio with on-device macOS SpeechAnalyzer transcription. Pick a past recording or search transcripts from the left navigation bar.")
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

    private var liveTranscriptTicker: some View {
        VStack(alignment: .leading, spacing: 0) {
            // Live Header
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
                    Text("On-device SpeechAnalyzer · \(engine.systemAudioEnabled ? "Mic (Me) + System Audio (Remote)" : "Microphone (Me)")")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }

                Spacer()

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
            .padding(20)
            .background(theme.palette.surface)

            // Live Mic Level Bar
            HStack(spacing: 10) {
                Text("Mic level")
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
                .frame(height: 6)
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 10)
            .background(theme.palette.surface)

            Divider().overlay(theme.palette.border)

            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 10) {
                        if engine.liveSegments.isEmpty && engine.partialText.isEmpty {
                            VStack(spacing: 8) {
                                Image(systemName: "waveform")
                                    .font(.system(size: 28))
                                    .foregroundStyle(theme.palette.accent)
                                Text("Listening locally\u{2026}")
                                    .vesperText(.heading, theme)
                                Text("Speech stays on this Mac. Segments will appear here as you speak.")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.palette.secondaryText)
                            }
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 64)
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
                                .background(theme.palette.surface.opacity(0.6), in: RoundedRectangle(cornerRadius: 8))
                                .id("live-partial")
                            }
                        }
                    }
                    .padding(20)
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
    }

    private func recordingDetailView(_ rec: MeetingRecording) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                detailHeader(rec)

                if rec.hasAudio {
                    audioPlaybackBar(rec)
                }

                let speakers = RecordingsLogic.uniqueSpeakers(in: rec.segments)
                if !speakers.isEmpty {
                    speakerRenameBar(recording: rec, speakers: speakers)
                }

                summaryAndActionsSection(rec)

                transcriptSection(rec)
            }
            .padding(24)
            .frame(maxWidth: 920, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .center)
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
                        Label("Ask Persona to Summarize", systemImage: "sparkles")
                    }
                    .buttonStyle(.vesper(.primary))

                    Button {
                        Task { await exportToKnowledge(rec) }
                    } label: {
                        if exportingKnowledge {
                            ProgressView().controlSize(.small)
                        } else {
                            Label(rec.knowledgePagePath.isEmpty ? "Export to Knowledge" : "Re-export", systemImage: "doc.text.magnifyingglass")
                        }
                    }
                    .buttonStyle(.vesper())
                    .disabled(exportingKnowledge)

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
                    Text("Saved to Knowledge: \(rec.knowledgePagePath)")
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
                    Text("No summary yet. Click \"Ask Persona to Summarize\" to generate key takeaways and action items.")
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
                    Text("Action Items")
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
                    Text("No action items yet.")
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
                Text("Transcript")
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

            Text(segment.speaker.isEmpty ? "Speaker" : segment.speaker)
                .font(.system(size: 11, weight: .semibold))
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
                    hasSystemAudio: engine.systemAudioEnabled
                )
            )
            activeRecordingId = created.id
            recordings.insert(created, at: 0)
            selectedId = created.id
            selectedRecording = created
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

        let fileURL = await engine.stop()
        let finalDurationMs = engine.elapsedMs
        let allSegments = engine.liveSegments

        guard let client = context.store.client, let recId = activeRecordingId else {
            return
        }
        activeRecordingId = nil

        do {
            // 1. Flush all finalized segments
            if !allSegments.isEmpty {
                let withSegs = try await client.send(
                    RecordingsAPI.appendSegments(id: recId, segments: allSegments, replace: true)
                )
                applyUpdatedRecording(withSegs)
            }

            // 2. Upload local audio file
            if let fileURL {
                let withAudio = try await engine.uploadAudio(fileURL: fileURL, recordingId: recId, client: client)
                applyUpdatedRecording(withAudio)
                try? FileManager.default.removeItem(at: fileURL)
            }

            // 3. Mark recording ready with final duration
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
                ToastItemModel(id: "recorder.rename", title: "Renamed \(from) → \(cleanTo)", tone: .success)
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

    private func exportToKnowledge(_ recording: MeetingRecording) async {
        guard let client = context.store.client else { return }
        exportingKnowledge = true
        defer { exportingKnowledge = false }
        do {
            let res = try await client.send(RecordingsAPI.exportToKnowledge(id: recording.id))
            applyUpdatedRecording(res.recording)
            if !res.pageId.isEmpty {
                exportedPageIds[recording.id] = res.pageId
            }
            context.showToast(
                ToastItemModel(
                    id: "recorder.export.\(recording.id)",
                    title: res.created ? "Exported to Knowledge" : "Updated Knowledge page",
                    description: res.path,
                    tone: .success
                )
            )
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "recorder.export.err",
                    title: "Couldn't export to Knowledge",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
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
        return "\(sourceKind.label) · \(formatter.string(from: Date()))"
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
        if normalized == "remote" {
            return .purple
        }
        let palette: [Color] = [.teal, .orange, .indigo, .pink, .mint, .blue]
        let hash = normalized.unicodeScalars.reduce(0) { ($0 &* 31) &+ Int($1.value) }
        return palette[abs(hash) % palette.count]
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
            let audio = try AVAudioPlayer(data: data)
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
                isPlaying = true
                startPolling()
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

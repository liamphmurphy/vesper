import CoreGraphics
import SwiftUI
import VesperCore

extension RecorderScreen {
    // MARK: - Live Meeting Co-Pilot Workspace (Recording Stage)

    var liveCoPilotWorkspace: some View {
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

    func recordingDetailWorkspace(_ rec: MeetingRecording) -> some View {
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
            context.navigate("/settings?section=mail")
        case "calendar":
            context.navigate("/settings?section=calendar")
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


    // MARK: - Shared View Helpers

    func pill(text: String, icon: String, accent: Bool) -> some View {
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

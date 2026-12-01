import SwiftUI
import VesperCore

/// Live on-the-fly tuning popover for the CoreML Pyannote 3.0 + WeSpeaker neural diarization engine.
/// Displays real-time cosine similarity and powerset overlap telemetry so the user can tune match
/// sensitivity, crosstalk detection, windowing, and party size mid-recording without restarting.
struct DiarizationTuningPopover: View {
    @Environment(\.vesperTheme) private var theme
    let engine: MeetingAudioCaptureEngine

    private var settings: SpeakerDiarizationSettings {
        engine.diarizationSettings
    }

    private var telemetry: DiarizationTelemetry {
        engine.diarizationTelemetry
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 11) {
            // Header
            HStack(spacing: 8) {
                Label("Speaker Diarization Tuning", systemImage: "slider.horizontal.3")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(theme.palette.text)
                Spacer()
                if engine.isRecording {
                    Text(engine.systemAudioEnabled ? "System Audio" : "Room Mic")
                        .font(.system(size: 9, weight: .medium))
                        .foregroundStyle(theme.palette.secondaryText)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(theme.palette.background, in: Capsule())
                        .overlay(Capsule().stroke(theme.palette.border))
                    Text("LIVE")
                        .font(.system(size: 9, weight: .bold, design: .monospaced))
                        .foregroundStyle(Color.red)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Color.red.opacity(0.12), in: Capsule())
                }
            }

            // CoreML Model Status Row (WeSpeaker + Pyannote Overlap)
            modelStatusSection

            // Live Telemetry: Similarity Meter + Crosstalk/Overlap Meter
            telemetrySection

            Divider()

            // Live Sliders & Toggles
            VStack(alignment: .leading, spacing: 9) {
                sliderRow(
                    title: "Match Threshold",
                    valueText: String(format: "%.2f", settings.similarityThreshold),
                    hint: "Lower merges more \u{00B7} Higher splits more",
                    value: Binding(
                        get: { settings.similarityThreshold },
                        set: { next in
                            var copy = settings
                            copy.similarityThreshold = (next * 100).rounded() / 100
                            engine.updateDiarizationSettings(copy)
                        }
                    ),
                    range: 0.15...0.90,
                    step: 0.01
                )

                VStack(alignment: .leading, spacing: 4) {
                    Toggle(isOn: Binding(
                        get: { settings.labelCrosstalkAsMultiple },
                        set: { next in
                            var copy = settings
                            copy.labelCrosstalkAsMultiple = next
                            engine.updateDiarizationSettings(copy)
                        }
                    )) {
                        Text("Label Crosstalk as \u{201C}Multiple\u{201D}")
                            .font(.system(size: 11, weight: .medium))
                            .foregroundStyle(theme.palette.text)
                    }
                    .toggleStyle(.checkbox)

                    sliderRow(
                        title: "Overlap Cutoff",
                        valueText: "\(Int((settings.overlapThreshold * 100).rounded()))%",
                        hint: "Overlap frames above this suppress clustering & mark Multiple",
                        value: Binding(
                            get: { settings.overlapThreshold },
                            set: { next in
                                var copy = settings
                                copy.overlapThreshold = (next * 20).rounded() / 20
                                engine.updateDiarizationSettings(copy)
                            }
                        ),
                        range: 0.15...0.75,
                        step: 0.05
                    )
                }

                HStack(spacing: 10) {
                    sliderRow(
                        title: "Voice Window",
                        valueText: String(format: "%.2fs", settings.windowDurationSec),
                        hint: "Evaluation span",
                        value: Binding(
                            get: { settings.windowDurationSec },
                            set: { next in
                                var copy = settings
                                copy.windowDurationSec = (next * 20).rounded() / 20
                                engine.updateDiarizationSettings(copy)
                            }
                        ),
                        range: 0.75...3.0,
                        step: 0.25
                    )

                    sliderRow(
                        title: "Update Hop",
                        valueText: String(format: "%.2fs", settings.hopDurationSec),
                        hint: "Re-eval interval",
                        value: Binding(
                            get: { settings.hopDurationSec },
                            set: { next in
                                var copy = settings
                                copy.hopDurationSec = (next * 20).rounded() / 20
                                engine.updateDiarizationSettings(copy)
                            }
                        ),
                        range: 0.35...1.5,
                        step: 0.05
                    )
                }

                sliderRow(
                    title: "Speech Gate (RMS)",
                    valueText: String(format: "%.3f", settings.voiceActivityRMSThreshold),
                    hint: "Ignores quiet room hum below this level",
                    value: Binding(
                        get: { Double(settings.voiceActivityRMSThreshold) },
                        set: { next in
                            var copy = settings
                            copy.voiceActivityRMSThreshold = Float((next * 1000).rounded() / 1000)
                            engine.updateDiarizationSettings(copy)
                        }
                    ),
                    range: 0.002...0.050,
                    step: 0.002
                )

                HStack(spacing: 8) {
                    stepperControl(
                        title: "Confirm",
                        value: Binding(
                            get: { settings.newClusterConfirmationWindows },
                            set: { next in
                                var copy = settings
                                copy.newClusterConfirmationWindows = next
                                engine.updateDiarizationSettings(copy)
                            }
                        ),
                        suffix: "win",
                        range: 1...4
                    )

                    stepperControl(
                        title: "Switch",
                        value: Binding(
                            get: { settings.hysteresisWindows },
                            set: { next in
                                var copy = settings
                                copy.hysteresisWindows = next
                                engine.updateDiarizationSettings(copy)
                            }
                        ),
                        suffix: "win",
                        range: 1...4
                    )

                    stepperControl(
                        title: "Max Spk",
                        value: Binding(
                            get: { settings.maxSpeakers },
                            set: { next in
                                var copy = settings
                                copy.maxSpeakers = next
                                engine.updateDiarizationSettings(copy)
                            }
                        ),
                        suffix: "max",
                        range: 2...12
                    )
                }
            }

            Divider()

            // Footer Actions
            HStack(spacing: 8) {
                Button {
                    engine.resetSpeakerClusters()
                } label: {
                    Label("Reset Speakers", systemImage: "arrow.counterclockwise")
                }
                .buttonStyle(.vesper())
                .controlSize(.small)
                .help("Clear detected speaker clusters now so you can test new settings fresh")

                Spacer()

                Button("Reset Defaults") {
                    engine.resetDiarizationSettings()
                }
                .buttonStyle(.vesper())
                .controlSize(.small)
                .disabled(settings == .default)
            }
        }
        .padding(14)
        .frame(width: 376)
        .background(theme.palette.surface)
    }

    @ViewBuilder
    private var modelStatusSection: some View {
        HStack(spacing: 8) {
            switch engine.speakerModelStatus {
            case .ready(let name, let dim, let segActive):
                Image(systemName: "checkmark.circle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                VStack(alignment: .leading, spacing: 1) {
                    Text(name)
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(theme.palette.text)
                    Text(
                        segActive
                            ? "\(dim)-D WeSpeaker + Pyannote overlap on Neural Engine"
                            : "\(dim)-D WeSpeaker active \u{00B7} Pyannote overlap not downloaded"
                    )
                    .font(.system(size: 10))
                    .foregroundStyle(theme.palette.tertiaryText)
                }
                Spacer()
                if !segActive {
                    Button("Add Overlap") {
                        Task { await engine.prepareSpeakerModel(downloadIfMissing: true) }
                    }
                    .buttonStyle(.vesper(.primary))
                    .controlSize(.small)
                } else {
                    Button("Re-download") {
                        Task { await engine.redownloadSpeakerModel() }
                    }
                    .buttonStyle(.plain)
                    .font(.system(size: 10))
                    .foregroundStyle(theme.palette.secondaryText)
                }

            case .downloading(let progress, let detail):
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text(detail)
                            .font(.system(size: 10, weight: .medium))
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
                Text("Compiling CoreML speaker models\u{2026}")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.secondaryText)
                Spacer()

            case .notDownloaded:
                Image(systemName: "arrow.down.circle")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.accent)
                VStack(alignment: .leading, spacing: 1) {
                    Text("CoreML diarization models not downloaded")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(theme.palette.text)
                    Text("One-time ~32 MB download (WeSpeaker + Pyannote overlap)")
                        .font(.system(size: 10))
                        .foregroundStyle(theme.palette.tertiaryText)
                }
                Spacer()
                Button("Download") {
                    Task { await engine.prepareSpeakerModel(downloadIfMissing: true) }
                }
                .buttonStyle(.vesper(.primary))
                .controlSize(.small)

            case .failed(let msg):
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                VStack(alignment: .leading, spacing: 1) {
                    Text("Speaker models failed to load")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(theme.palette.text)
                    Text(msg)
                        .font(.system(size: 10))
                        .foregroundStyle(theme.palette.secondaryText)
                        .lineLimit(2)
                }
                Spacer()
                Button("Retry") {
                    Task { await engine.prepareSpeakerModel(downloadIfMissing: true) }
                }
                .buttonStyle(.vesper())
                .controlSize(.small)
            }
        }
        .padding(8)
        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
    }

    private var telemetrySection: some View {
        let isMultiple = OnDeviceSpeakerDiarizer.isOverlapLabel(telemetry.activeSpeakerLabel) || telemetry.isOverlapActive
        let activeColor: Color = isMultiple
            ? theme.swiftUIColor("pill-human-fg", fallback: .orange)
            : theme.palette.accent

        return VStack(alignment: .leading, spacing: 7) {
            HStack(spacing: 6) {
                Text("Active:")
                    .font(.system(size: 10))
                    .foregroundStyle(theme.palette.tertiaryText)
                HStack(spacing: 3) {
                    if isMultiple {
                        Image(systemName: "person.2.fill")
                            .font(.system(size: 9))
                    }
                    Text(telemetry.activeSpeakerLabel)
                        .font(.system(size: 10, weight: .semibold))
                }
                .foregroundStyle(activeColor)
                .padding(.horizontal, 6)
                .padding(.vertical, 1)
                .background(activeColor.opacity(0.14), in: Capsule())

                Spacer()

                Text("\(telemetry.clusterCount) cluster\(telemetry.clusterCount == 1 ? "" : "s")")
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(theme.palette.secondaryText)
                if let ms = telemetry.inferenceMs {
                    let segSuffix = telemetry.segmentationMs.map { String(format: "+%.0f", $0) } ?? ""
                    Text("\u{00B7} \(String(format: "%.0f", ms))\(segSuffix)ms")
                        .font(.system(size: 10, design: .monospaced))
                        .foregroundStyle(theme.palette.tertiaryText)
                }
            }

            // Similarity score bar vs threshold marker
            let score = telemetry.lastSimilarity
            let threshold = settings.similarityThreshold
            let isMatch = (score ?? 1.0) >= threshold

            VStack(alignment: .leading, spacing: 3) {
                HStack {
                    if let score, let closest = telemetry.closestClusterLabel {
                        Text(String(format: "Similarity %.2f vs %@", score, closest))
                            .font(.system(size: 10, weight: .medium, design: .monospaced))
                            .foregroundStyle(isMatch ? theme.palette.text : theme.swiftUIColor("pill-human-fg", fallback: .orange))
                    } else {
                        Text("Speak or play audio to see live similarity scores")
                            .font(.system(size: 10))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    Spacer()
                    if let minSim = telemetry.minSimilarity, let maxSim = telemetry.maxSimilarity {
                        Text(String(format: "%.2f\u{2013}%.2f \u{00B7} #%d", minSim, maxSim, telemetry.embeddingsEvaluated))
                            .font(.system(size: 10, design: .monospaced))
                            .foregroundStyle(theme.palette.tertiaryText)
                    } else {
                        Text("#\(telemetry.embeddingsEvaluated)")
                            .font(.system(size: 10, design: .monospaced))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                }

                GeometryReader { geo in
                    let width = max(1, geo.size.width)
                    let clampedScore = max(0, min(1, score ?? 0))
                    let thresholdX = max(0, min(width - 2, width * threshold))
                    ZStack(alignment: .leading) {
                        Capsule()
                            .fill(theme.palette.border.opacity(0.45))
                        if score != nil {
                            Capsule()
                                .fill(isMatch ? theme.swiftUIColor("pill-done-fg", fallback: .green) : theme.swiftUIColor("pill-human-fg", fallback: .orange))
                                .frame(width: max(4, width * clampedScore))
                                .animation(.easeOut(duration: 0.15), value: clampedScore)
                        }
                        Rectangle()
                            .fill(theme.palette.text)
                            .frame(width: 2, height: 10)
                            .offset(x: thresholdX)
                    }
                }
                .frame(height: 10)
            }

            // Live Crosstalk / Overlap meter
            VStack(alignment: .leading, spacing: 3) {
                HStack {
                    let pct = Int((telemetry.overlapRatio * 100).rounded())
                    Text(
                        telemetry.isOverlapActive
                            ? "Crosstalk \(pct)% \u{00B7} clustering paused"
                            : (telemetry.segmentationActive
                                ? "Overlap \(pct)% \u{00B7} Pyannote active"
                                : "Overlap \(pct)% \u{00B7} subspace guard")
                    )
                    .font(.system(size: 10, weight: .medium, design: .monospaced))
                    .foregroundStyle(
                        telemetry.isOverlapActive
                            ? theme.swiftUIColor("pill-human-fg", fallback: .orange)
                            : theme.palette.secondaryText
                    )
                    Spacer()
                    Text("\(telemetry.overlapWindowsDetected) blocked")
                        .font(.system(size: 10, design: .monospaced))
                        .foregroundStyle(theme.palette.tertiaryText)
                }

                GeometryReader { geo in
                    let width = max(1, geo.size.width)
                    let clampedOverlap = max(0, min(1, telemetry.overlapRatio))
                    let cutoffX = max(0, min(width - 2, width * settings.overlapThreshold))
                    ZStack(alignment: .leading) {
                        Capsule()
                            .fill(theme.palette.border.opacity(0.45))
                        if telemetry.overlapRatio > 0.01 {
                            Capsule()
                                .fill(
                                    telemetry.isOverlapActive
                                        ? theme.swiftUIColor("pill-human-fg", fallback: .orange)
                                        : theme.palette.accent.opacity(0.65)
                                )
                                .frame(width: max(4, width * clampedOverlap))
                                .animation(.easeOut(duration: 0.15), value: clampedOverlap)
                        }
                        Rectangle()
                            .fill(theme.palette.text)
                            .frame(width: 2, height: 8)
                            .offset(x: cutoffX)
                    }
                }
                .frame(height: 8)

                if telemetry.pendingCandidateWindows > 0 {
                    Text("Confirming new speaker: \(telemetry.pendingCandidateWindows)/\(telemetry.confirmationRequiredWindows) windows")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                }
            }
        }
        .padding(8)
        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
    }

    private func sliderRow(
        title: String,
        valueText: String,
        hint: String,
        value: Binding<Double>,
        range: ClosedRange<Double>,
        step: Double
    ) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text(title)
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(theme.palette.text)
                Spacer()
                Text(valueText)
                    .font(.system(size: 11, weight: .semibold, design: .monospaced))
                    .monospacedDigit()
                    .foregroundStyle(theme.palette.accent)
            }
            Slider(value: value, in: range, step: step)
                .controlSize(.small)
            Text(hint)
                .font(.system(size: 9.5))
                .foregroundStyle(theme.palette.tertiaryText)
                .lineLimit(1)
        }
    }

    private func stepperControl(
        title: String,
        value: Binding<Int>,
        suffix: String,
        range: ClosedRange<Int>
    ) -> some View {
        HStack(spacing: 4) {
            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .font(.system(size: 10, weight: .medium))
                    .foregroundStyle(theme.palette.text)
                    .lineLimit(1)
                Text("\(value.wrappedValue) \(suffix)")
                    .font(.system(size: 9.5, design: .monospaced))
                    .foregroundStyle(theme.palette.accent)
                    .lineLimit(1)
            }
            Spacer(minLength: 2)
            Stepper("", value: value, in: range)
                .labelsHidden()
                .controlSize(.small)
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 5)
        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).stroke(theme.palette.border))
    }
}

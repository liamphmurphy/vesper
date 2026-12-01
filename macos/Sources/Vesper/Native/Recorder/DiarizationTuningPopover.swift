import SwiftUI
import VesperCore

/// Live on-the-fly tuning popover for CoreML WeSpeaker speaker diarization.
/// Displays real-time cosine similarity telemetry against the active threshold so the user can
/// dial in sensitivity, windowing, confirmation, and speech gating mid-recording without restarting.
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
        VStack(alignment: .leading, spacing: 12) {
            // Header
            HStack(spacing: 8) {
                Label("Speaker Diarization Tuning", systemImage: "slider.horizontal.3")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(theme.palette.text)
                Spacer()
                if engine.isRecording {
                    Text("LIVE")
                        .font(.system(size: 9, weight: .bold, design: .monospaced))
                        .foregroundStyle(Color.red)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Color.red.opacity(0.12), in: Capsule())
                }
            }

            // CoreML Model Status Row
            modelStatusSection

            // Live Telemetry & Similarity Meter
            telemetrySection

            Divider()

            // Live Sliders
            VStack(alignment: .leading, spacing: 10) {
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

                sliderRow(
                    title: "Voice Window",
                    valueText: String(format: "%.2fs", settings.windowDurationSec),
                    hint: "Speech duration embedded per voiceprint",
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
                    hint: "How frequently speaker ID re-evaluates",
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

                HStack(spacing: 12) {
                    stepperControl(
                        title: "Confirm New",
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
                        title: "Switch Hold",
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
        .frame(width: 356)
        .background(theme.palette.surface)
    }

    @ViewBuilder
    private var modelStatusSection: some View {
        HStack(spacing: 8) {
            switch engine.speakerModelStatus {
            case .ready(let name, let dim):
                Image(systemName: "checkmark.circle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                VStack(alignment: .leading, spacing: 1) {
                    Text(name)
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(theme.palette.text)
                    Text("\(dim)-D neural embeddings on Apple Neural Engine")
                        .font(.system(size: 10))
                        .foregroundStyle(theme.palette.tertiaryText)
                }
                Spacer()
                Button("Re-download") {
                    Task { await engine.redownloadSpeakerModel() }
                }
                .buttonStyle(.plain)
                .font(.system(size: 10))
                .foregroundStyle(theme.palette.secondaryText)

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
                Text("Loading WeSpeaker CoreML model\u{2026}")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.secondaryText)
                Spacer()

            case .notDownloaded:
                Image(systemName: "arrow.down.circle")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.accent)
                VStack(alignment: .leading, spacing: 1) {
                    Text("WeSpeaker CoreML not downloaded")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(theme.palette.text)
                    Text("One-time ~26 MB download for neural speaker ID")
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
                    Text("Speaker model failed to load")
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
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Text("Active:")
                    .font(.system(size: 10))
                    .foregroundStyle(theme.palette.tertiaryText)
                Text(telemetry.activeSpeakerLabel)
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(theme.palette.accent)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 1)
                    .background(theme.palette.accent.opacity(0.12), in: Capsule())

                Spacer()

                Text("\(telemetry.clusterCount) cluster\(telemetry.clusterCount == 1 ? "" : "s")")
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(theme.palette.secondaryText)
                if let ms = telemetry.inferenceMs {
                    Text("\u{00B7} \(String(format: "%.1fms", ms))")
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
                            .frame(width: 2, height: 11)
                            .offset(x: thresholdX)
                    }
                }
                .frame(height: 11)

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
        }
    }

    private func stepperControl(
        title: String,
        value: Binding<Int>,
        suffix: String,
        range: ClosedRange<Int>
    ) -> some View {
        HStack(spacing: 6) {
            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .font(.system(size: 10.5, weight: .medium))
                    .foregroundStyle(theme.palette.text)
                Text("\(value.wrappedValue) \(suffix)")
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(theme.palette.accent)
            }
            Spacer(minLength: 4)
            Stepper("", value: value, in: range)
                .labelsHidden()
                .controlSize(.small)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 5)
        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).stroke(theme.palette.border))
    }
}

import AVFoundation
import SwiftUI
import VesperCore

// MARK: - Speaker & Voiceprint Matcher Sheet

struct SpeakerVoiceprintMatcherSheet: View {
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
final class RecordingAudioPlayer {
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

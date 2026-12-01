import AVFoundation
import Foundation
import os
import VesperCore

/// User-tunable parameters for on-device CoreML neural speaker diarization.
/// Persisted in `UserDefaults` and applied live mid-recording without restarting capture.
struct SpeakerDiarizationSettings: Codable, Equatable, Sendable {
    static let defaultsKey = "vesper.recorder.diarizationSettings.v2"

    /// Minimum cosine similarity (`0.15...0.90`) between a 256-D WeSpeaker embedding and an
    /// existing speaker centroid to count as the same speaker. Lower merges more; higher splits more.
    var similarityThreshold: Double = 0.50
    /// Seconds of voiced speech (`0.75...3.0`) fed to WeSpeaker per embedding evaluation.
    var windowDurationSec: Double = 1.5
    /// Seconds of new voiced speech (`0.35...1.5`) before sliding the window and re-evaluating.
    var hopDurationSec: Double = 0.75
    /// Consecutive self-consistent voiced windows (`1...4`) required before creating a new speaker.
    var newClusterConfirmationWindows: Int = 2
    /// Consecutive windows (`1...4`) matching another existing speaker before switching active label.
    var hysteresisWindows: Int = 2
    /// Minimum linear RMS energy (`0.002...0.050`) required for a buffer to count as speech.
    var voiceActivityRMSThreshold: Float = 0.010
    /// Maximum number of distinct speaker clusters tracked per channel (`1...12`).
    var maxSpeakers: Int = 8

    static let `default` = SpeakerDiarizationSettings()

    func clamped() -> SpeakerDiarizationSettings {
        var copy = self
        copy.similarityThreshold = min(0.90, max(0.15, copy.similarityThreshold))
        copy.windowDurationSec = min(3.0, max(0.75, copy.windowDurationSec))
        copy.hopDurationSec = min(copy.windowDurationSec, min(1.5, max(0.35, copy.hopDurationSec)))
        copy.newClusterConfirmationWindows = min(4, max(1, copy.newClusterConfirmationWindows))
        copy.hysteresisWindows = min(4, max(1, copy.hysteresisWindows))
        copy.voiceActivityRMSThreshold = min(0.050, max(0.002, copy.voiceActivityRMSThreshold))
        copy.maxSpeakers = min(12, max(1, copy.maxSpeakers))
        return copy
    }

    static func load(userDefaults: UserDefaults = .standard) -> SpeakerDiarizationSettings {
        guard let data = userDefaults.data(forKey: defaultsKey),
              let decoded = try? JSONDecoder().decode(SpeakerDiarizationSettings.self, from: data)
        else {
            return .default
        }
        return decoded.clamped()
    }

    func save(userDefaults: UserDefaults = .standard) {
        if let data = try? JSONEncoder().encode(clamped()) {
            userDefaults.set(data, forKey: Self.defaultsKey)
        }
    }
}

/// Live observability snapshot emitted by `OnDeviceSpeakerDiarizer` for the in-app tuning UI.
struct DiarizationTelemetry: Equatable, Sendable {
    var activeSpeakerLabel: String = "Speaker 1"
    var lastSimilarity: Double?
    var minSimilarity: Double?
    var maxSimilarity: Double?
    var closestClusterLabel: String?
    var clusterCount: Int = 0
    var embeddingDimension: Int = 0
    var inferenceMs: Double?
    var embeddingsEvaluated: Int = 0
    var pendingCandidateWindows: Int = 0
    var confirmationRequiredWindows: Int = 2
}

/// Thread-safe, on-device CoreML neural speaker diarizer for meeting audio channels.
///
/// Buffers active speech at 16 kHz mono without blocking the CoreAudio / ScreenCaptureKit thread,
/// runs WeSpeaker ResNet34-LM (`CoreMLWeSpeakerEmbedder`) asynchronously on a dedicated serial
/// queue to produce 256-D voiceprint embeddings, and performs online cosine clustering with
/// pending-speaker confirmation, switch hysteresis, and a monotonic speaker timeline so finalized
/// transcript segments are attributed to the speaker who actually spoke during `[startMs, endMs]`.
final class OnDeviceSpeakerDiarizer: @unchecked Sendable {
    private struct Cluster: Sendable {
        let label: String
        var centroid: [Double]
        var sampleCount: Int
    }

    private struct PendingCluster: Sendable {
        var centroid: [Double]
        var windowCount: Int
        var timestamps: [Int64]
    }

    private struct TimelineEntry: Sendable {
        var atMs: Int64
        var label: String
    }

    private struct State: Sendable {
        var settings: SpeakerDiarizationSettings
        var extractor: (any SpeakerEmbeddingExtractor)?
        var clusters: [Cluster] = []
        var currentLabel: String
        var pendingLabel: String?
        var pendingStreak: Int = 0
        var pendingNewCluster: PendingCluster?
        var speechBuffer16k: [Float] = []
        var samplesSinceLastEval: Int = 0
        var inFlightInferences: Int = 0
        var generation: Int = 0
        var timeline: [TimelineEntry] = []
        var telemetry: DiarizationTelemetry
    }

    private let state: OSAllocatedUnfairLock<State>
    private let firstSpeakerLabel: String
    private let synchronousInference: Bool
    private let inferenceQueue = DispatchQueue(label: "vesper.recorder.speaker-embed", qos: .userInitiated)
    private let onStateChanged: (@Sendable () -> Void)?

    init(
        firstSpeakerLabel: String = "Speaker 1",
        settings: SpeakerDiarizationSettings = .default,
        extractor: (any SpeakerEmbeddingExtractor)? = nil,
        synchronousInference: Bool = false,
        onStateChanged: (@Sendable () -> Void)? = nil
    ) {
        let trimmed = firstSpeakerLabel.trimmingCharacters(in: .whitespacesAndNewlines)
        let resolvedFirst = trimmed.isEmpty ? "Speaker 1" : trimmed
        let clampedSettings = settings.clamped()
        self.firstSpeakerLabel = resolvedFirst
        self.synchronousInference = synchronousInference
        self.onStateChanged = onStateChanged
        let initialTelemetry = DiarizationTelemetry(
            activeSpeakerLabel: resolvedFirst,
            embeddingDimension: extractor?.embeddingDimension ?? 0,
            confirmationRequiredWindows: clampedSettings.newClusterConfirmationWindows
        )
        self.state = OSAllocatedUnfairLock(
            initialState: State(
                settings: clampedSettings,
                extractor: extractor,
                currentLabel: resolvedFirst,
                telemetry: initialTelemetry
            )
        )
    }

    /// Hot-swaps the CoreML embedding extractor (e.g. when the on-demand model finishes loading
    /// mid-recording).
    func setExtractor(_ extractor: (any SpeakerEmbeddingExtractor)?) {
        state.withLock { st in
            st.extractor = extractor
            st.telemetry.embeddingDimension = extractor?.embeddingDimension ?? 0
        }
        onStateChanged?()
    }

    /// Updates clustering and windowing parameters live; takes effect immediately on the next
    /// buffered speech window without stopping capture.
    func updateSettings(_ settings: SpeakerDiarizationSettings) {
        let clamped = settings.clamped()
        state.withLock { st in
            st.settings = clamped
            st.telemetry.confirmationRequiredWindows = clamped.newClusterConfirmationWindows
        }
        onStateChanged?()
    }

    /// Current live diarization settings.
    func currentSettings() -> SpeakerDiarizationSettings {
        state.withLock { $0.settings }
    }

    /// Live telemetry snapshot for the in-app tuning popover.
    func telemetry() -> DiarizationTelemetry {
        state.withLock { $0.telemetry }
    }

    /// Processes an incoming audio PCM buffer on the audio thread.
    ///
    /// Resamples active speech to 16 kHz mono and dispatches neural embedding extraction on a
    /// dedicated serial queue whenever a sliding speech window is ready (or runs synchronously when
    /// configured for deterministic unit tests).
    @discardableResult
    func processAudioBuffer(_ buffer: AVAudioPCMBuffer, atMs: Int64? = nil) -> String {
        guard let samples16k = SpeakerAudioPreprocessor.extractMono16kHz(from: buffer),
              !samples16k.isEmpty
        else {
            return currentSpeakerLabel()
        }

        let rms = SpeakerAudioPreprocessor.linearRMS(samples16k)

        struct ScheduledWork {
            let extractor: any SpeakerEmbeddingExtractor
            let windowSamples: [Float]
            let atMs: Int64?
            let generation: Int
        }

        let (label, work): (String, ScheduledWork?) = state.withLock { st in
            guard rms >= st.settings.voiceActivityRMSThreshold else {
                return (st.currentLabel, nil)
            }

            if let atMs {
                Self.appendTimeline(&st.timeline, atMs: atMs, label: st.currentLabel)
            }

            guard let extractor = st.extractor else {
                return (st.currentLabel, nil)
            }

            let targetRate = SpeakerAudioPreprocessor.targetSampleRate
            let windowSamples = max(4_000, Int((st.settings.windowDurationSec * targetRate).rounded()))
            let hopSamples = max(2_000, min(windowSamples, Int((st.settings.hopDurationSec * targetRate).rounded())))

            st.speechBuffer16k.append(contentsOf: samples16k)
            st.samplesSinceLastEval += samples16k.count

            // Keep ring buffer bounded to the active window length.
            let maxBuffer = max(windowSamples, 48_000)
            if st.speechBuffer16k.count > maxBuffer {
                st.speechBuffer16k.removeFirst(st.speechBuffer16k.count - maxBuffer)
            }

            let enoughForWindow = st.speechBuffer16k.count >= windowSamples
            let enoughForHop = st.telemetry.embeddingsEvaluated == 0 || st.samplesSinceLastEval >= hopSamples
            guard enoughForWindow, enoughForHop else {
                return (st.currentLabel, nil)
            }

            // Avoid queueing unbounded CoreML work if the hardware is momentarily saturated.
            if !synchronousInference && st.inFlightInferences >= 2 {
                return (st.currentLabel, nil)
            }

            st.samplesSinceLastEval = 0
            let slice = Array(st.speechBuffer16k.suffix(windowSamples))
            if !synchronousInference {
                st.inFlightInferences += 1
            }
            return (
                st.currentLabel,
                ScheduledWork(
                    extractor: extractor,
                    windowSamples: slice,
                    atMs: atMs,
                    generation: st.generation
                )
            )
        }

        guard let work else {
            return label
        }

        if synchronousInference {
            return runInference(
                extractor: work.extractor,
                samples: work.windowSamples,
                atMs: work.atMs,
                generation: work.generation,
                decrementInFlight: false
            )
        }

        inferenceQueue.async { [weak self] in
            _ = self?.runInference(
                extractor: work.extractor,
                samples: work.windowSamples,
                atMs: work.atMs,
                generation: work.generation,
                decrementInFlight: true
            )
        }
        return label
    }

    private func runInference(
        extractor: any SpeakerEmbeddingExtractor,
        samples: [Float],
        atMs: Int64?,
        generation: Int,
        decrementInFlight: Bool
    ) -> String {
        let startNs = DispatchTime.now().uptimeNanoseconds
        let embedding = extractor.embed(samples16kHz: samples)
        let elapsedMs = Double(DispatchTime.now().uptimeNanoseconds - startNs) / 1_000_000.0

        let (label, changed): (String, Bool) = state.withLock { st in
            if decrementInFlight {
                st.inFlightInferences = max(0, st.inFlightInferences - 1)
            }
            guard st.generation == generation else {
                return (st.currentLabel, false)
            }
            guard let raw = embedding, let vector = Self.l2Normalize(raw) else {
                return (st.currentLabel, false)
            }

            st.telemetry.embeddingDimension = vector.count
            st.telemetry.inferenceMs = elapsedMs
            st.telemetry.embeddingsEvaluated += 1

            let activeLabel = Self.clusterEmbedding(
                vector: vector,
                atMs: atMs,
                firstSpeakerLabel: firstSpeakerLabel,
                state: &st
            )
            return (activeLabel, true)
        }

        if changed {
            onStateChanged?()
        }
        return label
    }

    private static func clusterEmbedding(
        vector: [Double],
        atMs: Int64?,
        firstSpeakerLabel: String,
        state st: inout State
    ) -> String {
        let settings = st.settings

        if st.clusters.isEmpty {
            let first = Cluster(label: firstSpeakerLabel, centroid: vector, sampleCount: 1)
            st.clusters.append(first)
            st.currentLabel = first.label
            st.pendingLabel = nil
            st.pendingStreak = 0
            st.pendingNewCluster = nil
            st.telemetry.activeSpeakerLabel = first.label
            st.telemetry.lastSimilarity = 1.0
            st.telemetry.closestClusterLabel = first.label
            st.telemetry.clusterCount = 1
            st.telemetry.pendingCandidateWindows = 0
            if let atMs {
                appendTimeline(&st.timeline, atMs: atMs, label: first.label)
            }
            return first.label
        }

        var bestIdx = 0
        var bestSim = -1.0
        for idx in st.clusters.indices {
            let sim = cosineSimilarity(vector, st.clusters[idx].centroid)
            if sim > bestSim {
                bestSim = sim
                bestIdx = idx
            }
        }

        st.telemetry.lastSimilarity = bestSim
        st.telemetry.minSimilarity = st.telemetry.minSimilarity.map { min($0, bestSim) } ?? bestSim
        st.telemetry.maxSimilarity = st.telemetry.maxSimilarity.map { max($0, bestSim) } ?? bestSim
        st.telemetry.closestClusterLabel = st.clusters[bestIdx].label

        if bestSim >= settings.similarityThreshold || st.clusters.count >= settings.maxSpeakers {
            st.pendingNewCluster = nil
            st.telemetry.pendingCandidateWindows = 0

            // Update the matched centroid only on confident matches (or while seeding an early
            // cluster) so borderline transition windows spanning two speakers don't pull the
            // cluster's voiceprint toward the next speaker.
            let centroidUpdateFloor = min(0.85, settings.similarityThreshold + 0.04)
            let shouldUpdateCentroid = bestSim >= settings.similarityThreshold
                && (st.clusters[bestIdx].sampleCount < 3 || bestSim >= centroidUpdateFloor)
            if shouldUpdateCentroid {
                let oldCount = min(st.clusters[bestIdx].sampleCount, 120)
                let newCount = oldCount + 1
                let wOld = Double(oldCount)
                let denom = Double(newCount)
                var updated = [Double](repeating: 0, count: vector.count)
                for i in 0..<vector.count {
                    updated[i] = (st.clusters[bestIdx].centroid[i] * wOld + vector[i]) / denom
                }
                if let normalized = l2Normalize(updated) {
                    st.clusters[bestIdx].centroid = normalized
                }
                st.clusters[bestIdx].sampleCount += 1
            }

            let candidateLabel = st.clusters[bestIdx].label
            if candidateLabel == st.currentLabel {
                st.pendingLabel = nil
                st.pendingStreak = 0
            } else {
                if st.pendingLabel == candidateLabel {
                    st.pendingStreak += 1
                } else {
                    st.pendingLabel = candidateLabel
                    st.pendingStreak = 1
                }

                if st.pendingStreak >= settings.hysteresisWindows {
                    st.currentLabel = candidateLabel
                    st.pendingLabel = nil
                    st.pendingStreak = 0
                }
            }

            st.telemetry.activeSpeakerLabel = st.currentLabel
            st.telemetry.clusterCount = st.clusters.count
            if let atMs {
                appendTimeline(&st.timeline, atMs: atMs, label: st.currentLabel)
            }
            return st.currentLabel
        }

        // Below similarity threshold: confirm a consistent new speaker across
        // `newClusterConfirmationWindows` before spawning `"Speaker N"`.
        // Cap self-consistency at 0.45 so raising `similarityThreshold` (e.g. to 0.75-0.80)
        // never prevents two consecutive windows of a real new speaker from confirming.
        st.pendingLabel = nil
        st.pendingStreak = 0

        let pendingMatchThreshold = min(settings.similarityThreshold, 0.45)
        if var pending = st.pendingNewCluster,
           cosineSimilarity(vector, pending.centroid) >= pendingMatchThreshold
        {
            let wOld = Double(pending.windowCount)
            let newCount = pending.windowCount + 1
            var merged = [Double](repeating: 0, count: vector.count)
            for i in 0..<vector.count {
                merged[i] = (pending.centroid[i] * wOld + vector[i]) / Double(newCount)
            }
            if let normalized = l2Normalize(merged) {
                pending.centroid = normalized
            }
            pending.windowCount = newCount
            if let atMs {
                pending.timestamps.append(atMs)
            }
            st.pendingNewCluster = pending
        } else {
            st.pendingNewCluster = PendingCluster(
                centroid: vector,
                windowCount: 1,
                timestamps: atMs.map { [$0] } ?? []
            )
        }

        if let pending = st.pendingNewCluster,
           pending.windowCount >= settings.newClusterConfirmationWindows
        {
            let nextLabel = "Speaker \(st.clusters.count + 1)"
            st.clusters.append(
                Cluster(label: nextLabel, centroid: pending.centroid, sampleCount: pending.windowCount)
            )
            st.currentLabel = nextLabel
            st.pendingNewCluster = nil
            st.telemetry.pendingCandidateWindows = 0

            // Back-attribute the confirmation window's timeline entries so the new speaker's
            // opening utterance gets attributed to them instead of the previous speaker.
            if let earliestPending = pending.timestamps.min(), let latestPending = pending.timestamps.max() {
                let windowLeadMs = Int64((settings.windowDurationSec * 1000.0).rounded())
                let relabelStart = max(0, earliestPending - windowLeadMs)
                for idx in st.timeline.indices where st.timeline[idx].atMs >= relabelStart && st.timeline[idx].atMs <= latestPending {
                    st.timeline[idx].label = nextLabel
                }
            }
            if let atMs {
                appendTimeline(&st.timeline, atMs: atMs, label: nextLabel)
            }
        } else {
            st.telemetry.pendingCandidateWindows = st.pendingNewCluster?.windowCount ?? 0
            if let atMs {
                appendTimeline(&st.timeline, atMs: atMs, label: st.currentLabel)
            }
        }

        st.telemetry.activeSpeakerLabel = st.currentLabel
        st.telemetry.clusterCount = st.clusters.count
        return st.currentLabel
    }

    /// Returns the most recently active speaker cluster label.
    func currentSpeakerLabel() -> String {
        state.withLock { $0.currentLabel }
    }

    /// Returns the dominant speaker label observed during `[startMs, endMs]` (with a small
    /// boundary pad), falling back to `currentSpeakerLabel()` if no timeline entries overlap.
    func dominantSpeakerLabel(from startMs: Int64, to endMs: Int64) -> String {
        let low = min(startMs, endMs) - 250
        let high = max(startMs, endMs) + 250
        return state.withLock { st in
            guard !st.timeline.isEmpty else { return st.currentLabel }
            var counts: [String: Int] = [:]
            var lastSeen: [String: Int64] = [:]
            for entry in st.timeline.reversed() {
                if entry.atMs < low {
                    break
                }
                if entry.atMs <= high {
                    counts[entry.label, default: 0] += 1
                    if lastSeen[entry.label] == nil {
                        lastSeen[entry.label] = entry.atMs
                    }
                }
            }
            guard !counts.isEmpty else { return st.currentLabel }
            return counts.max { lhs, rhs in
                if lhs.value != rhs.value {
                    return lhs.value < rhs.value
                }
                return (lastSeen[lhs.key] ?? 0) < (lastSeen[rhs.key] ?? 0)
            }?.key ?? st.currentLabel
        }
    }

    /// Returns the ordered list of detected speaker cluster labels.
    func detectedClusterLabels() -> [String] {
        state.withLock { $0.clusters.map(\.label) }
    }

    /// Returns neural cluster centroids (256-D WeSpeaker embeddings) formatted for
    /// `RecordingsAPI.matchSpeakers(...)`.
    func clusterEmbeddings() -> [SpeakerClusterInput] {
        state.withLock { st in
            st.clusters.map { cluster in
                SpeakerClusterInput(
                    clusterLabel: cluster.label,
                    embedding: cluster.centroid
                )
            }
        }
    }

    /// Clears all detected clusters, speech buffers, pending windows, and timeline history while
    /// keeping the loaded CoreML extractor and live settings intact.
    func reset() {
        state.withLock { st in
            st.generation &+= 1
            st.clusters.removeAll()
            st.currentLabel = firstSpeakerLabel
            st.pendingLabel = nil
            st.pendingStreak = 0
            st.pendingNewCluster = nil
            st.speechBuffer16k.removeAll(keepingCapacity: true)
            st.samplesSinceLastEval = 0
            st.timeline.removeAll()
            st.telemetry = DiarizationTelemetry(
                activeSpeakerLabel: firstSpeakerLabel,
                embeddingDimension: st.extractor?.embeddingDimension ?? 0,
                confirmationRequiredWindows: st.settings.newClusterConfirmationWindows
            )
        }
        onStateChanged?()
    }

    private static func appendTimeline(_ timeline: inout [TimelineEntry], atMs: Int64, label: String) {
        if let last = timeline.last, last.label == label, atMs >= last.atMs, atMs - last.atMs < 150 {
            return
        }
        timeline.append(TimelineEntry(atMs: atMs, label: label))
        let cutoff = atMs - 120_000
        if timeline.count > 256, let firstKeep = timeline.firstIndex(where: { $0.atMs >= cutoff }) {
            if firstKeep > 0 {
                timeline.removeFirst(firstKeep)
            }
        }
    }

    private static func l2Normalize(_ vector: [Double]) -> [Double]? {
        var normSq = 0.0
        for v in vector {
            guard v.isFinite else { return nil }
            normSq += v * v
        }
        guard normSq > 1e-12 else { return nil }
        let invNorm = 1.0 / sqrt(normSq)
        return vector.map { $0 * invNorm }
    }

    static func cosineSimilarity(_ a: [Double], _ b: [Double]) -> Double {
        guard a.count == b.count, !a.isEmpty else { return 0 }
        var dot = 0.0
        var normA = 0.0
        var normB = 0.0
        for i in 0..<a.count {
            dot += a[i] * b[i]
            normA += a[i] * a[i]
            normB += b[i] * b[i]
        }
        guard normA > 0, normB > 0 else { return 0 }
        return dot / (sqrt(normA) * sqrt(normB))
    }
}

import AVFoundation
import Foundation
import os
import VesperCore

/// User-tunable parameters for on-device CoreML neural speaker diarization (Pyannote 3.0 powerset
/// segmentation + WeSpeaker ResNet34-LM embeddings).
/// Persisted in `UserDefaults` and applied live mid-recording without restarting capture.
struct SpeakerDiarizationSettings: Codable, Equatable, Sendable {
    static let defaultsKey = "vesper.recorder.diarizationSettings.v2"

    /// Minimum cosine similarity (`0.15...0.90`) between a 256-D WeSpeaker embedding and an
    /// existing speaker centroid to count as the same speaker. Lower merges more; higher splits more.
    var similarityThreshold: Double = 0.50
    /// Seconds of speech (`0.75...3.0`) evaluated per diarization step.
    var windowDurationSec: Double = 1.5
    /// Seconds of new active speech (`0.35...1.5`) before sliding the window and re-evaluating.
    var hopDurationSec: Double = 0.75
    /// Consecutive self-consistent clean windows (`1...4`) required before creating a new speaker.
    var newClusterConfirmationWindows: Int = 2
    /// Consecutive windows (`1...4`) matching another existing speaker before switching active label.
    var hysteresisWindows: Int = 2
    /// Minimum linear RMS energy (`0.002...0.050`) required for a buffer to trigger speech processing.
    var voiceActivityRMSThreshold: Float = 0.010
    /// Maximum number of distinct speaker clusters tracked per channel (`1...12`).
    var maxSpeakers: Int = 8
    /// Fraction of speech frames (`0.15...0.75`) with simultaneous overlapping speakers required
    /// to classify a window as crosstalk and suppress clustering.
    var overlapThreshold: Double = 0.35
    /// When `true`, heavy crosstalk windows are labeled `"Multiple"` instead of guessing one
    /// speaker (crosstalk is always masked out of cluster centroids regardless of this setting).
    var labelCrosstalkAsMultiple: Bool = true

    static let `default` = SpeakerDiarizationSettings()

    enum CodingKeys: String, CodingKey {
        case similarityThreshold
        case windowDurationSec
        case hopDurationSec
        case newClusterConfirmationWindows
        case hysteresisWindows
        case voiceActivityRMSThreshold
        case maxSpeakers
        case overlapThreshold
        case labelCrosstalkAsMultiple
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = Self.default
        self.similarityThreshold = try c.decodeIfPresent(Double.self, forKey: .similarityThreshold) ?? d.similarityThreshold
        self.windowDurationSec = try c.decodeIfPresent(Double.self, forKey: .windowDurationSec) ?? d.windowDurationSec
        self.hopDurationSec = try c.decodeIfPresent(Double.self, forKey: .hopDurationSec) ?? d.hopDurationSec
        self.newClusterConfirmationWindows = try c.decodeIfPresent(Int.self, forKey: .newClusterConfirmationWindows) ?? d.newClusterConfirmationWindows
        self.hysteresisWindows = try c.decodeIfPresent(Int.self, forKey: .hysteresisWindows) ?? d.hysteresisWindows
        self.voiceActivityRMSThreshold = try c.decodeIfPresent(Float.self, forKey: .voiceActivityRMSThreshold) ?? d.voiceActivityRMSThreshold
        self.maxSpeakers = try c.decodeIfPresent(Int.self, forKey: .maxSpeakers) ?? d.maxSpeakers
        self.overlapThreshold = try c.decodeIfPresent(Double.self, forKey: .overlapThreshold) ?? d.overlapThreshold
        self.labelCrosstalkAsMultiple = try c.decodeIfPresent(Bool.self, forKey: .labelCrosstalkAsMultiple) ?? d.labelCrosstalkAsMultiple
    }

    func clamped() -> SpeakerDiarizationSettings {
        var copy = self
        copy.similarityThreshold = min(0.90, max(0.15, copy.similarityThreshold))
        copy.windowDurationSec = min(3.0, max(0.75, copy.windowDurationSec))
        copy.hopDurationSec = min(copy.windowDurationSec, min(1.5, max(0.35, copy.hopDurationSec)))
        copy.newClusterConfirmationWindows = min(4, max(1, copy.newClusterConfirmationWindows))
        copy.hysteresisWindows = min(4, max(1, copy.hysteresisWindows))
        copy.voiceActivityRMSThreshold = min(0.050, max(0.002, copy.voiceActivityRMSThreshold))
        copy.maxSpeakers = min(12, max(1, copy.maxSpeakers))
        copy.overlapThreshold = min(0.75, max(0.15, copy.overlapThreshold))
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
    var segmentationMs: Double?
    var segmentationActive: Bool = false
    var embeddingsEvaluated: Int = 0
    var overlapRatio: Double = 0
    var isOverlapActive: Bool = false
    var overlapWindowsDetected: Int = 0
    var activeLocalSpeakers: Int = 0
    var pendingCandidateWindows: Int = 0
    var confirmationRequiredWindows: Int = 2
}

/// Thread-safe, on-device CoreML neural speaker diarizer for meeting and tabletop audio channels.
///
/// Runs a two-stage Apple Neural Engine pipeline on a dedicated serial queue without ever blocking
/// CoreAudio or ScreenCaptureKit callbacks:
/// 1. **Pyannote 3.0 powerset segmentation (`CoreMLPyannoteSegmenter`):** Detects frame-level
///    silence, single-speaker intervals, and simultaneous overlapping speech (crosstalk) across a
///    continuous 10-second rolling 16 kHz buffer. Heavy crosstalk is masked out of clustering and
///    attributed as `"Multiple"` instead of inventing phantom speakers.
/// 2. **WeSpeaker ResNet34-LM (`CoreMLWeSpeakerEmbedder`):** Extracts 256-D voiceprints strictly
///    from clean, single-speaker frames and clusters them online with confirmation, switch
///    hysteresis, centroid-pollution guards, and retroactive relabeling of opening utterances.
final class OnDeviceSpeakerDiarizer: @unchecked Sendable {
    /// Reserved transcript speaker label emitted during heavy overlapping speech (crosstalk).
    /// Never stored as a voiceprint cluster or submitted to `MatchSpeakers`.
    static let overlapSpeakerLabel = "Multiple"

    static func isOverlapLabel(_ label: String) -> Bool {
        label.trimmingCharacters(in: .whitespacesAndNewlines)
            .caseInsensitiveCompare(overlapSpeakerLabel) == .orderedSame
    }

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
        var segmenter: (any SpeakerActivitySegmenter)?
        var clusters: [Cluster] = []
        var currentLabel: String
        var lastRealSpeakerLabel: String
        var pendingLabel: String?
        var pendingStreak: Int = 0
        var pendingNewCluster: PendingCluster?
        /// Continuous 16 kHz mono ring buffer (retaining pauses/silence for Pyannote BiLSTM).
        var rollingAudio16k: [Float] = []
        /// Active-speech-only ring buffer used as fallback when no segmentation model is loaded.
        var speechBuffer16k: [Float] = []
        var activeSamplesSinceLastEval: Int = 0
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
    private let onTimelineRelabeled: (@Sendable (Int64, Int64, String) -> Void)?

    init(
        firstSpeakerLabel: String = "Speaker 1",
        settings: SpeakerDiarizationSettings = .default,
        extractor: (any SpeakerEmbeddingExtractor)? = nil,
        segmenter: (any SpeakerActivitySegmenter)? = nil,
        synchronousInference: Bool = false,
        onStateChanged: (@Sendable () -> Void)? = nil,
        onTimelineRelabeled: (@Sendable (Int64, Int64, String) -> Void)? = nil
    ) {
        let trimmed = firstSpeakerLabel.trimmingCharacters(in: .whitespacesAndNewlines)
        let resolvedFirst = trimmed.isEmpty ? "Speaker 1" : trimmed
        let clampedSettings = settings.clamped()
        self.firstSpeakerLabel = resolvedFirst
        self.synchronousInference = synchronousInference
        self.onStateChanged = onStateChanged
        self.onTimelineRelabeled = onTimelineRelabeled
        let initialTelemetry = DiarizationTelemetry(
            activeSpeakerLabel: resolvedFirst,
            embeddingDimension: extractor?.embeddingDimension ?? 0,
            segmentationActive: segmenter != nil,
            confirmationRequiredWindows: clampedSettings.newClusterConfirmationWindows
        )
        self.state = OSAllocatedUnfairLock(
            initialState: State(
                settings: clampedSettings,
                extractor: extractor,
                segmenter: segmenter,
                currentLabel: resolvedFirst,
                lastRealSpeakerLabel: resolvedFirst,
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

    /// Hot-swaps the CoreML powerset segmentation model (e.g. when `pyannote_segmentation.mlmodelc`
    /// finishes loading mid-recording).
    func setSegmenter(_ segmenter: (any SpeakerActivitySegmenter)?) {
        state.withLock { st in
            st.segmenter = segmenter
            st.telemetry.segmentationActive = segmenter != nil
        }
        onStateChanged?()
    }

    /// Updates clustering, overlap, and windowing parameters live; takes effect immediately on the
    /// next buffered speech window without stopping capture.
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
    /// Maintains a continuous 16 kHz mono ring buffer (for Pyannote segmentation) plus an
    /// active-speech fallback buffer, and dispatches neural inference on a bounded serial queue
    /// whenever enough new speech has accumulated.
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
            let segmenter: (any SpeakerActivitySegmenter)?
            let continuousSamples: [Float]
            let fallbackSpeechSamples: [Float]
            let windowSamples: Int
            let atMs: Int64?
            let generation: Int
        }

        let (label, work): (String, ScheduledWork?) = state.withLock { st in
            let maxContinuous = max(160_000, st.segmenter?.maxChunkSamples ?? 160_000)
            st.rollingAudio16k.append(contentsOf: samples16k)
            if st.rollingAudio16k.count > maxContinuous {
                st.rollingAudio16k.removeFirst(st.rollingAudio16k.count - maxContinuous)
            }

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
            st.activeSamplesSinceLastEval += samples16k.count

            let maxFallback = max(windowSamples, 48_000)
            if st.speechBuffer16k.count > maxFallback {
                st.speechBuffer16k.removeFirst(st.speechBuffer16k.count - maxFallback)
            }

            let hasEnoughAudio: Bool
            if st.segmenter != nil {
                hasEnoughAudio = st.rollingAudio16k.count >= windowSamples
            } else {
                hasEnoughAudio = st.speechBuffer16k.count >= windowSamples
            }

            let firstEval = st.telemetry.embeddingsEvaluated == 0 && st.telemetry.overlapWindowsDetected == 0
            let enoughForHop = firstEval || st.activeSamplesSinceLastEval >= hopSamples
            guard hasEnoughAudio, enoughForHop else {
                return (st.currentLabel, nil)
            }

            // Avoid queueing unbounded CoreML work if the hardware is momentarily saturated.
            if !synchronousInference && st.inFlightInferences >= 2 {
                return (st.currentLabel, nil)
            }

            st.activeSamplesSinceLastEval = 0
            let continuousSlice = st.segmenter != nil ? st.rollingAudio16k : []
            let fallbackSlice = Array(st.speechBuffer16k.suffix(windowSamples))
            if !synchronousInference {
                st.inFlightInferences += 1
            }
            return (
                st.currentLabel,
                ScheduledWork(
                    extractor: extractor,
                    segmenter: st.segmenter,
                    continuousSamples: continuousSlice,
                    fallbackSpeechSamples: fallbackSlice,
                    windowSamples: windowSamples,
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
                segmenter: work.segmenter,
                continuousSamples: work.continuousSamples,
                fallbackSpeechSamples: work.fallbackSpeechSamples,
                windowSamples: work.windowSamples,
                atMs: work.atMs,
                generation: work.generation,
                decrementInFlight: false
            )
        }

        inferenceQueue.async { [weak self] in
            _ = self?.runInference(
                extractor: work.extractor,
                segmenter: work.segmenter,
                continuousSamples: work.continuousSamples,
                fallbackSpeechSamples: work.fallbackSpeechSamples,
                windowSamples: work.windowSamples,
                atMs: work.atMs,
                generation: work.generation,
                decrementInFlight: true
            )
        }
        return label
    }

    private func runInference(
        extractor: any SpeakerEmbeddingExtractor,
        segmenter: (any SpeakerActivitySegmenter)?,
        continuousSamples: [Float],
        fallbackSpeechSamples: [Float],
        windowSamples: Int,
        atMs: Int64?,
        generation: Int,
        decrementInFlight: Bool
    ) -> String {
        let currentSettings = state.withLock { $0.settings }

        var samplesToEmbed = fallbackSpeechSamples
        var measuredOverlapRatio = 0.0
        var activeLocalSpeakers = 1
        var segmentationMs: Double?
        var detectedHeavyOverlap = false
        var neuralNonSpeech = false
        var cleanSpeechDurationSec = Double(fallbackSpeechSamples.count) / SpeakerAudioPreprocessor.targetSampleRate

        if let segmenter, !continuousSamples.isEmpty {
            let segStartNs = DispatchTime.now().uptimeNanoseconds
            let segResult = segmenter.segment(samples16kHz: continuousSamples)
            segmentationMs = Double(DispatchTime.now().uptimeNanoseconds - segStartNs) / 1_000_000.0

            if let segResult, !segResult.frames.isEmpty {
                let analysis = Self.analyzeSegmentationWindow(
                    result: segResult,
                    windowSamples: windowSamples,
                    overlapThreshold: currentSettings.overlapThreshold
                )
                measuredOverlapRatio = analysis.overlapRatio
                activeLocalSpeakers = analysis.activeLocalSpeakers

                if !analysis.hasSpeech {
                    neuralNonSpeech = true
                } else if analysis.isHeavyOverlap {
                    detectedHeavyOverlap = true
                } else if let targetLocal = analysis.dominantSoloSpeaker {
                    let targetExtractSamples = max(windowSamples, 32_000)
                    let cleanSamples = Self.extractCleanSoloSamples(
                        from: continuousSamples,
                        segmentation: segResult,
                        localSpeaker: targetLocal,
                        maxSamples: targetExtractSamples
                    )
                    // Require at least ~0.35 s of clean single-speaker audio before running WeSpeaker.
                    let minCleanSamples = 5_600
                    if cleanSamples.count >= minCleanSamples {
                        samplesToEmbed = cleanSamples
                        cleanSpeechDurationSec = Double(cleanSamples.count) / SpeakerAudioPreprocessor.targetSampleRate
                    } else {
                        neuralNonSpeech = true
                    }
                } else {
                    // Speech frames existed, but none had a clean solo speaker (ambiguous/mixed).
                    detectedHeavyOverlap = true
                    measuredOverlapRatio = max(measuredOverlapRatio, currentSettings.overlapThreshold)
                    activeLocalSpeakers = max(2, activeLocalSpeakers)
                }
            }
        }

        let finalSegmentationMs = segmentationMs
        let finalOverlapRatio = measuredOverlapRatio
        let finalActiveSpeakers = activeLocalSpeakers
        let finalCleanSpeechDurationSec = cleanSpeechDurationSec

        if neuralNonSpeech {
            let label: String = state.withLock { st in
                if decrementInFlight {
                    st.inFlightInferences = max(0, st.inFlightInferences - 1)
                }
                guard st.generation == generation else { return st.currentLabel }
                st.telemetry.segmentationMs = finalSegmentationMs
                st.telemetry.segmentationActive = segmenter != nil
                st.telemetry.overlapRatio = finalOverlapRatio
                st.telemetry.isOverlapActive = false
                st.telemetry.activeLocalSpeakers = 0
                return st.currentLabel
            }
            onStateChanged?()
            return label
        }

        if detectedHeavyOverlap {
            let (label, changed): (String, Bool) = state.withLock { st in
                if decrementInFlight {
                    st.inFlightInferences = max(0, st.inFlightInferences - 1)
                }
                guard st.generation == generation else { return (st.currentLabel, false) }
                st.telemetry.segmentationMs = finalSegmentationMs
                st.telemetry.segmentationActive = segmenter != nil
                let nextLabel = Self.recordOverlapWindow(
                    overlapRatio: finalOverlapRatio,
                    activeLocalSpeakers: max(2, finalActiveSpeakers),
                    atMs: atMs,
                    state: &st
                )
                return (nextLabel, true)
            }
            if changed {
                onStateChanged?()
            }
            return label
        }

        let startNs = DispatchTime.now().uptimeNanoseconds
        let embedding = extractor.embed(samples16kHz: samplesToEmbed)
        let elapsedMs = Double(DispatchTime.now().uptimeNanoseconds - startNs) / 1_000_000.0

        let (label, changed, relabelEvent): (String, Bool, (Int64, Int64, String)?) = state.withLock { st in
            if decrementInFlight {
                st.inFlightInferences = max(0, st.inFlightInferences - 1)
            }
            guard st.generation == generation else {
                return (st.currentLabel, false, nil)
            }
            st.telemetry.segmentationMs = finalSegmentationMs
            st.telemetry.segmentationActive = segmenter != nil
            guard let raw = embedding, let vector = Self.l2Normalize(raw) else {
                return (st.currentLabel, false, nil)
            }

            st.telemetry.embeddingDimension = vector.count
            st.telemetry.inferenceMs = elapsedMs
            st.telemetry.embeddingsEvaluated += 1
            st.telemetry.overlapRatio = finalOverlapRatio
            st.telemetry.isOverlapActive = false
            st.telemetry.activeLocalSpeakers = max(1, finalActiveSpeakers)

            let (activeLabel, relabeled) = Self.clusterEmbedding(
                vector: vector,
                atMs: atMs,
                firstSpeakerLabel: firstSpeakerLabel,
                overlapRatio: finalOverlapRatio,
                cleanSpeechDurationSec: finalCleanSpeechDurationSec,
                usedNeuralSegmentation: segmenter != nil,
                state: &st
            )
            return (activeLabel, true, relabeled)
        }

        if let (fromMs, toMs, newLabel) = relabelEvent {
            onTimelineRelabeled?(fromMs, toMs, newLabel)
        }
        if changed {
            onStateChanged?()
        }
        return label
    }

    // MARK: - Segmentation Analysis & Clean-Frame Extraction

    struct WindowSegmentationAnalysis: Equatable, Sendable {
        let hasSpeech: Bool
        let overlapRatio: Double
        let isHeavyOverlap: Bool
        let dominantSoloSpeaker: Int?
        let activeLocalSpeakers: Int
    }

    /// Summarizes the tail `windowSamples` of a segmentation result to decide between non-speech,
    /// heavy overlapping crosstalk, or a clean dominant solo speaker.
    static func analyzeSegmentationWindow(
        result: SpeakerSegmentationResult,
        windowSamples: Int,
        overlapThreshold: Double
    ) -> WindowSegmentationAnalysis {
        let frames = result.frames
        guard !frames.isEmpty, result.samplesPerFrame > 0 else {
            return WindowSegmentationAnalysis(
                hasSpeech: false,
                overlapRatio: 0,
                isHeavyOverlap: false,
                dominantSoloSpeaker: nil,
                activeLocalSpeakers: 0
            )
        }

        let evalFrameCount = max(1, min(frames.count, Int((Double(windowSamples) / result.samplesPerFrame).rounded())))
        let startIdx = frames.count - evalFrameCount
        let evalFrames = frames[startIdx..<frames.count]

        var speechFrames = 0
        var overlapFrames = 0
        var soloCounts: [Int: Int] = [:]
        var soloLastIndex: [Int: Int] = [:]
        var maxSimultaneous = 0

        for (offset, frame) in evalFrames.enumerated() {
            if frame.activeSpeakerCount > maxSimultaneous {
                maxSimultaneous = frame.activeSpeakerCount
            }
            guard frame.isSpeech else { continue }
            speechFrames += 1
            if frame.isOverlap {
                overlapFrames += 1
            } else if let solo = frame.soloLocalSpeaker {
                soloCounts[solo, default: 0] += 1
                soloLastIndex[solo] = offset
            }
        }

        let speechFraction = Double(speechFrames) / Double(evalFrames.count)
        guard speechFrames > 0, speechFraction >= 0.12 else {
            return WindowSegmentationAnalysis(
                hasSpeech: false,
                overlapRatio: 0,
                isHeavyOverlap: false,
                dominantSoloSpeaker: nil,
                activeLocalSpeakers: 0
            )
        }

        let overlapRatio = Double(overlapFrames) / Double(speechFrames)
        let isHeavyOverlap = overlapRatio >= overlapThreshold

        // Pick the solo local speaker with the most frames in this window; if a second speaker
        // spoke almost as much (>= 75% as many frames) and spoke *more recently*, prefer the more
        // recent speaker so rapid turn handoffs switch promptly.
        var dominantSolo: Int?
        if let topCount = soloCounts.values.max(), topCount > 0 {
            let contenderFloor = max(1, Int((Double(topCount) * 0.75).rounded(.down)))
            dominantSolo = soloCounts
                .filter { $0.value >= contenderFloor }
                .max { lhs, rhs in
                    let lLast = soloLastIndex[lhs.key] ?? -1
                    let rLast = soloLastIndex[rhs.key] ?? -1
                    if lLast != rLast {
                        return lLast < rLast
                    }
                    return lhs.value < rhs.value
                }?
                .key
        }

        let estimatedSpeakers = isHeavyOverlap
            ? max(2, maxSimultaneous)
            : max(soloCounts.count > 1 ? 1 : (dominantSolo != nil ? 1 : 0), min(1, maxSimultaneous))

        return WindowSegmentationAnalysis(
            hasSpeech: true,
            overlapRatio: overlapRatio,
            isHeavyOverlap: isHeavyOverlap,
            dominantSoloSpeaker: dominantSolo,
            activeLocalSpeakers: estimatedSpeakers
        )
    }

    /// Extracts up to `maxSamples` of pure single-speaker audio for `localSpeaker` from the
    /// continuous buffer, walking backwards from the most recent frame so WeSpeaker receives only
    /// clean solo speech (zero overlap frames, zero other-speaker frames, zero silence).
    static func extractCleanSoloSamples(
        from continuousSamples: [Float],
        segmentation: SpeakerSegmentationResult,
        localSpeaker: Int,
        maxSamples: Int
    ) -> [Float] {
        guard !continuousSamples.isEmpty,
              !segmentation.frames.isEmpty,
              segmentation.samplesPerFrame > 0,
              maxSamples > 0
        else {
            return []
        }

        let totalSamples = continuousSamples.count
        let spf = segmentation.samplesPerFrame
        var ranges: [Range<Int>] = []
        var collected = 0

        for frameIdx in stride(from: segmentation.frames.count - 1, through: 0, by: -1) {
            let frame = segmentation.frames[frameIdx]
            guard frame.isSpeech, !frame.isOverlap, frame.soloLocalSpeaker == localSpeaker else {
                continue
            }
            let rawStart = max(0, Int((Double(frameIdx) * spf).rounded(.down)))
            let rawEnd = min(totalSamples, Int((Double(frameIdx + 1) * spf).rounded(.up)))
            guard rawEnd > rawStart else { continue }

            let needed = maxSamples - collected
            let rangeStart = (rawEnd - rawStart) > needed ? (rawEnd - needed) : rawStart
            let range = rangeStart..<rawEnd
            if let last = ranges.last, range.upperBound == last.lowerBound {
                ranges[ranges.count - 1] = range.lowerBound..<last.upperBound
            } else {
                ranges.append(range)
            }
            collected += range.count
            if collected >= maxSamples {
                break
            }
        }

        guard collected > 0 else { return [] }
        var out: [Float] = []
        out.reserveCapacity(collected)
        for range in ranges.reversed() {
            out.append(contentsOf: continuousSamples[range])
        }
        return out
    }

    // MARK: - Clustering & Overlap Protection

    private static func recordOverlapWindow(
        overlapRatio: Double,
        activeLocalSpeakers: Int,
        atMs: Int64?,
        state st: inout State
    ) -> String {
        st.pendingNewCluster = nil
        st.pendingLabel = nil
        st.pendingStreak = 0
        st.telemetry.pendingCandidateWindows = 0
        st.telemetry.overlapRatio = overlapRatio
        st.telemetry.isOverlapActive = true
        st.telemetry.overlapWindowsDetected += 1
        st.telemetry.activeLocalSpeakers = max(2, activeLocalSpeakers)

        if st.settings.labelCrosstalkAsMultiple {
            st.currentLabel = overlapSpeakerLabel
            if let atMs {
                let hopMs = Int64((st.settings.hopDurationSec * 1000.0).rounded())
                let backStart = max(0, atMs - hopMs)
                for idx in st.timeline.indices where st.timeline[idx].atMs >= backStart && st.timeline[idx].atMs <= atMs {
                    st.timeline[idx].label = overlapSpeakerLabel
                }
                appendTimeline(&st.timeline, atMs: atMs, label: overlapSpeakerLabel)
            }
        } else if let atMs {
            appendTimeline(&st.timeline, atMs: atMs, label: st.lastRealSpeakerLabel)
        }

        st.telemetry.activeSpeakerLabel = st.currentLabel
        st.telemetry.clusterCount = st.clusters.count
        return st.currentLabel
    }

    /// Fallback crosstalk detector used when Pyannote segmentation isn't loaded: checks whether an
    /// unmatched embedding sits tightly inside the 2-speaker linear subspace spanned by the two
    /// closest known speaker centroids with meaningful similarity to both.
    static func isLikelyTwoSpeakerMixture(
        vector: [Double],
        centroids: [[Double]]
    ) -> (isMixture: Bool, explainedEnergy: Double) {
        guard centroids.count >= 2 else { return (false, 0) }
        var scored: [(index: Int, sim: Double)] = []
        scored.reserveCapacity(centroids.count)
        for (idx, c) in centroids.enumerated() {
            scored.append((idx, cosineSimilarity(vector, c)))
        }
        scored.sort { $0.sim > $1.sim }
        let top1 = scored[0]
        let top2 = scored[1]
        guard top1.sim >= 0.22, top2.sim >= 0.22 else {
            return (false, 0)
        }

        let u1 = centroids[top1.index]
        let c2 = centroids[top2.index]
        guard u1.count == vector.count, c2.count == vector.count else {
            return (false, 0)
        }

        let dot12 = dotProduct(u1, c2)
        var orth = [Double](repeating: 0, count: vector.count)
        for i in 0..<vector.count {
            orth[i] = c2[i] - dot12 * u1[i]
        }
        guard let u2 = l2Normalize(orth) else {
            return (false, 0)
        }

        let p1 = dotProduct(vector, u1)
        let p2 = dotProduct(vector, u2)
        let explainedEnergy = min(1.0, max(0.0, p1 * p1 + p2 * p2))
        return (explainedEnergy >= 0.65, explainedEnergy)
    }

    private static func clusterEmbedding(
        vector: [Double],
        atMs: Int64?,
        firstSpeakerLabel: String,
        overlapRatio: Double,
        cleanSpeechDurationSec: Double,
        usedNeuralSegmentation: Bool,
        state st: inout State
    ) -> (label: String, relabeled: (Int64, Int64, String)?) {
        let settings = st.settings

        if st.clusters.isEmpty {
            let first = Cluster(label: firstSpeakerLabel, centroid: vector, sampleCount: 1)
            st.clusters.append(first)
            st.currentLabel = first.label
            st.lastRealSpeakerLabel = first.label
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
            return (first.label, nil)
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

        // Fallback subspace mixture check when running without Pyannote segmentation.
        if !usedNeuralSegmentation,
           bestSim < settings.similarityThreshold,
           st.clusters.count >= 2
        {
            let mixture = isLikelyTwoSpeakerMixture(
                vector: vector,
                centroids: st.clusters.map(\.centroid)
            )
            if mixture.isMixture {
                let label = recordOverlapWindow(
                    overlapRatio: mixture.explainedEnergy,
                    activeLocalSpeakers: 2,
                    atMs: atMs,
                    state: &st
                )
                return (label, nil)
            }
        }

        if bestSim >= settings.similarityThreshold || st.clusters.count >= settings.maxSpeakers {
            st.pendingNewCluster = nil
            st.telemetry.pendingCandidateWindows = 0

            // Only update established cluster centroids on clean, confident single-speaker matches
            // so mild overlap or turn boundaries never drift a voiceprint toward another speaker.
            let centroidUpdateFloor = min(0.85, settings.similarityThreshold + 0.04)
            let isCleanForCentroid = overlapRatio <= 0.10
            let shouldUpdateCentroid = isCleanForCentroid
                && bestSim >= settings.similarityThreshold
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
            let exitingOverlap = isOverlapLabel(st.currentLabel)
            if candidateLabel == st.currentLabel {
                st.pendingLabel = nil
                st.pendingStreak = 0
            } else if exitingOverlap {
                // Exit "Multiple" immediately once a clean single speaker resumes, and clear any
                // stale "Multiple" ticks written during this clean hop.
                st.currentLabel = candidateLabel
                st.lastRealSpeakerLabel = candidateLabel
                st.pendingLabel = nil
                st.pendingStreak = 0
                if let atMs, overlapRatio <= 0.15 {
                    let hopMs = Int64((settings.hopDurationSec * 1000.0).rounded())
                    let backStart = max(0, atMs - hopMs)
                    for idx in st.timeline.indices where st.timeline[idx].atMs >= backStart && st.timeline[idx].atMs <= atMs {
                        if isOverlapLabel(st.timeline[idx].label) {
                            st.timeline[idx].label = candidateLabel
                        }
                    }
                }
            } else {
                if st.pendingLabel == candidateLabel {
                    st.pendingStreak += 1
                } else {
                    st.pendingLabel = candidateLabel
                    st.pendingStreak = 1
                }

                if st.pendingStreak >= settings.hysteresisWindows {
                    st.currentLabel = candidateLabel
                    st.lastRealSpeakerLabel = candidateLabel
                    st.pendingLabel = nil
                    st.pendingStreak = 0
                }
            }

            st.telemetry.activeSpeakerLabel = st.currentLabel
            st.telemetry.clusterCount = st.clusters.count
            if let atMs {
                appendTimeline(&st.timeline, atMs: atMs, label: st.currentLabel)
            }
            return (st.currentLabel, nil)
        }

        // Below similarity threshold: never seed or confirm a new speaker from noisy/partially
        // overlapped or ultra-short snippets.
        if overlapRatio > 0.20 || cleanSpeechDurationSec < 0.45 {
            st.telemetry.activeSpeakerLabel = st.currentLabel
            st.telemetry.clusterCount = st.clusters.count
            if let atMs {
                appendTimeline(&st.timeline, atMs: atMs, label: st.currentLabel)
            }
            return (st.currentLabel, nil)
        }

        // Confirm a consistent new speaker across `newClusterConfirmationWindows` before spawning
        // `"Speaker N"`. Cap self-consistency at 0.45 so raising `similarityThreshold` (e.g. to
        // 0.75-0.80) never prevents two consecutive windows of a real new speaker from confirming.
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

        var relabeled: (Int64, Int64, String)?
        if let pending = st.pendingNewCluster,
           pending.windowCount >= settings.newClusterConfirmationWindows
        {
            let nextLabel = "Speaker \(st.clusters.count + 1)"
            st.clusters.append(
                Cluster(label: nextLabel, centroid: pending.centroid, sampleCount: pending.windowCount)
            )
            st.currentLabel = nextLabel
            st.lastRealSpeakerLabel = nextLabel
            st.pendingNewCluster = nil
            st.telemetry.pendingCandidateWindows = 0

            // Back-attribute the confirmation window's timeline entries (and notify the capture
            // engine so any opening transcript segment finalized during confirmation gets updated
            // cleanly to the new speaker).
            if let earliestPending = pending.timestamps.min(), let latestPending = pending.timestamps.max() {
                let windowLeadMs = Int64((settings.windowDurationSec * 1000.0).rounded())
                let relabelStart = max(0, earliestPending - windowLeadMs)
                for idx in st.timeline.indices where st.timeline[idx].atMs >= relabelStart && st.timeline[idx].atMs <= latestPending {
                    if !isOverlapLabel(st.timeline[idx].label) {
                        st.timeline[idx].label = nextLabel
                    }
                }
                relabeled = (relabelStart, latestPending, nextLabel)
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
        return (st.currentLabel, relabeled)
    }

    /// Returns the most recently active speaker label (`"Speaker N"`, `"Me"`, or `"Multiple"`).
    func currentSpeakerLabel() -> String {
        state.withLock { $0.currentLabel }
    }

    /// Returns the dominant speaker label observed during `[startMs, endMs]` (with a small
    /// boundary pad). Returns `"Multiple"` when crosstalk meets or exceeds `overlapThreshold`
    /// across the segment's timeline samples (and `labelCrosstalkAsMultiple` is enabled).
    func dominantSpeakerLabel(from startMs: Int64, to endMs: Int64) -> String {
        let low = min(startMs, endMs) - 250
        let high = max(startMs, endMs) + 250
        return state.withLock { st in
            guard !st.timeline.isEmpty else { return st.currentLabel }
            var counts: [String: Int] = [:]
            var lastSeen: [String: Int64] = [:]
            var total = 0
            var overlapCount = 0

            for entry in st.timeline.reversed() {
                if entry.atMs < low {
                    break
                }
                if entry.atMs <= high {
                    total += 1
                    if Self.isOverlapLabel(entry.label) {
                        overlapCount += 1
                    }
                    counts[entry.label, default: 0] += 1
                    if lastSeen[entry.label] == nil {
                        lastSeen[entry.label] = entry.atMs
                    }
                }
            }
            guard total > 0 else { return st.currentLabel }

            if st.settings.labelCrosstalkAsMultiple, overlapCount > 0 {
                let overlapShare = Double(overlapCount) / Double(total)
                if overlapShare >= max(0.35, st.settings.overlapThreshold) {
                    return Self.overlapSpeakerLabel
                }
            }

            let speakerCounts = st.settings.labelCrosstalkAsMultiple
                ? counts
                : counts.filter { !Self.isOverlapLabel($0.key) }

            let chosen = speakerCounts.max { lhs, rhs in
                if lhs.value != rhs.value {
                    return lhs.value < rhs.value
                }
                return (lastSeen[lhs.key] ?? 0) < (lastSeen[rhs.key] ?? 0)
            }?.key

            if let chosen {
                return chosen
            }
            return st.settings.labelCrosstalkAsMultiple ? st.currentLabel : st.lastRealSpeakerLabel
        }
    }

    /// Returns the ordered list of detected real speaker cluster labels (never includes `"Multiple"`).
    func detectedClusterLabels() -> [String] {
        state.withLock { $0.clusters.map(\.label) }
    }

    /// Returns neural cluster centroids (256-D WeSpeaker embeddings) formatted for
    /// `RecordingsAPI.matchSpeakers(...)` (never includes `"Multiple"`).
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

    /// Clears all detected clusters, audio buffers, pending windows, and timeline history while
    /// keeping the loaded CoreML models and live settings intact.
    func reset() {
        state.withLock { st in
            st.generation &+= 1
            st.clusters.removeAll()
            st.currentLabel = firstSpeakerLabel
            st.lastRealSpeakerLabel = firstSpeakerLabel
            st.pendingLabel = nil
            st.pendingStreak = 0
            st.pendingNewCluster = nil
            st.rollingAudio16k.removeAll(keepingCapacity: true)
            st.speechBuffer16k.removeAll(keepingCapacity: true)
            st.activeSamplesSinceLastEval = 0
            st.timeline.removeAll()
            st.telemetry = DiarizationTelemetry(
                activeSpeakerLabel: firstSpeakerLabel,
                embeddingDimension: st.extractor?.embeddingDimension ?? 0,
                segmentationActive: st.segmenter != nil,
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

    private static func dotProduct(_ a: [Double], _ b: [Double]) -> Double {
        let count = min(a.count, b.count)
        var sum = 0.0
        for i in 0..<count {
            sum += a[i] * b[i]
        }
        return sum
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

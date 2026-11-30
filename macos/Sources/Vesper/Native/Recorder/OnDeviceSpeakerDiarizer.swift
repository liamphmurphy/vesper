import Accelerate
import AVFoundation
import Foundation
import os
import VesperCore

/// Thread-safe, on-device acoustic speaker diarizer for meeting audio channels.
///
/// Extracts a normalized 12-dimensional acoustic feature vector per voiced frame using
/// `Accelerate` (`vDSP`) — log RMS energy, zero-crossing rate, spectral centroid, spectral
/// rolloff, spectral flatness, autocorrelation pitch estimate, and 6 log-mel-like subband
/// energy ratios — averages voiced frames over a short utterance window (LTAS), and performs
/// loudness-invariant online cosine clustering with confirmation & hysteresis so distinct speakers
/// are separated into `"Speaker 1"`, `"Speaker 2"`, etc. (or `"Me"`, `"Speaker 2"`, etc. when
/// configured for mic-only recordings) without fracturing a single voice.
final class OnDeviceSpeakerDiarizer: Sendable {
    private struct Cluster: Sendable {
        let label: String
        var centroid: [Double]
        var sampleCount: Int
    }

    private struct PendingCluster: Sendable {
        var centroid: [Double]
        var windowCount: Int
    }

    private struct TimelineEntry: Sendable {
        let atMs: Int64
        let label: String
    }

    private struct ExtractedFeatures: Sendable {
        let vector: [Double]
        let voicingCorrelation: Double
        let spectralFlatness: Double
    }

    private struct State: Sendable {
        var clusters: [Cluster] = []
        var currentLabel: String
        var pendingLabel: String?
        var pendingStreak: Int = 0
        var pendingNewCluster: PendingCluster?
        var windowAccumulator: [Double] = []
        var windowFrameCount: Int = 0
        var windowVoicedDurationSec: Double = 0
        var timeline: [TimelineEntry] = []
    }

    private static let fftSize = 2048
    private static let log2n = vDSP_Length(11) // 2^11 = 2048

    /// Precomputed FFT setup and Hann window shared across all diarizer calls so the audio
    /// callback never allocates or destroys vDSP state per buffer.
    private final class SharedFFT: @unchecked Sendable {
        static let shared = SharedFFT()
        let setup: FFTSetup?
        let hannWindow: [Float]

        private init() {
            setup = vDSP_create_fftsetup(OnDeviceSpeakerDiarizer.log2n, FFTRadix(kFFTRadix2))
            var win = [Float](repeating: 0, count: OnDeviceSpeakerDiarizer.fftSize)
            vDSP_hann_window(&win, vDSP_Length(OnDeviceSpeakerDiarizer.fftSize), Int32(vDSP_HANN_NORM))
            hannWindow = win
        }

        deinit {
            if let setup {
                vDSP_destroy_fftsetup(setup)
            }
        }
    }

    private let state: OSAllocatedUnfairLock<State>
    private let firstSpeakerLabel: String
    private let similarityThreshold: Double
    private let maxSpeakers: Int
    private let hysteresisWindows: Int
    private let newClusterConfirmationWindows: Int
    private let windowDurationSec: Double
    private let voiceActivityRMSThreshold: Float
    private let minVoicingCorrelation: Double
    private let maxSpectralFlatness: Double

    init(
        firstSpeakerLabel: String = "Speaker 1",
        similarityThreshold: Double = 0.76,
        maxSpeakers: Int = 8,
        hysteresisFrames: Int = 2,
        newClusterConfirmationWindows: Int = 3,
        windowDurationSec: Double = 0.75,
        voiceActivityRMSThreshold: Float = 0.008,
        minVoicingCorrelation: Double = 0.35,
        maxSpectralFlatness: Double = 0.45
    ) {
        let trimmed = firstSpeakerLabel.trimmingCharacters(in: .whitespacesAndNewlines)
        let resolvedFirst = trimmed.isEmpty ? "Speaker 1" : trimmed
        self.firstSpeakerLabel = resolvedFirst
        self.state = OSAllocatedUnfairLock(initialState: State(currentLabel: resolvedFirst))
        self.similarityThreshold = similarityThreshold
        self.maxSpeakers = max(1, maxSpeakers)
        self.hysteresisWindows = max(1, hysteresisFrames)
        self.newClusterConfirmationWindows = max(1, newClusterConfirmationWindows)
        self.windowDurationSec = max(0.05, windowDurationSec)
        self.voiceActivityRMSThreshold = voiceActivityRMSThreshold
        self.minVoicingCorrelation = minVoicingCorrelation
        self.maxSpectralFlatness = maxSpectralFlatness
    }

    /// Processes an audio PCM buffer and returns the active speaker cluster label
    /// (e.g. `"Speaker 1"`, `"Speaker 2"`). Unvoiced frames (fricatives, plosives, breaths, noise)
    /// are ignored; voiced frames are averaged across `windowDurationSec` before clustering so
    /// phoneme-level variance doesn't fracture one voice into multiple speakers.
    ///
    /// When `atMs` is provided, records voiced speaker activity in a short timeline so
    /// `dominantSpeakerLabel(from:to:)` can attribute finalized transcript segments to the
    /// speaker who actually spoke during that time range.
    @discardableResult
    func processAudioBuffer(_ buffer: AVAudioPCMBuffer, atMs: Int64? = nil) -> String {
        guard let samples = Self.extractMonoSamples(from: buffer), !samples.isEmpty else {
            return currentSpeakerLabel()
        }

        let sampleRate = buffer.format.sampleRate > 0 ? buffer.format.sampleRate : 48_000

        // Slice long buffers (e.g. 4096-sample mic taps) into 2048-sample analysis chunks so no
        // voiced speech is silently discarded, while short buffers (e.g. 960-sample SCStream
        // packets) are analyzed as a single zero-padded frame.
        let chunkSize = Self.fftSize
        var offset = 0
        var latestLabel = currentSpeakerLabel()

        while offset < samples.count {
            let end = min(offset + chunkSize, samples.count)
            let chunkCount = end - offset
            // Skip tiny trailing remainders (< 5 ms) when a buffer has already been chunked.
            if offset > 0, Double(chunkCount) / sampleRate < 0.005 {
                break
            }

            let chunk = (offset == 0 && end == samples.count)
                ? samples
                : Array(samples[offset..<end])

            var rms: Float = 0
            vDSP_rmsqv(chunk, 1, &rms, vDSP_Length(chunk.count))
            if rms.isFinite, rms >= voiceActivityRMSThreshold,
               let extracted = Self.extractFeatureVector(
                   samples: chunk,
                   rms: rms,
                   sampleRate: sampleRate
               ),
               extracted.voicingCorrelation >= minVoicingCorrelation,
               extracted.spectralFlatness <= maxSpectralFlatness
            {
                let chunkDurationSec = Double(chunk.count) / sampleRate
                let chunkAtMs: Int64? = atMs.map { base in
                    base + Int64((Double(offset) / sampleRate) * 1000.0)
                }
                latestLabel = ingestVoicedFrame(
                    vector: extracted.vector,
                    durationSec: chunkDurationSec,
                    atMs: chunkAtMs
                )
            }

            offset = end
        }

        return latestLabel
    }

    private func ingestVoicedFrame(vector frameVector: [Double], durationSec: Double, atMs: Int64?) -> String {
        state.withLock { st in
            if st.windowAccumulator.count != frameVector.count {
                st.windowAccumulator = [Double](repeating: 0, count: frameVector.count)
                st.windowFrameCount = 0
                st.windowVoicedDurationSec = 0
            }
            for i in 0..<frameVector.count {
                st.windowAccumulator[i] += frameVector[i]
            }
            st.windowFrameCount += 1
            st.windowVoicedDurationSec += durationSec

            // Wait until enough voiced speech has accumulated for a stable utterance vector.
            guard st.windowVoicedDurationSec >= windowDurationSec else {
                if let atMs {
                    Self.appendTimeline(&st.timeline, atMs: atMs, label: st.currentLabel)
                }
                return st.currentLabel
            }

            let averaged = st.windowAccumulator.map { $0 / Double(st.windowFrameCount) }
            st.windowAccumulator = [Double](repeating: 0, count: frameVector.count)
            st.windowFrameCount = 0
            st.windowVoicedDurationSec = 0

            guard let vector = Self.l2Normalize(averaged) else {
                return st.currentLabel
            }

            if st.clusters.isEmpty {
                let first = Cluster(label: firstSpeakerLabel, centroid: vector, sampleCount: 1)
                st.clusters.append(first)
                st.currentLabel = first.label
                st.pendingLabel = nil
                st.pendingStreak = 0
                st.pendingNewCluster = nil
                if let atMs {
                    Self.appendTimeline(&st.timeline, atMs: atMs, label: first.label)
                }
                return first.label
            }

            // Find closest existing cluster using loudness-invariant acoustic similarity so
            // volume changes or mic distance shifts don't fracture one speaker into multiple.
            var bestIdx = 0
            var bestSim = -1.0
            for idx in st.clusters.indices {
                let sim = Self.speakerSimilarity(vector, st.clusters[idx].centroid)
                if sim > bestSim {
                    bestSim = sim
                    bestIdx = idx
                }
            }

            if bestSim >= similarityThreshold || st.clusters.count >= maxSpeakers {
                // Matched an existing speaker: clear any tentative new-speaker candidate.
                st.pendingNewCluster = nil

                let oldCount = min(st.clusters[bestIdx].sampleCount, 120)
                let newCount = oldCount + 1
                var updated = [Double](repeating: 0, count: vector.count)
                let wOld = Double(oldCount)
                let denom = Double(newCount)
                for i in 0..<vector.count {
                    updated[i] = (st.clusters[bestIdx].centroid[i] * wOld + vector[i]) / denom
                }
                if let normalized = Self.l2Normalize(updated) {
                    st.clusters[bestIdx].centroid = normalized
                }
                st.clusters[bestIdx].sampleCount += 1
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

                    if st.pendingStreak >= hysteresisWindows {
                        st.currentLabel = candidateLabel
                        st.pendingLabel = nil
                        st.pendingStreak = 0
                    }
                }

                if let atMs {
                    Self.appendTimeline(&st.timeline, atMs: atMs, label: st.currentLabel)
                }
                return st.currentLabel
            }

            // Below similarity threshold: require sustained, self-consistent voiced windows
            // before promoting to a new speaker cluster so brief vocal inflections don't
            // fracture a single speaker.
            st.pendingLabel = nil
            st.pendingStreak = 0

            if var pending = st.pendingNewCluster,
               Self.speakerSimilarity(vector, pending.centroid) >= similarityThreshold
            {
                let wOld = Double(pending.windowCount)
                let newCount = pending.windowCount + 1
                var merged = [Double](repeating: 0, count: vector.count)
                for i in 0..<vector.count {
                    merged[i] = (pending.centroid[i] * wOld + vector[i]) / Double(newCount)
                }
                if let normalized = Self.l2Normalize(merged) {
                    pending.centroid = normalized
                }
                pending.windowCount = newCount
                st.pendingNewCluster = pending
            } else {
                st.pendingNewCluster = PendingCluster(centroid: vector, windowCount: 1)
            }

            if let pending = st.pendingNewCluster, pending.windowCount >= newClusterConfirmationWindows {
                let nextLabel = "Speaker \(st.clusters.count + 1)"
                st.clusters.append(
                    Cluster(label: nextLabel, centroid: pending.centroid, sampleCount: pending.windowCount)
                )
                st.currentLabel = nextLabel
                st.pendingNewCluster = nil
            }

            if let atMs {
                Self.appendTimeline(&st.timeline, atMs: atMs, label: st.currentLabel)
            }
            return st.currentLabel
        }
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

    /// Returns acoustic cluster centroids formatted for `RecordingsAPI.matchSpeakers(...)`.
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

    /// Clears all detected clusters, pending windows, timeline history, and resets the active label.
    func reset() {
        state.withLock { st in
            st.clusters.removeAll()
            st.currentLabel = firstSpeakerLabel
            st.pendingLabel = nil
            st.pendingStreak = 0
            st.pendingNewCluster = nil
            st.windowAccumulator.removeAll()
            st.windowFrameCount = 0
            st.windowVoicedDurationSec = 0
            st.timeline.removeAll()
        }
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

    // MARK: - Feature Extraction (12-Dimensional Acoustic Vector)

    private static func extractMonoSamples(from buffer: AVAudioPCMBuffer) -> [Float]? {
        let count = Int(buffer.frameLength)
        guard count > 0 else { return nil }
        let channelCount = Int(buffer.format.channelCount)
        guard channelCount > 0 else { return nil }

        if let floatData = buffer.floatChannelData {
            if channelCount == 1 {
                return Array(UnsafeBufferPointer(start: floatData[0], count: count))
            }
            var mono = [Float](repeating: 0, count: count)
            let scale = 1.0 / Float(channelCount)
            if buffer.format.isInterleaved {
                let ptr = floatData[0]
                for i in 0..<count {
                    var sum: Float = 0
                    let base = i * channelCount
                    for ch in 0..<channelCount {
                        sum += ptr[base + ch]
                    }
                    mono[i] = sum * scale
                }
            } else {
                for ch in 0..<channelCount {
                    let ptr = floatData[ch]
                    for i in 0..<count {
                        mono[i] += ptr[i] * scale
                    }
                }
            }
            return mono
        }

        if let int16Data = buffer.int16ChannelData {
            let norm: Float = 1.0 / Float(Int16.max)
            var mono = [Float](repeating: 0, count: count)
            let scale = norm / Float(channelCount)
            if buffer.format.isInterleaved {
                let ptr = int16Data[0]
                for i in 0..<count {
                    var sum: Float = 0
                    let base = i * channelCount
                    for ch in 0..<channelCount {
                        sum += Float(ptr[base + ch])
                    }
                    mono[i] = sum * scale
                }
            } else {
                for ch in 0..<channelCount {
                    let ptr = int16Data[ch]
                    for i in 0..<count {
                        mono[i] += Float(ptr[i]) * scale
                    }
                }
            }
            return mono
        }

        return nil
    }

    private static func extractFeatureVector(
        samples: [Float],
        rms: Float,
        sampleRate: Double
    ) -> ExtractedFeatures? {
        guard let fftSetup = SharedFFT.shared.setup else {
            return nil
        }
        let fftSize = Self.fftSize
        let log2n = Self.log2n
        let halfN = fftSize / 2

        // 1. Log RMS energy (mapped roughly -60...0 dBFS -> 0...1)
        let db = 20.0 * log10(max(Double(rms), 1e-6))
        let logRMS = min(1.0, max(0.0, (db + 60.0) / 60.0))

        // 2. Zero-crossing rate
        let sampleCount = samples.count
        var crossings = 0
        if sampleCount > 1 {
            for i in 1..<sampleCount {
                if (samples[i - 1] >= 0 && samples[i] < 0) || (samples[i - 1] < 0 && samples[i] >= 0) {
                    crossings += 1
                }
            }
        }
        let zcr = sampleCount > 1 ? Double(crossings) / Double(sampleCount - 1) : 0.0

        // Prepare DC-removed frame for pitch autocorrelation and Hann-windowed frame for FFT.
        var mean: Float = 0
        vDSP_meanv(samples, 1, &mean, vDSP_Length(sampleCount))

        var frame = [Float](repeating: 0, count: fftSize)
        let copyCount = min(sampleCount, fftSize)
        for i in 0..<copyCount {
            frame[i] = samples[i] - mean
        }

        var windowed = [Float](repeating: 0, count: fftSize)
        vDSP_vmul(frame, 1, SharedFFT.shared.hannWindow, 1, &windowed, 1, vDSP_Length(fftSize))

        var real = windowed
        var imag = [Float](repeating: 0, count: fftSize)
        var magnitudes = [Float](repeating: 0, count: halfN)

        real.withUnsafeMutableBufferPointer { realBuf in
            imag.withUnsafeMutableBufferPointer { imagBuf in
                guard let realBase = realBuf.baseAddress, let imagBase = imagBuf.baseAddress else { return }
                var split = DSPSplitComplex(realp: realBase, imagp: imagBase)
                vDSP_fft_zip(fftSetup, &split, 1, log2n, FFTDirection(FFT_FORWARD))
                vDSP_zvabs(&split, 1, &magnitudes, 1, vDSP_Length(halfN))
            }
        }

        let nyquist = sampleRate / 2.0
        let binHz = sampleRate / Double(fftSize)

        // 3. Spectral centroid, 4. Spectral rolloff (85%), 5. Spectral flatness
        var magSum = 0.0
        var weightedFreqSum = 0.0
        var powerSum = 0.0
        var logMagSum = 0.0
        var powerBins = [Double](repeating: 0, count: halfN)

        for k in 1..<halfN {
            let m = Double(magnitudes[k])
            let p = m * m
            let freq = Double(k) * binHz
            magSum += m
            weightedFreqSum += freq * m
            powerSum += p
            powerBins[k] = p
            logMagSum += log(max(m, 1e-7))
        }

        let centroidHz = magSum > 1e-9 ? (weightedFreqSum / magSum) : 0.0
        let spectralCentroid = min(1.0, max(0.0, centroidHz / max(nyquist, 1.0)))

        let rolloffTarget = powerSum * 0.85
        var cumulativePower = 0.0
        var rolloffHz = 0.0
        for k in 1..<halfN {
            cumulativePower += powerBins[k]
            if cumulativePower >= rolloffTarget {
                rolloffHz = Double(k) * binHz
                break
            }
        }
        let spectralRolloff = min(1.0, max(0.0, rolloffHz / max(nyquist, 1.0)))

        let binCount = Double(max(1, halfN - 1))
        let geometricMean = exp(logMagSum / binCount)
        let arithmeticMean = magSum / binCount
        let spectralFlatness = arithmeticMean > 1e-9
            ? min(1.0, max(0.0, geometricMean / arithmeticMean))
            : 0.0

        // 6. Pitch / voicing autocorrelation estimate (70 Hz ... 400 Hz) on unwindowed DC-removed
        //    samples with local energy normalization so low male pitches aren't attenuated by
        //    window tapering.
        let (pitchFeature, voicingCorrelation) = estimatePitchAndVoicing(
            samples: frame,
            validCount: copyCount,
            sampleRate: sampleRate
        )

        // 7-12. Six log-mel-like subband energy ratios
        let bandEdges: [Double] = [80, 250, 600, 1200, 2400, 4800, 8000]
        var subbands = [Double](repeating: 0, count: 6)
        let denomPower = max(powerSum, 1e-9)
        for band in 0..<6 {
            let lowBin = max(1, Int(floor(bandEdges[band] / binHz)))
            let highBin = min(halfN - 1, Int(ceil(bandEdges[band + 1] / binHz)))
            var bandPower = 0.0
            if lowBin <= highBin {
                for k in lowBin...highBin {
                    bandPower += powerBins[k]
                }
            }
            let ratio = bandPower / denomPower
            subbands[band] = log1p(ratio * 100.0) / log1p(100.0)
        }

        let raw: [Double] = [
            logRMS,
            min(1.0, zcr * 4.0),
            spectralCentroid,
            spectralRolloff,
            spectralFlatness,
            pitchFeature,
            subbands[0],
            subbands[1],
            subbands[2],
            subbands[3],
            subbands[4],
            subbands[5],
        ]

        guard let normalized = l2Normalize(raw) else { return nil }
        return ExtractedFeatures(
            vector: normalized,
            voicingCorrelation: voicingCorrelation,
            spectralFlatness: spectralFlatness
        )
    }

    private static func estimatePitchAndVoicing(
        samples: [Float],
        validCount: Int,
        sampleRate: Double
    ) -> (pitchFeature: Double, correlation: Double) {
        let n = min(validCount, samples.count)
        let minLag = max(1, Int(sampleRate / 400.0))
        let maxLag = min(n - max(64, n / 4), Int(sampleRate / 70.0))
        guard minLag < maxLag else { return (0.0, 0.0) }

        var bestLag = minLag
        var bestCorr: Double = 0

        samples.withUnsafeBufferPointer { buf in
            guard let base = buf.baseAddress else { return }
            // Step by 2 samples at high sample rates (>= 32 kHz) to halve CPU cost while keeping
            // ~0.5% pitch resolution, then refine +/-1 around the peak.
            let strideStep = sampleRate >= 32_000 ? 2 : 1

            func normalizedCorrelation(at lag: Int) -> Double {
                let len = vDSP_Length(n - lag)
                var dot: Float = 0
                var e1: Float = 0
                var e2: Float = 0
                vDSP_dotpr(base, 1, base.advanced(by: lag), 1, &dot, len)
                vDSP_dotpr(base, 1, base, 1, &e1, len)
                vDSP_dotpr(base.advanced(by: lag), 1, base.advanced(by: lag), 1, &e2, len)
                let denom = Double(e1) * Double(e2)
                guard denom > 1e-12 else { return 0.0 }
                return Double(dot) / sqrt(denom)
            }

            var lag = minLag
            while lag <= maxLag {
                let corr = normalizedCorrelation(at: lag)
                if corr > bestCorr {
                    bestCorr = corr
                    bestLag = lag
                }
                lag += strideStep
            }

            if strideStep > 1 {
                for refined in [bestLag - 1, bestLag + 1] where refined >= minLag && refined <= maxLag {
                    let corr = normalizedCorrelation(at: refined)
                    if corr > bestCorr {
                        bestCorr = corr
                        bestLag = refined
                    }
                }
            }
        }

        let clampedCorr = min(1.0, max(0.0, bestCorr))
        guard clampedCorr > 0.2 else { return (0.0, clampedCorr) }
        let pitchHz = sampleRate / Double(bestLag)
        let pitchFeature = min(1.0, max(0.0, (pitchHz - 70.0) / 330.0))
        return (pitchFeature, clampedCorr)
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

    /// Loudness-invariant cosine similarity over vocal-timbre features (indices `1..<count`,
    /// excluding index `0` `logRMS`) so volume changes don't split a single speaker into multiple
    /// clusters while preserving the full 12-D centroid for server voiceprint matching.
    private static func speakerSimilarity(_ a: [Double], _ b: [Double]) -> Double {
        guard a.count == b.count, a.count > 1 else {
            return cosineSimilarity(a, b)
        }
        var dot = 0.0
        var normA = 0.0
        var normB = 0.0
        for i in 1..<a.count {
            dot += a[i] * b[i]
            normA += a[i] * a[i]
            normB += b[i] * b[i]
        }
        guard normA > 0, normB > 0 else { return 0 }
        return dot / (sqrt(normA) * sqrt(normB))
    }

    private static func cosineSimilarity(_ a: [Double], _ b: [Double]) -> Double {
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

import Accelerate
import AVFoundation
import Foundation
import os
import VesperCore

/// Thread-safe, on-device acoustic speaker diarizer for meeting audio channels.
///
/// Extracts a normalized 12-dimensional acoustic feature vector per voiced buffer using
/// `Accelerate` (`vDSP`) — log RMS energy, zero-crossing rate, spectral centroid, spectral
/// rolloff, spectral flatness, autocorrelation pitch estimate, and 6 log-mel-like subband
/// energy ratios — and performs online cosine clustering with hysteresis so distinct speakers
/// are separated into `"Speaker 1"`, `"Speaker 2"`, etc. (or `"Me"`, `"Speaker 2"`, etc. when
/// configured for mic-only recordings).
final class OnDeviceSpeakerDiarizer: Sendable {
    private struct Cluster: Sendable {
        let label: String
        var centroid: [Double]
        var sampleCount: Int
    }

    private struct State: Sendable {
        var clusters: [Cluster] = []
        var currentLabel: String
        var pendingLabel: String?
        var pendingStreak: Int = 0
    }

    private let state: OSAllocatedUnfairLock<State>
    private let firstSpeakerLabel: String
    private let similarityThreshold: Double
    private let maxSpeakers: Int
    private let hysteresisFrames: Int
    private let voiceActivityRMSThreshold: Float

    init(
        firstSpeakerLabel: String = "Speaker 1",
        similarityThreshold: Double = 0.82,
        maxSpeakers: Int = 8,
        hysteresisFrames: Int = 2,
        voiceActivityRMSThreshold: Float = 0.008
    ) {
        let trimmed = firstSpeakerLabel.trimmingCharacters(in: .whitespacesAndNewlines)
        let resolvedFirst = trimmed.isEmpty ? "Speaker 1" : trimmed
        self.firstSpeakerLabel = resolvedFirst
        self.state = OSAllocatedUnfairLock(initialState: State(currentLabel: resolvedFirst))
        self.similarityThreshold = similarityThreshold
        self.maxSpeakers = max(1, maxSpeakers)
        self.hysteresisFrames = max(1, hysteresisFrames)
        self.voiceActivityRMSThreshold = voiceActivityRMSThreshold
    }

    /// Processes a remote audio PCM buffer and returns the active speaker cluster label
    /// (e.g. `"Speaker 1"`, `"Speaker 2"`).
    @discardableResult
    func processAudioBuffer(_ buffer: AVAudioPCMBuffer) -> String {
        guard let samples = Self.extractMonoSamples(from: buffer), !samples.isEmpty else {
            return currentSpeakerLabel()
        }

        var rms: Float = 0
        vDSP_rmsqv(samples, 1, &rms, vDSP_Length(samples.count))
        guard rms.isFinite, rms >= voiceActivityRMSThreshold else {
            return currentSpeakerLabel()
        }

        let sampleRate = buffer.format.sampleRate > 0 ? buffer.format.sampleRate : 48_000
        guard let vector = Self.extractFeatureVector(
            samples: samples,
            rms: rms,
            sampleRate: sampleRate
        ) else {
            return currentSpeakerLabel()
        }

        return state.withLock { st in
            if st.clusters.isEmpty {
                let first = Cluster(label: firstSpeakerLabel, centroid: vector, sampleCount: 1)
                st.clusters.append(first)
                st.currentLabel = first.label
                st.pendingLabel = nil
                st.pendingStreak = 0
                return first.label
            }

            // Find closest existing cluster by cosine similarity.
            var bestIdx = 0
            var bestSim = -1.0
            for idx in st.clusters.indices {
                let sim = Self.cosineSimilarity(vector, st.clusters[idx].centroid)
                if sim > bestSim {
                    bestSim = sim
                    bestIdx = idx
                }
            }

            let candidateLabel: String
            if bestSim >= similarityThreshold || st.clusters.count >= maxSpeakers {
                // Update running centroid (capped weight so clusters remain responsive).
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
                candidateLabel = st.clusters[bestIdx].label
            } else {
                let nextLabel = "Speaker \(st.clusters.count + 1)"
                st.clusters.append(Cluster(label: nextLabel, centroid: vector, sampleCount: 1))
                candidateLabel = nextLabel
            }

            // Apply hysteresis smoothing to avoid rapid speaker flicker on brief transients.
            if candidateLabel == st.currentLabel {
                st.pendingLabel = nil
                st.pendingStreak = 0
                return st.currentLabel
            }

            if st.pendingLabel == candidateLabel {
                st.pendingStreak += 1
            } else {
                st.pendingLabel = candidateLabel
                st.pendingStreak = 1
            }

            if st.pendingStreak >= hysteresisFrames {
                st.currentLabel = candidateLabel
                st.pendingLabel = nil
                st.pendingStreak = 0
            }

            return st.currentLabel
        }
    }

    /// Returns the most recently active remote speaker cluster label.
    func currentSpeakerLabel() -> String {
        state.withLock { $0.currentLabel }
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

    /// Clears all detected clusters and resets the active speaker label.
    func reset() {
        state.withLock { st in
            st.clusters.removeAll()
            st.currentLabel = firstSpeakerLabel
            st.pendingLabel = nil
            st.pendingStreak = 0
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
            for ch in 0..<channelCount {
                let ptr = floatData[ch]
                for i in 0..<count {
                    mono[i] += ptr[i] * scale
                }
            }
            return mono
        }

        if let int16Data = buffer.int16ChannelData {
            let norm: Float = 1.0 / Float(Int16.max)
            var mono = [Float](repeating: 0, count: count)
            let scale = norm / Float(channelCount)
            for ch in 0..<channelCount {
                let ptr = int16Data[ch]
                for i in 0..<count {
                    mono[i] += Float(ptr[i]) * scale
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
    ) -> [Double]? {
        let fftSize = 1024
        let log2n = vDSP_Length(10) // 2^10 = 1024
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

        // Prepare 1024-sample Hann-windowed frame for FFT & autocorrelation
        var frame = [Float](repeating: 0, count: fftSize)
        let copyCount = min(sampleCount, fftSize)
        for i in 0..<copyCount {
            frame[i] = samples[i]
        }
        var window = [Float](repeating: 0, count: fftSize)
        vDSP_hann_window(&window, vDSP_Length(fftSize), Int32(vDSP_HANN_NORM))
        var windowed = [Float](repeating: 0, count: fftSize)
        vDSP_vmul(frame, 1, window, 1, &windowed, 1, vDSP_Length(fftSize))

        // Forward FFT via vDSP
        guard let fftSetup = vDSP_create_fftsetup(log2n, FFTRadix(kFFTRadix2)) else {
            return nil
        }
        defer { vDSP_destroy_fftsetup(fftSetup) }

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

        // 6. Pitch / autocorrelation estimate (70 Hz ... 400 Hz)
        let pitchFeature = estimatePitchNormalized(windowed: windowed, sampleRate: sampleRate)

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

        return l2Normalize(raw)
    }

    private static func estimatePitchNormalized(windowed: [Float], sampleRate: Double) -> Double {
        let n = windowed.count
        let minLag = max(1, Int(sampleRate / 400.0))
        let maxLag = min(n / 2, Int(sampleRate / 70.0))
        guard minLag < maxLag else { return 0.0 }

        var zeroLagEnergy: Float = 0
        vDSP_dotpr(windowed, 1, windowed, 1, &zeroLagEnergy, vDSP_Length(n))
        guard zeroLagEnergy > 1e-7 else { return 0.0 }

        var bestLag = minLag
        var bestCorr: Float = 0

        windowed.withUnsafeBufferPointer { buf in
            guard let base = buf.baseAddress else { return }
            for lag in minLag...maxLag {
                let len = vDSP_Length(n - lag)
                var dot: Float = 0
                vDSP_dotpr(base, 1, base.advanced(by: lag), 1, &dot, len)
                let normCorr = dot / zeroLagEnergy
                if normCorr > bestCorr {
                    bestCorr = normCorr
                    bestLag = lag
                }
            }
        }

        guard bestCorr > 0.2 else { return 0.0 }
        let pitchHz = sampleRate / Double(bestLag)
        return min(1.0, max(0.0, (pitchHz - 70.0) / 330.0))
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

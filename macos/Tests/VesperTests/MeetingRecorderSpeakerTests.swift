import AVFoundation
import CoreML
import Foundation
import Testing
import VesperCore
@testable import Vesper

@Suite("MeetingRecorderSpeaker")
struct MeetingRecorderSpeakerTests {
    /// Deterministic 256-D neural mock embedder that maps low-ZCR signals (`voiceA`) and high-ZCR
    /// signals (`voiceB`) to distinct 256-D unit vectors with realistic WeSpeaker cosine separation
    /// (~0.12 cross-speaker, ~0.95+ same-speaker), keeping tests fast and offline.
    private struct MockWeSpeakerExtractor: SpeakerEmbeddingExtractor {
        let embeddingDimension = 256
        let crossSpeakerOverlap: Double

        init(crossSpeakerOverlap: Double = 0.12) {
            self.crossSpeakerOverlap = crossSpeakerOverlap
        }

        func embed(samples16kHz: [Float]) -> [Double]? {
            guard samples16kHz.count > 10 else { return nil }
            var crossings = 0
            for i in 1..<samples16kHz.count {
                if (samples16kHz[i - 1] >= 0 && samples16kHz[i] < 0)
                    || (samples16kHz[i - 1] < 0 && samples16kHz[i] >= 0)
                {
                    crossings += 1
                }
            }
            let zcr = Double(crossings) / Double(samples16kHz.count - 1)
            let isVoiceB = zcr > 0.06

            var vec = [Double](repeating: 0, count: embeddingDimension)
            if !isVoiceB {
                for i in 0..<128 {
                    vec[i] = 1.0
                }
            } else {
                let shared = max(0, min(0.95, crossSpeakerOverlap))
                let ortho = sqrt(max(0.0, 1.0 - shared * shared))
                for i in 0..<128 {
                    vec[i] = shared
                }
                for i in 128..<256 {
                    vec[i] = ortho
                }
            }
            let norm = sqrt(vec.reduce(0) { $0 + $1 * $1 })
            return vec.map { $0 / norm }
        }
    }

    /// Generates a mono Float32 PCM buffer combining harmonic tones to simulate a distinct voice.
    private static func makeSyntheticVoiceBuffer(
        sampleRate: Double = 48_000,
        frameCount: AVAudioFrameCount = 2048,
        harmonics: [(frequencyHz: Double, amplitude: Float)]
    ) -> AVAudioPCMBuffer {
        let format = AVAudioFormat(standardFormatWithSampleRate: sampleRate, channels: 1)!
        let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frameCount)!
        buffer.frameLength = frameCount
        let ptr = buffer.floatChannelData![0]
        for i in 0..<Int(frameCount) {
            let t = Double(i) / sampleRate
            var sample: Float = 0
            for h in harmonics {
                sample += h.amplitude * Float(sin(2.0 * Double.pi * h.frequencyHz * t))
            }
            ptr[i] = max(-0.95, min(0.95, sample))
        }
        return buffer
    }

    /// Low-pitched voice signal (low ZCR at 16 kHz).
    private static func voiceABuffer(amplitudeScale: Float = 1.0) -> AVAudioPCMBuffer {
        makeSyntheticVoiceBuffer(harmonics: [
            (115, 0.24 * amplitudeScale),
            (230, 0.14 * amplitudeScale),
            (345, 0.06 * amplitudeScale),
        ])
    }

    /// Brighter voice signal (higher ZCR at 16 kHz).
    private static func voiceBBuffer(amplitudeScale: Float = 1.0) -> AVAudioPCMBuffer {
        makeSyntheticVoiceBuffer(harmonics: [
            (310, 0.06 * amplitudeScale),
            (1240, 0.14 * amplitudeScale),
            (2800, 0.16 * amplitudeScale),
        ])
    }

    /// Feeds `durationSec` of buffers into `diarizer`, returning the final speaker label.
    @discardableResult
    private static func feedVoice(
        into diarizer: OnDeviceSpeakerDiarizer,
        buffer: AVAudioPCMBuffer,
        durationSec: Double,
        startMs: Int64? = nil
    ) -> String {
        let bufSec = Double(buffer.frameLength) / max(buffer.format.sampleRate, 1)
        let count = max(1, Int(ceil(durationSec / bufSec)))
        var label = diarizer.currentSpeakerLabel()
        for idx in 0..<count {
            let atMs = startMs.map { $0 + Int64(Double(idx) * bufSec * 1000.0) }
            label = diarizer.processAudioBuffer(buffer, atMs: atMs)
        }
        return label
    }

    @Test("CoreMLWeSpeakerEmbedder repeat-pads active speech (no digital silence), sets full mask, and respects strides")
    func coreMLTensorPackingAndExtraction() throws {
        let spec32 = CoreMLWeSpeakerEmbedder.TensorSpec(
            waveformName: "waveform",
            waveformShape: [3, 160_000],
            waveformDataType: .float32,
            maskName: "mask",
            maskShape: [3, 589],
            maskDataType: .float32,
            outputName: "embedding",
            embeddingDimension: 256
        )

        // All-silence input must be skipped so log(0 + eps) never runs through FBank CMN.
        let pureSilence = [Float](repeating: 0, count: 24_000)
        #expect(try CoreMLWeSpeakerEmbedder.makeInputFeatureProvider(samples16kHz: pureSilence, spec: spec32) == nil)

        // 1.5 seconds of active speech with an embedded 25 ms (400-sample) digital-silence gap.
        var samples = [Float]()
        samples.reserveCapacity(24_400)
        for i in 0..<12_000 {
            samples.append(0.25 + 0.05 * Float(i % 7))
        }
        samples.append(contentsOf: [Float](repeating: 0, count: 400))
        for i in 0..<12_000 {
            samples.append(0.30 + 0.04 * Float(i % 5))
        }

        let maybeProvider = try CoreMLWeSpeakerEmbedder.makeInputFeatureProvider(samples16kHz: samples, spec: spec32)
        let provider = try #require(maybeProvider)
        let wave = try #require(provider.featureValue(for: "waveform")?.multiArrayValue)
        let mask = try #require(provider.featureValue(for: "mask")?.multiArrayValue)
        #expect(wave.shape.map(\.intValue) == [3, 160_000])
        #expect(mask.shape.map(\.intValue) == [3, 589])

        let waveRowStride = wave.strides[0].intValue
        let maskRowStride = mask.strides[0].intValue
        let wavePtr = wave.dataPointer.bindMemory(to: Float.self, capacity: waveRowStride * 3)
        let maskPtr = mask.dataPointer.bindMemory(to: Float.self, capacity: maskRowStride * 3)

        // Every batch row must be repeat-padded across all 160,000 samples with ZERO digital-silence
        // frames and all 589 mask frames set to 1.0 (matching FluidAudio's WeSpeaker CMN contract).
        for batch in 0..<3 {
            let rowBase = batch * waveRowStride
            #expect(abs(wavePtr[rowBase] - 0.25) < 1e-5)
            // Digital silence gap at 12_000..12_400 was stripped, so index 12_000 is the second half.
            #expect(abs(wavePtr[rowBase + 12_000] - 0.30) < 1e-5)
            // Repeat-pad wraps cleanly at active count (24_000) all the way to the end of 160_000.
            #expect(abs(wavePtr[rowBase + 24_000] - 0.25) < 1e-5)
            #expect(abs(wavePtr[rowBase + 159_999]) >= 0.24)

            let maskBase = batch * maskRowStride
            #expect(maskPtr[maskBase] == 1.0)
            #expect(maskPtr[maskBase + 294] == 1.0)
            #expect(maskPtr[maskBase + 588] == 1.0)
        }

        // Verify Float32 & Float16 output extraction + L2 normalization.
        let out32 = try MLMultiArray(shape: [3, 256], dataType: .float32)
        let out32Ptr = out32.dataPointer.bindMemory(to: Float.self, capacity: out32.count)
        for i in 0..<256 {
            out32Ptr[i] = Float(i % 2 == 0 ? 2.0 : -1.0)
        }
        let emb32 = try #require(CoreMLWeSpeakerEmbedder.extractNormalizedEmbedding(from: out32, expectedDimension: 256))
        #expect(emb32.count == 256)
        let norm32 = sqrt(emb32.reduce(0) { $0 + $1 * $1 })
        #expect(abs(norm32 - 1.0) < 1e-6)

        let out16 = try MLMultiArray(shape: [3, 256], dataType: .float16)
        let out16Ptr = out16.dataPointer.bindMemory(to: Float16.self, capacity: out16.count)
        for i in 0..<256 {
            out16Ptr[i] = Float16(i < 128 ? 1.5 : -0.5)
        }
        let emb16 = try #require(CoreMLWeSpeakerEmbedder.extractNormalizedEmbedding(from: out16, expectedDimension: 256))
        #expect(emb16.count == 256)
        let norm16 = sqrt(emb16.reduce(0) { $0 + $1 * $1 })
        #expect(abs(norm16 - 1.0) < 1e-5)

        // Verify strided output tensor extraction (non-contiguous element stride).
        var backing = [Float](repeating: -999, count: 512)
        for i in 0..<256 {
            backing[i * 2] = Float(i % 2 == 0 ? 3.0 : -1.0)
        }
        let stridedEmb: [Double]? = try backing.withUnsafeMutableBufferPointer { buf in
            let stridedArray = try MLMultiArray(
                dataPointer: buf.baseAddress!,
                shape: [1, 256],
                dataType: .float32,
                strides: [512, 2],
                deallocator: nil
            )
            return CoreMLWeSpeakerEmbedder.extractNormalizedEmbedding(from: stridedArray, expectedDimension: 256)
        }
        let embStrided = try #require(stridedEmb)
        #expect(embStrided.count == 256)
        #expect(embStrided[0] > 0 && embStrided[1] < 0)
        #expect(abs(sqrt(embStrided.reduce(0) { $0 + $1 * $1 }) - 1.0) < 1e-6)
    }

    @Test("SpeakerAudioPreprocessor resamples 48kHz interleaved stereo buffers to 16kHz mono cleanly")
    func preprocessorResamplesInterleavedStereoTo16kHz() throws {
        let format = try #require(
            AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 48_000, channels: 2, interleaved: true)
        )
        let frameCount: AVAudioFrameCount = 2400
        let buffer = try #require(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frameCount))
        buffer.frameLength = frameCount
        let ptr = try #require(buffer.floatChannelData?[0])
        for i in 0..<Int(frameCount) {
            ptr[i * 2] = 0.4
            ptr[i * 2 + 1] = 0.2
        }

        let mono16k = try #require(SpeakerAudioPreprocessor.extractMono16kHz(from: buffer))
        #expect(mono16k.count == 800) // exact 3:1 decimation from 48 kHz -> 16 kHz
        #expect(abs(mono16k[0] - 0.3) < 1e-4)
        #expect(abs(SpeakerAudioPreprocessor.linearRMS(mono16k) - 0.3) < 1e-4)
    }

    @Test("OnDeviceSpeakerDiarizer separates two distinct speakers via 256-D neural embeddings with confirmation and hysteresis")
    func diarizerSeparatesDistinctVoices() {
        let diarizer = OnDeviceSpeakerDiarizer(
            extractor: MockWeSpeakerExtractor(),
            synchronousInference: true
        )
        let first = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 1.6)
        #expect(first == "Speaker 1")
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1"])
        #expect(diarizer.clusterEmbeddings().first?.embedding.count == 256)

        // One single hop of voice B starts confirmation (1/2) without spawning Speaker 2 yet.
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceBBuffer(), durationSec: 0.85)
        #expect(diarizer.currentSpeakerLabel() == "Speaker 1")
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1"])
        #expect(diarizer.telemetry().pendingCandidateWindows == 1)

        // Second sustained window confirms and switches to Speaker 2.
        let second = Self.feedVoice(into: diarizer, buffer: Self.voiceBBuffer(), durationSec: 1.6)
        #expect(second == "Speaker 2")
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1", "Speaker 2"])

        // Switching back to Speaker 1 requires hysteresis windows.
        let back = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 2.4)
        #expect(back == "Speaker 1")
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1", "Speaker 2"])
    }

    @Test("OnDeviceSpeakerDiarizer supports live tuning updates, hot-swapped extractor, and cluster reset")
    func diarizerLiveTuningAndHotSwap() {
        // Starts with no extractor (model still downloading): holds on Speaker 1 safely.
        let diarizer = OnDeviceSpeakerDiarizer(extractor: nil, synchronousInference: true)
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 2.0)
        #expect(diarizer.currentSpeakerLabel() == "Speaker 1")
        #expect(diarizer.detectedClusterLabels().isEmpty)

        // Hot-swap a 256-D extractor with moderate cross-speaker overlap (0.62).
        diarizer.setExtractor(MockWeSpeakerExtractor(crossSpeakerOverlap: 0.62))
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 1.6)
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1"])

        // At default threshold 0.55, 0.62 merges into Speaker 1.
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceBBuffer(), durationSec: 2.5)
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1"])
        #expect((diarizer.telemetry().lastSimilarity ?? 0) > 0.55)

        // Live cluster reset clears speakers cleanly.
        diarizer.reset()
        #expect(diarizer.telemetry().minSimilarity == nil)
        #expect(diarizer.telemetry().maxSimilarity == nil)
        var stricter = diarizer.currentSettings()
        stricter.similarityThreshold = 0.75
        diarizer.updateSettings(stricter)
        #expect(diarizer.detectedClusterLabels().isEmpty)
        #expect(diarizer.currentSettings().similarityThreshold == 0.75)
        #expect(diarizer.telemetry().embeddingDimension == 256)

        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 1.6)
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceBBuffer(), durationSec: 2.5)
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1", "Speaker 2"])
        #expect(diarizer.currentSpeakerLabel() == "Speaker 2")
        #expect((diarizer.telemetry().minSimilarity ?? 1.0) < 0.70)
        #expect((diarizer.telemetry().maxSimilarity ?? 0.0) > 0.60)
    }

    @Test("OnDeviceSpeakerDiarizer still confirms a new speaker at high similarityThreshold (0.80) with natural window variance")
    func diarizerConfirmsNewSpeakerAtHighThresholdWithWindowVariance() {
        /// Emits a scripted sequence of 256-D embeddings: Speaker 1, then two consecutive windows
        /// of Speaker 2 whose self-similarity is ~0.62 (realistic WeSpeaker variance, previously
        /// starved when `pendingMatchThreshold` tracked `0.80 - 0.05 = 0.75`).
        final class ScriptedExtractor: SpeakerEmbeddingExtractor, @unchecked Sendable {
            let embeddingDimension = 256
            private var callCount = 0

            func embed(samples16kHz: [Float]) -> [Double]? {
                callCount += 1
                var vec = [Double](repeating: 0, count: embeddingDimension)
                switch callCount {
                case 1:
                    // Speaker 1 along dims 0..<64
                    for i in 0..<64 { vec[i] = 1.0 }
                case 2:
                    // Speaker 2 window 1 (transition): dims 64..<128 + 128..<192
                    for i in 64..<128 { vec[i] = 0.80 }
                    for i in 128..<192 { vec[i] = 0.60 }
                default:
                    // Speaker 2 window 2 (pure): dims 64..<128 + 192..<256 -> cos sim with win 1 = 0.64
                    for i in 64..<128 { vec[i] = 0.80 }
                    for i in 192..<256 { vec[i] = 0.60 }
                }
                let norm = sqrt(vec.reduce(0) { $0 + $1 * $1 })
                return vec.map { $0 / norm }
            }
        }

        var settings = SpeakerDiarizationSettings.default
        settings.similarityThreshold = 0.80
        settings.newClusterConfirmationWindows = 2
        let diarizer = OnDeviceSpeakerDiarizer(
            settings: settings,
            extractor: ScriptedExtractor(),
            synchronousInference: true
        )

        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 1.6)
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1"])

        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceBBuffer(), durationSec: 1.8)
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1", "Speaker 2"])
        #expect(diarizer.currentSpeakerLabel() == "Speaker 2")
    }

    @Test("OnDeviceSpeakerDiarizer timeline back-attributes Speaker 2 opening and preserves Speaker 1 for late-finalizing segments")
    func diarizerTimelineAttributesLateFinalizingSegments() {
        let diarizer = OnDeviceSpeakerDiarizer(
            extractor: MockWeSpeakerExtractor(),
            synchronousInference: true
        )

        // Speaker 1 speaks from 0 ms to 3000 ms.
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 3.0, startMs: 0)
        #expect(diarizer.currentSpeakerLabel() == "Speaker 1")

        // Speaker 2 takes over from 3200 ms to 6500 ms.
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceBBuffer(), durationSec: 3.3, startMs: 3_200)
        #expect(diarizer.currentSpeakerLabel() == "Speaker 2")

        // Late-finalizing segment from Speaker 1 stays Speaker 1; Speaker 2's opening is Speaker 2.
        #expect(diarizer.dominantSpeakerLabel(from: 400, to: 2_600) == "Speaker 1")
        #expect(diarizer.dominantSpeakerLabel(from: 4_800, to: 6_400) == "Speaker 2")
    }

    @Test("SpeakerDiarizationSettings clamps invalid values and round-trips through UserDefaults")
    func settingsClampingAndPersistence() {
        let suiteName = "vesper.test.diarization.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        defer { defaults.removePersistentDomain(forName: suiteName) }

        var extreme = SpeakerDiarizationSettings()
        extreme.similarityThreshold = 1.5
        extreme.windowDurationSec = 0.1
        extreme.hopDurationSec = 5.0
        extreme.newClusterConfirmationWindows = 99
        extreme.hysteresisWindows = 0
        extreme.voiceActivityRMSThreshold = 0.0001
        extreme.maxSpeakers = 0
        extreme.overlapThreshold = 0.99
        extreme.labelCrosstalkAsMultiple = false
        extreme.save(userDefaults: defaults)

        let loaded = SpeakerDiarizationSettings.load(userDefaults: defaults)
        #expect(loaded.similarityThreshold == 0.90)
        #expect(loaded.windowDurationSec == 0.75)
        #expect(loaded.hopDurationSec == 0.75) // clamped <= windowDurationSec
        #expect(loaded.newClusterConfirmationWindows == 4)
        #expect(loaded.hysteresisWindows == 1)
        #expect(loaded.voiceActivityRMSThreshold == 0.002)
        #expect(loaded.maxSpeakers == 1)
        #expect(loaded.overlapThreshold == 0.75)
        #expect(loaded.labelCrosstalkAsMultiple == false)

        // Backwards-compatible decoding when older UserDefaults JSON lacks overlap fields.
        let legacyJSON = #"{"similarityThreshold":0.52,"windowDurationSec":1.5,"hopDurationSec":0.75,"newClusterConfirmationWindows":2,"hysteresisWindows":2,"voiceActivityRMSThreshold":0.01,"maxSpeakers":6}"#
        let legacy = try? JSONDecoder().decode(SpeakerDiarizationSettings.self, from: Data(legacyJSON.utf8))
        #expect(legacy?.overlapThreshold == 0.35)
        #expect(legacy?.labelCrosstalkAsMultiple == true)
        #expect(legacy?.maxSpeakers == 6)
    }

    @Test("OnDeviceSpeakerDiarizer supports Me as primary label for mic-only recordings")
    func diarizerSupportsMeFirstLabel() {
        let diarizer = OnDeviceSpeakerDiarizer(
            firstSpeakerLabel: "Me",
            extractor: MockWeSpeakerExtractor(),
            synchronousInference: true
        )
        #expect(diarizer.currentSpeakerLabel() == "Me")

        let first = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 1.6)
        #expect(first == "Me")

        let second = Self.feedVoice(into: diarizer, buffer: Self.voiceBBuffer(), durationSec: 2.6)
        #expect(second == "Speaker 2")
        #expect(diarizer.detectedClusterLabels() == ["Me", "Speaker 2"])
        #expect(diarizer.clusterEmbeddings().count == 2)
        #expect(diarizer.clusterEmbeddings()[0].clusterLabel == "Me")
        #expect(diarizer.clusterEmbeddings()[1].clusterLabel == "Speaker 2")
        #expect(diarizer.clusterEmbeddings()[1].embedding.count == 256)

        diarizer.reset()
        #expect(diarizer.currentSpeakerLabel() == "Me")
        #expect(diarizer.detectedClusterLabels().isEmpty)
    }

    @MainActor
    @Test("in-person mic-only mode diarizes all room speakers as Speaker 1/2 and exposes every cluster for voiceprint matching")
    func micOnlyFallbackDiarizesAndExposesAllRoomClusters() {
        let engine = MeetingAudioCaptureEngine(
            speakerExtractor: MockWeSpeakerExtractor(),
            settings: .default,
            synchronousDiarization: true
        )
        engine.activateMicOnlyFallback(
            reason: "Screen Recording permission isn't active for this build.",
            permissionNeeded: true
        )

        #expect(!engine.systemAudioEnabled)
        #expect(engine.systemAudioPermissionNeeded)
        #expect(engine.systemAudioError?.contains("Screen Recording") == true)
        #expect(engine.currentMicSpeakerLabel() == "Speaker 1")

        // First voice in the room becomes "Speaker 1" and is exposed for voiceprint matching.
        let voiceA = Self.voiceABuffer()
        for i in 0..<40 {
            engine.processMicBuffer(voiceA, atMs: Int64(i * 50))
        }
        #expect(engine.currentMicSpeakerLabel() == "Speaker 1")
        #expect(engine.detectedSpeakerClusters == ["Speaker 1"])
        #expect(engine.currentSpeakerClusters().map(\.clusterLabel) == ["Speaker 1"])
        #expect(engine.diarizationTelemetry.activeSpeakerLabel == "Speaker 1")
        #expect(engine.diarizationTelemetry.embeddingsEvaluated > 0)

        // Opening line from Speaker 2 finalizing before cluster confirmation gets retroactively relabeled.
        engine.ingestTranscript(
            source: .mic,
            speaker: "Speaker 1",
            text: "Roll for initiative!",
            isFinal: true,
            startMs: 2_100,
            endMs: 3_400
        )

        // Second distinct sustained voice switches to "Speaker 2"; both clusters are exposed.
        let voiceB = Self.voiceBBuffer()
        for i in 0..<70 {
            engine.processMicBuffer(voiceB, atMs: Int64(2_000 + i * 50))
        }
        #expect(engine.currentMicSpeakerLabel() == "Speaker 2")
        #expect(engine.detectedSpeakerClusters == ["Speaker 1", "Speaker 2"])
        let clusters = engine.currentSpeakerClusters()
        #expect(clusters.map(\.clusterLabel) == ["Speaker 1", "Speaker 2"])
        #expect(clusters[0].embedding.count == 256)
        #expect(clusters[1].embedding.count == 256)
        #expect(engine.diarizationTelemetry.activeSpeakerLabel == "Speaker 2")

        // Retroactive mic relabeling updates Speaker 2's opening line cleanly.
        engine.relabelSegments(source: .mic, fromMs: 2_100, toMs: 3_400, newLabel: "Speaker 2")
        #expect(engine.liveSegments.first?.speaker == "Speaker 2")

        // Live cluster reset clears speakers cleanly back to Speaker 1.
        engine.resetSpeakerClusters()
        #expect(engine.detectedSpeakerClusters.isEmpty)
        #expect(engine.currentMicSpeakerLabel() == "Speaker 1")

        engine.clearSystemAudioError()
        #expect(engine.systemAudioError == nil)
    }

    @MainActor
    @Test("SCStream runtime error surfaces warning and switches to mic-only diarization")
    func systemAudioRuntimeErrorSwitchesToMicDiarization() {
        let engine = MeetingAudioCaptureEngine(
            speakerExtractor: MockWeSpeakerExtractor(),
            settings: .default,
            synchronousDiarization: true
        )
        let streamErr = NSError(
            domain: "com.vesper.test.scstream",
            code: 42,
            userInfo: [NSLocalizedDescriptionKey: "Display configuration changed"]
        )

        engine.handleSystemAudioStoppedWithError(streamErr)

        #expect(!engine.systemAudioEnabled)
        #expect(engine.systemAudioError?.contains("Display configuration changed") == true)

        let voiceA = Self.voiceABuffer()
        for _ in 0..<40 {
            engine.processMicBuffer(voiceA)
        }
        let voiceB = Self.voiceBBuffer()
        for _ in 0..<70 {
            engine.processMicBuffer(voiceB)
        }
        #expect(engine.currentMicSpeakerLabel() == "Speaker 2")
        #expect(engine.detectedSpeakerClusters == ["Speaker 1", "Speaker 2"])
    }

    // MARK: - Audio-Level Bleed Gating

    @Test("MeetingBleedSuppressor gates low-level speaker bleed during active remote playback while preserving barge-in")
    func audioLevelBleedGatingPreservesBargeIn() {
        let suppressor = MeetingBleedSuppressor()

        // Remote audio is actively playing (~0.14 linear RMS at t = 1000 ms).
        suppressor.recordRemoteAudioRMS(0.14, atMs: 1_000)

        // Attenuated speaker-to-mic bleed (~0.045 RMS) 80 ms later is gated.
        #expect(suppressor.shouldGateMicBuffer(rms: 0.045, atMs: 1_080))

        // Strong close-mic barge-in (~0.18 RMS) passes through.
        #expect(!suppressor.shouldGateMicBuffer(rms: 0.18, atMs: 1_080))

        // After the remote activity window expires (t = 1_700 ms), quiet local speech passes through.
        #expect(!suppressor.shouldGateMicBuffer(rms: 0.03, atMs: 1_700))

        // Silence buffer helper produces zeroed samples matching the requested format and length.
        let format = AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1)!
        let silence = MeetingBleedSuppressor.makeSilenceBuffer(matching: format, frameLength: 512)
        #expect(silence != nil)
        #expect(silence?.frameLength == 512)
        #expect(MeetingBleedSuppressor.linearRMS(silence!) == 0)
    }

    // MARK: - Transcript-Level Cross-Channel Bleed Suppression

    @MainActor
    @Test("dual-channel mode suppresses speaker-to-mic bleed finals and partials when remote leads")
    func dualChannelSuppressesMicBleedWhenRemoteLeads() {
        let engine = MeetingAudioCaptureEngine()
        engine.activateDualChannelMode()
        engine.recordRemoteAudioRMS(0.16, atMs: 10_200)

        // Remote partial echoes into mic partial -> mic partial must not clobber remote partial.
        engine.ingestTranscript(
            source: .remote,
            speaker: "Speaker 1",
            text: "We should ship the migration script",
            isFinal: false,
            startMs: 10_000,
            endMs: 11_500
        )
        #expect(engine.partialText == "Speaker 1: We should ship the migration script")

        engine.ingestTranscript(
            source: .mic,
            speaker: "Me",
            text: "we should ship the migration script",
            isFinal: false,
            startMs: 10_150,
            endMs: 11_650
        )
        #expect(engine.partialText == "Speaker 1: We should ship the migration script")

        // Remote finalizes, then noisy/clipped speaker bleed finalizes on mic -> suppressed.
        engine.ingestTranscript(
            source: .remote,
            speaker: "Speaker 1",
            text: "We should ship the migration script by Friday.",
            isFinal: true,
            startMs: 10_000,
            endMs: 13_200
        )
        engine.ingestTranscript(
            source: .mic,
            speaker: "Me",
            text: "we should shift the migration script by friday",
            isFinal: true,
            startMs: 10_250,
            endMs: 13_500
        )
        engine.ingestTranscript(
            source: .mic,
            speaker: "Me",
            text: "migration script by friday",
            isFinal: true,
            startMs: 11_400,
            endMs: 13_600
        )

        #expect(engine.liveSegments.count == 1)
        #expect(engine.liveSegments[0].speaker == "Speaker 1")
        #expect(engine.liveSegments[0].text == "We should ship the migration script by Friday.")
    }

    @MainActor
    @Test("dual-channel mode suppresses mic bleed when remote only has an active partial")
    func dualChannelSuppressesMicFinalMatchingRemotePartial() {
        let engine = MeetingAudioCaptureEngine()
        engine.activateDualChannelMode()

        engine.ingestTranscript(
            source: .remote,
            speaker: "Speaker 1",
            text: "Let's review the deployment checklist together",
            isFinal: false,
            startMs: 5_000,
            endMs: 7_200
        )
        // Mic finalizes slightly ahead of remote.
        engine.ingestTranscript(
            source: .mic,
            speaker: "Me",
            text: "lets review the deployment checklist together",
            isFinal: true,
            startMs: 5_100,
            endMs: 7_350
        )

        #expect(engine.liveSegments.isEmpty)
    }

    @MainActor
    @Test("dual-channel mode retracts premature Me bleed segment when remote finalizes afterward")
    func dualChannelRetractsPrematureMicBleedWhenRemoteFinalizesLater() {
        let engine = MeetingAudioCaptureEngine()
        engine.activateDualChannelMode()
        var retractedIDs: [String] = []
        engine.onRetractSegments = { ids in
            retractedIDs.append(contentsOf: ids)
        }

        // Mic finalizes the remote caller's bleed before remote emits anything.
        engine.ingestTranscript(
            source: .mic,
            speaker: "Me",
            text: "Can you walk us through the API benchmarks?",
            isFinal: true,
            startMs: 20_000,
            endMs: 22_800
        )
        #expect(engine.liveSegments.count == 1)
        let prematureID = engine.liveSegments[0].id

        // Remote finalizes the real utterance 1.2s later -> premature "Me" segment is retracted.
        engine.ingestTranscript(
            source: .remote,
            speaker: "Speaker 1",
            text: "Can you walk us through the API benchmarks?",
            isFinal: true,
            startMs: 20_100,
            endMs: 23_000
        )

        #expect(retractedIDs == [prematureID])
        #expect(engine.liveSegments.count == 1)
        #expect(engine.liveSegments[0].speaker == "Speaker 1")
    }

    @MainActor
    @Test("dual-channel mode suppresses merged mic bleed spanning two remote segments")
    func dualChannelSuppressesMergedMicBleedAcrossTwoRemoteSegments() {
        let engine = MeetingAudioCaptureEngine()
        engine.activateDualChannelMode()

        engine.ingestTranscript(
            source: .remote,
            speaker: "Speaker 1",
            text: "First we need to update the schema",
            isFinal: true,
            startMs: 30_000,
            endMs: 32_000
        )
        engine.ingestTranscript(
            source: .remote,
            speaker: "Speaker 1",
            text: "and then run the backfill job tonight.",
            isFinal: true,
            startMs: 32_100,
            endMs: 34_500
        )
        engine.ingestTranscript(
            source: .mic,
            speaker: "Me",
            text: "First we need to update the schema and then run the backfill job tonight",
            isFinal: true,
            startMs: 30_200,
            endMs: 34_800
        )

        #expect(engine.liveSegments.count == 2)
        #expect(engine.liveSegments.allSatisfy { $0.speaker == "Speaker 1" })
    }

    @MainActor
    @Test("dual-channel mode preserves genuine user speech and post-pause backchannels")
    func dualChannelPreservesGenuineUserSpeechAndBackchannels() {
        let engine = MeetingAudioCaptureEngine()
        engine.activateDualChannelMode()
        engine.recordRemoteAudioRMS(0.15, atMs: 40_500)

        engine.ingestTranscript(
            source: .remote,
            speaker: "Speaker 1",
            text: "Okay, let's ship the migration script by Friday.",
            isFinal: true,
            startMs: 40_000,
            endMs: 43_000
        )

        // Genuine local speech with different content overlapping remote speech -> preserved.
        engine.ingestTranscript(
            source: .mic,
            speaker: "Me",
            text: "Wait, I still need to benchmark the Postgres index first.",
            isFinal: true,
            startMs: 41_800,
            endMs: 44_200
        )

        // Genuine short backchannel "Okay" spoken after a pause when remote is silent -> preserved.
        engine.recordRemoteAudioRMS(0.001, atMs: 45_200)
        engine.ingestTranscript(
            source: .mic,
            speaker: "Me",
            text: "Okay",
            isFinal: true,
            startMs: 45_000,
            endMs: 45_400
        )

        #expect(engine.liveSegments.count == 3)
        #expect(engine.liveSegments.map(\.speaker) == ["Speaker 1", "Me", "Me"])
        #expect(engine.liveSegments[2].text == "Okay")
    }

    // MARK: - Multi-Channel Mic Normalization, Recording File & Interleaved RMS

    @Test("Multi-channel mic buffers normalize cleanly for AVAudioFile playback and 16kHz speech conversion")
    func multiChannelMicNormalizesForFileWriteAndSpeechConversion() throws {
        // Simulate a 9-channel discrete mic format (e.g. aggregate/multi-channel interface).
        let layout = AVAudioChannelLayout(layoutTag: kAudioChannelLayoutTag_DiscreteInOrder | 9)!
        let nineChFormat = AVAudioFormat(
            commonFormat: .pcmFormatFloat32,
            sampleRate: 48_000,
            interleaved: false,
            channelLayout: layout
        )
        let normalizedFormat = try #require(MeetingAudioCaptureEngine.normalizedMicFormat(for: nineChFormat))
        #expect(normalizedFormat.channelCount == 1)
        #expect(normalizedFormat.sampleRate == 48_000)
        #expect(!normalizedFormat.isInterleaved)

        let raw = try #require(AVAudioPCMBuffer(pcmFormat: nineChFormat, frameCapacity: 4800))
        raw.frameLength = 4800
        let ch0 = raw.floatChannelData![0]
        for i in 0..<4800 {
            ch0[i] = 0.25 * Float(sin(2.0 * Double.pi * 440.0 * Double(i) / 48_000.0))
        }

        let normalized = try #require(MeetingAudioCaptureEngine.normalizeMicBuffer(raw, to: normalizedFormat))
        #expect(normalized.format.channelCount == 1)
        #expect(normalized.frameLength == 4800)

        // Writing normalized buffers to the recording file produces playable non-zero-duration audio.
        let (fileURL, audioFile) = try #require(MeetingAudioCaptureEngine.createRecordingFile(matching: normalizedFormat))
        defer { try? FileManager.default.removeItem(at: fileURL) }
        for _ in 0..<5 {
            try audioFile.write(from: normalized)
        }
        audioFile.close()

        let data = try Data(contentsOf: fileURL)
        #expect(!data.isEmpty)
        let player = try AVAudioPlayer(data: data)
        #expect(player.duration > 0.4)
        #expect(RecorderScreen.validatePlayableAudio(data: data, duration: player.duration) == nil)

        // Converting normalized mono Float32 to 16kHz Int16 (SpeechAnalyzer target) succeeds.
        let speechFormat = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16_000, channels: 1, interleaved: true)!
        let converter = try #require(AVAudioConverter(from: normalizedFormat, to: speechFormat))
        let converted = try #require(MeetingAudioCaptureEngine.convertBuffer(normalized, with: converter, to: speechFormat))
        #expect(converted.frameLength > 0)
    }

    @Test("MeetingBleedSuppressor.linearRMS handles interleaved multi-channel buffers safely")
    func linearRMSHandlesInterleavedBuffers() throws {
        let interleavedFloat = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 48_000, channels: 2, interleaved: true)!
        let floatBuf = try #require(AVAudioPCMBuffer(pcmFormat: interleavedFloat, frameCapacity: 1024))
        floatBuf.frameLength = 1024
        let fPtr = floatBuf.floatChannelData![0]
        for i in 0..<1024 {
            fPtr[i * 2] = 0.0        // ch0 silent
            fPtr[i * 2 + 1] = 0.5    // ch1 constant 0.5
        }
        let floatRMS = MeetingBleedSuppressor.linearRMS(floatBuf)
        #expect(abs(floatRMS - 0.5) < 0.01)

        let interleavedInt16 = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16_000, channels: 2, interleaved: true)!
        let intBuf = try #require(AVAudioPCMBuffer(pcmFormat: interleavedInt16, frameCapacity: 512))
        intBuf.frameLength = 512
        let iPtr = intBuf.int16ChannelData![0]
        for i in 0..<512 {
            iPtr[i * 2] = Int16(Int32(Int16.max) / 2)
            iPtr[i * 2 + 1] = 0
        }
        let intRMS = MeetingBleedSuppressor.linearRMS(intBuf)
        #expect(abs(intRMS - 0.5) < 0.01)
    }

    // MARK: - RecorderScreen Status & Permission Banner Helpers

    @MainActor
    @Test("RecorderScreen status labels, playback validation, and permission banner logic")
    func recorderScreenStatusAndPermissionHelpers() {
        #expect(
            RecorderScreen.liveCaptureStatusLabel(systemAudioEnabled: true)
                == "Mic (Me) + Diarized System Audio"
        )
        #expect(
            RecorderScreen.liveCaptureStatusLabel(systemAudioEnabled: false)
                == "In-Person \u{00B7} Diarized Mic"
        )
        #expect(RecorderScreen.CaptureMode.callWithSystemAudio.capturesSystemAudio)
        #expect(!RecorderScreen.CaptureMode.inPersonMicOnly.capturesSystemAudio)

        #expect(RecorderScreen.validatePlayableAudio(data: Data(), duration: 1.0) != nil)
        #expect(RecorderScreen.validatePlayableAudio(data: Data([0x01, 0x02]), duration: 0) != nil)
        #expect(RecorderScreen.validatePlayableAudio(data: Data([0x01, 0x02]), duration: 1.5) == nil)

        #expect(RecorderScreen.speakerClusterCountText(count: 1, systemAudioEnabled: true) == "1 remote speaker")
        #expect(RecorderScreen.speakerClusterCountText(count: 2, systemAudioEnabled: true) == "2 remote speakers")
        #expect(RecorderScreen.speakerClusterCountText(count: 1, systemAudioEnabled: false) == "1 speaker")
        #expect(RecorderScreen.speakerClusterCountText(count: 3, systemAudioEnabled: false) == "3 speakers")

        #expect(
            RecorderScreen.shouldShowScreenRecordingBanner(
                captureSystemAudio: true,
                screenCaptureAllowed: false,
                permissionNeeded: false
            )
        )
        #expect(
            !RecorderScreen.shouldShowScreenRecordingBanner(
                captureSystemAudio: true,
                screenCaptureAllowed: true,
                permissionNeeded: false
            )
        )
        #expect(
            RecorderScreen.shouldShowScreenRecordingBanner(
                captureSystemAudio: false,
                screenCaptureAllowed: true,
                permissionNeeded: true
            )
        )
    }

    // MARK: - Pyannote Powerset Segmentation, Crosstalk & Dual-Channel Mixing

    @Test("CoreMLPyannoteSegmenter decodes 7-class powerset log-probs/logits/probs, slices active prefix, and handles 3-class fallback")
    func pyannotePowersetAndMultiLabelDecoding() throws {
        // 1. Log-probabilities (pyannote/segmentation-3.0 native output): solo speaker 1 (class 2).
        let soloLogProbs = [-8.0, -7.5, -0.05, -8.0, -7.0, -8.0, -8.0]
        let soloFrame = CoreMLPyannoteSegmenter.decodePowersetFrame(soloLogProbs)
        #expect(soloFrame.isSpeech)
        #expect(!soloFrame.isOverlap)
        #expect(soloFrame.soloLocalSpeaker == 1)
        #expect(soloFrame.activeSpeakerCount == 1)

        // 2. Raw logits: overlap pair 0+1 (class 4).
        let overlapLogits = [-2.0, -1.0, -1.0, -3.0, 4.2, -1.5, -1.5]
        let overlapFrame = CoreMLPyannoteSegmenter.decodePowersetFrame(overlapLogits)
        #expect(overlapFrame.isSpeech)
        #expect(overlapFrame.isOverlap)
        #expect(overlapFrame.soloLocalSpeaker == nil)
        #expect(overlapFrame.activeSpeakerCount == 2)
        #expect(overlapFrame.overlapProbability > 0.90)

        // 3. Pre-normalized probabilities: silence (class 0).
        let silenceProbs = [0.92, 0.02, 0.02, 0.01, 0.01, 0.01, 0.01]
        let silenceFrame = CoreMLPyannoteSegmenter.decodePowersetFrame(silenceProbs)
        #expect(!silenceFrame.isSpeech)
        #expect(!silenceFrame.isOverlap)
        #expect(silenceFrame.soloLocalSpeaker == nil)
        #expect(silenceFrame.activeSpeakerCount == 0)

        // 4. Full tensor decode slices ONLY the active prefix (2.5 s out of 10 s -> ~148 of 589 frames).
        let tensor = try MLMultiArray(shape: [1, 589, 7], dataType: .float32)
        let frameStride = tensor.strides[1].intValue
        let classStride = tensor.strides[2].intValue
        let ptr = tensor.dataPointer.bindMemory(to: Float.self, capacity: CoreMLWeSpeakerEmbedder.storageSpan(of: tensor))
        for f in 0..<589 {
            let base = f * frameStride
            for c in 0..<7 {
                // First 100 frames = solo speaker 0 (class 1); frames 100..<150 = overlap (class 4); tail = silence.
                let isTarget: Bool
                if f < 100 {
                    isTarget = (c == 1)
                } else if f < 150 {
                    isTarget = (c == 4)
                } else {
                    isTarget = (c == 0)
                }
                ptr[base + c * classStride] = isTarget ? -0.02 : -9.0
            }
        }
        let decoded = try #require(
            CoreMLPyannoteSegmenter.decodeSegmentationOutput(
                from: tensor,
                activeSampleCount: 40_000, // 2.5 s at 16 kHz
                maxSamples: 160_000
            )
        )
        #expect(decoded.frames.count == 148)
        #expect(decoded.frames[10].soloLocalSpeaker == 0)
        #expect(decoded.frames[120].isOverlap)

        // 5. 3-class multi-label fallback (two speakers >= 0.5 -> overlap).
        let multiOverlap = CoreMLPyannoteSegmenter.decodeMultiLabelFrame([0.85, 0.72, 0.05])
        #expect(multiOverlap.isOverlap)
        #expect(multiOverlap.activeSpeakerCount == 2)
        let multiSolo = CoreMLPyannoteSegmenter.decodeMultiLabelFrame([0.05, 0.90, 0.02])
        #expect(multiSolo.isSpeech && !multiSolo.isOverlap && multiSolo.soloLocalSpeaker == 1)
    }

    @Test("extractCleanSoloSamples isolates one local speaker's pure frames and strips overlap + other speakers")
    func cleanSoloSampleExtractionStripsOverlapAndOtherSpeaker() {
        // 30 frames of 100 samples each = 3000 samples:
        // frames 0..<10 = speaker 0 (value 0.1), frames 10..<20 = overlap (value 0.5), frames 20..<30 = speaker 1 (value 0.9)
        var samples = [Float]()
        samples.append(contentsOf: [Float](repeating: 0.1, count: 1000))
        samples.append(contentsOf: [Float](repeating: 0.5, count: 1000))
        samples.append(contentsOf: [Float](repeating: 0.9, count: 1000))

        var frames: [SpeakerSegmentationFrame] = []
        for _ in 0..<10 {
            frames.append(SpeakerSegmentationFrame(silenceProbability: 0.01, overlapProbability: 0.01, soloLocalSpeaker: 0, soloConfidence: 0.98, activeSpeakerCount: 1))
        }
        for _ in 0..<10 {
            frames.append(SpeakerSegmentationFrame(silenceProbability: 0.01, overlapProbability: 0.95, soloLocalSpeaker: nil, soloConfidence: 0.0, activeSpeakerCount: 2))
        }
        for _ in 0..<10 {
            frames.append(SpeakerSegmentationFrame(silenceProbability: 0.01, overlapProbability: 0.01, soloLocalSpeaker: 1, soloConfidence: 0.98, activeSpeakerCount: 1))
        }

        let seg = SpeakerSegmentationResult(frames: frames, samplesPerFrame: 100.0)
        let solo1 = OnDeviceSpeakerDiarizer.extractCleanSoloSamples(
            from: samples,
            segmentation: seg,
            localSpeaker: 1,
            maxSamples: 2000
        )
        #expect(solo1.count == 1000)
        #expect(solo1.allSatisfy { abs($0 - 0.9) < 1e-5 })

        let solo0 = OnDeviceSpeakerDiarizer.extractCleanSoloSamples(
            from: samples,
            segmentation: seg,
            localSpeaker: 0,
            maxSamples: 500
        )
        #expect(solo0.count == 500)
        #expect(solo0.allSatisfy { abs($0 - 0.1) < 1e-5 })
    }

    @Test("Pyannote segmentation masks crosstalk as Multiple without spawning phantom speakers and recovers immediately on clean speech")
    func segmentationSuppressesCrosstalkAndRecoversCleanly() {
        final class ControlledSegmenter: SpeakerActivitySegmenter, @unchecked Sendable {
            let maxChunkSamples = 160_000
            var mode: Mode = .solo(0)

            enum Mode {
                case solo(Int)
                case overlap
            }

            func segment(samples16kHz: [Float]) -> SpeakerSegmentationResult? {
                let spf = 272.0
                let count = max(1, Int((Double(samples16kHz.count) / spf).rounded(.up)))
                let frame: SpeakerSegmentationFrame
                switch mode {
                case .solo(let speaker):
                    frame = SpeakerSegmentationFrame(
                        silenceProbability: 0.01,
                        overlapProbability: 0.01,
                        soloLocalSpeaker: speaker,
                        soloConfidence: 0.98,
                        activeSpeakerCount: 1
                    )
                case .overlap:
                    frame = SpeakerSegmentationFrame(
                        silenceProbability: 0.01,
                        overlapProbability: 0.92,
                        soloLocalSpeaker: nil,
                        soloConfidence: 0.0,
                        activeSpeakerCount: 2
                    )
                }
                return SpeakerSegmentationResult(
                    frames: [SpeakerSegmentationFrame](repeating: frame, count: count),
                    samplesPerFrame: spf
                )
            }
        }

        let segmenter = ControlledSegmenter()
        let diarizer = OnDeviceSpeakerDiarizer(
            extractor: MockWeSpeakerExtractor(),
            segmenter: segmenter,
            synchronousInference: true
        )

        // 1. Speaker 1 speaks cleanly (0...2000 ms).
        segmenter.mode = .solo(0)
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 2.0, startMs: 0)
        #expect(diarizer.currentSpeakerLabel() == "Speaker 1")
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1"])

        // 2. Speaker 2 speaks cleanly (2200...5000 ms).
        segmenter.mode = .solo(1)
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceBBuffer(), durationSec: 2.8, startMs: 2_200)
        #expect(diarizer.currentSpeakerLabel() == "Speaker 2")
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1", "Speaker 2"])

        // 3. Heavy crosstalk (5200...8200 ms): must emit "Multiple" and NEVER create "Speaker 3".
        segmenter.mode = .overlap
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 3.0, startMs: 5_200)
        #expect(diarizer.currentSpeakerLabel() == OnDeviceSpeakerDiarizer.overlapSpeakerLabel)
        #expect(diarizer.dominantSpeakerLabel(from: 5_400, to: 8_000) == OnDeviceSpeakerDiarizer.overlapSpeakerLabel)
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1", "Speaker 2"])
        #expect(diarizer.clusterEmbeddings().count == 2)
        #expect(diarizer.telemetry().isOverlapActive)
        #expect(diarizer.telemetry().overlapWindowsDetected >= 1)

        // 4. Clean Speaker 1 resumes (8400...9400 ms): exits "Multiple" immediately without waiting
        //    for full switch hysteresis.
        segmenter.mode = .solo(0)
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 1.0, startMs: 8_400)
        #expect(diarizer.currentSpeakerLabel() == "Speaker 1")
        #expect(!diarizer.telemetry().isOverlapActive)
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1", "Speaker 2"])
    }

    @Test("Subspace overlap guard suppresses 2-known-speaker mixtures when segmentation is unavailable while still confirming a true 3rd speaker")
    func subspaceFallbackGuardCatchesMixtureWithoutBlockingThirdSpeaker() {
        final class ThreeSpeakerAndBlendExtractor: SpeakerEmbeddingExtractor, @unchecked Sendable {
            let embeddingDimension = 256
            var currentSpeaker: Int = 1 // 1, 2, 12 (blend), 3

            func embed(samples16kHz: [Float]) -> [Double]? {
                var vec = [Double](repeating: 0, count: embeddingDimension)
                switch currentSpeaker {
                case 1:
                    for i in 0..<64 { vec[i] = 1.0 }
                case 2:
                    for i in 64..<128 { vec[i] = 1.0 }
                case 12:
                    // 50/50 mixture of Speaker 1 + Speaker 2: sim to each = 0.707, subspace energy = 1.0
                    for i in 0..<64 { vec[i] = 1.0 }
                    for i in 64..<128 { vec[i] = 1.0 }
                default:
                    // Orthogonal true Speaker 3
                    for i in 128..<192 { vec[i] = 1.0 }
                }
                let norm = sqrt(vec.reduce(0) { $0 + $1 * $1 })
                return vec.map { $0 / norm }
            }
        }

        let extractor = ThreeSpeakerAndBlendExtractor()
        var settings = SpeakerDiarizationSettings.default
        settings.similarityThreshold = 0.75
        let diarizer = OnDeviceSpeakerDiarizer(
            settings: settings,
            extractor: extractor,
            segmenter: nil,
            synchronousInference: true
        )

        extractor.currentSpeaker = 1
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 1.6, startMs: 0)
        extractor.currentSpeaker = 2
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceBBuffer(), durationSec: 2.0, startMs: 1_800)
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1", "Speaker 2"])

        // 50/50 mixture of Speaker 1 + Speaker 2 must be labeled "Multiple", NOT "Speaker 3".
        extractor.currentSpeaker = 12
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceABuffer(), durationSec: 2.4, startMs: 4_000)
        #expect(diarizer.currentSpeakerLabel() == OnDeviceSpeakerDiarizer.overlapSpeakerLabel)
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1", "Speaker 2"])

        // True orthogonal 3rd speaker still confirms cleanly as "Speaker 3".
        extractor.currentSpeaker = 3
        _ = Self.feedVoice(into: diarizer, buffer: Self.voiceBBuffer(), durationSec: 2.4, startMs: 6_600)
        #expect(diarizer.currentSpeakerLabel() == "Speaker 3")
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1", "Speaker 2", "Speaker 3"])
    }

    @MainActor
    @Test("MeetingAudioCaptureEngine retroactively relabels opening utterances when a new speaker confirms without touching Me or Multiple")
    func retroactiveRelabelingUpdatesOpeningUtterance() {
        let engine = MeetingAudioCaptureEngine()
        engine.activateDualChannelMode()

        var relabeledSnapshots: [[RecordingTranscriptSegment]] = []
        engine.onRelabelSegments = { snapshot in
            relabeledSnapshots.append(snapshot)
        }

        // Speaker 1 line, followed by Speaker 2's opening line emitted prematurely as Speaker 1,
        // a local "Me" line, and a "Multiple" crosstalk line.
        engine.ingestTranscript(source: .remote, speaker: "Speaker 1", text: "Welcome everyone.", isFinal: true, startMs: 0, endMs: 2_000)
        engine.ingestTranscript(source: .remote, speaker: "Speaker 1", text: "Wait, roll for initiative!", isFinal: true, startMs: 3_100, endMs: 4_400)
        engine.ingestTranscript(source: .mic, speaker: "Me", text: "Got a natural twenty!", isFinal: true, startMs: 3_500, endMs: 4_200)
        engine.ingestTranscript(source: .remote, speaker: OnDeviceSpeakerDiarizer.overlapSpeakerLabel, text: "Everyone cheers at once", isFinal: true, startMs: 3_800, endMs: 4_600)

        engine.relabelSegments(source: .remote, fromMs: 3_000, toMs: 4_500, newLabel: "Speaker 2")

        #expect(relabeledSnapshots.count == 1)
        #expect(engine.liveSegments[0].speaker == "Speaker 1")
        #expect(engine.liveSegments[1].speaker == "Speaker 2")
        #expect(engine.liveSegments[2].speaker == "Me")
        #expect(engine.liveSegments[3].speaker == OnDeviceSpeakerDiarizer.overlapSpeakerLabel)
    }

    @Test("DualChannelAudioFileMixer mixes mic and remote audio cleanly including muted-mic playback and soft peak limiting")
    func dualChannelAudioFileMixerMixesWithSoftLimiting() throws {
        let format = try #require(AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 1))
        let micBuf = try #require(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 4))
        micBuf.frameLength = 4
        let micPtr = try #require(micBuf.floatChannelData?[0])
        // Frame 0: muted mic + remote voice, Frame 1: normal sum, Frame 2: loud simultaneous peak, Frame 3: mic only (no remote)
        micPtr[0] = 0.0
        micPtr[1] = 0.30
        micPtr[2] = 0.85
        micPtr[3] = 0.40

        let remote: [Float] = [0.45, 0.25, 0.85]
        let mixed = try #require(DualChannelAudioFileMixer.mix(micBuffer: micBuf, remoteMono: remote))
        let out = try #require(mixed.floatChannelData?[0])

        #expect(abs(out[0] - 0.45) < 1e-5) // Muted mic still records remote audio cleanly
        #expect(abs(out[1] - 0.55) < 1e-5) // Linear sum below soft-limit knee
        #expect(out[2] > 0.90 && out[2] < 1.0) // Soft-limited smoothly without harsh clipping
        #expect(abs(out[3] - 0.40) < 1e-5) // Tail beyond remote slice keeps mic audio
        // Original mic buffer is untouched.
        #expect(abs(micPtr[0]) < 1e-6)
    }
}

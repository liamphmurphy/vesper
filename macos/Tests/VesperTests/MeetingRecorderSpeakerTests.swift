import AVFoundation
import Foundation
import Testing
import VesperCore
@testable import Vesper

@Suite("MeetingRecorderSpeaker")
struct MeetingRecorderSpeakerTests {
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

    /// Low-pitched, bass-heavy synthetic voice (fundamental ~115 Hz).
    private static func voiceABuffer(amplitudeScale: Float = 1.0) -> AVAudioPCMBuffer {
        makeSyntheticVoiceBuffer(harmonics: [
            (115, 0.24 * amplitudeScale),
            (230, 0.14 * amplitudeScale),
            (345, 0.06 * amplitudeScale),
        ])
    }

    /// High-pitched, bright synthetic voice (fundamental ~310 Hz + upper formants).
    private static func voiceBBuffer(amplitudeScale: Float = 1.0) -> AVAudioPCMBuffer {
        makeSyntheticVoiceBuffer(harmonics: [
            (310, 0.06 * amplitudeScale),
            (1240, 0.12 * amplitudeScale),
            (2800, 0.14 * amplitudeScale),
            (5200, 0.10 * amplitudeScale),
        ])
    }

    @Test("OnDeviceSpeakerDiarizer separates two distinct synthetic voices")
    func diarizerSeparatesDistinctVoices() {
        let diarizer = OnDeviceSpeakerDiarizer()
        let first = diarizer.processAudioBuffer(Self.voiceABuffer())
        #expect(first == "Speaker 1")

        // Hysteresis requires 2 consecutive frames of a different voice before switching.
        _ = diarizer.processAudioBuffer(Self.voiceBBuffer())
        let second = diarizer.processAudioBuffer(Self.voiceBBuffer())
        #expect(second == "Speaker 2")
        #expect(diarizer.detectedClusterLabels() == ["Speaker 1", "Speaker 2"])
    }

    @Test("OnDeviceSpeakerDiarizer supports Me as primary label for mic-only recordings")
    func diarizerSupportsMeFirstLabel() {
        let diarizer = OnDeviceSpeakerDiarizer(firstSpeakerLabel: "Me")
        #expect(diarizer.currentSpeakerLabel() == "Me")

        let first = diarizer.processAudioBuffer(Self.voiceABuffer())
        #expect(first == "Me")

        _ = diarizer.processAudioBuffer(Self.voiceBBuffer())
        let second = diarizer.processAudioBuffer(Self.voiceBBuffer())
        #expect(second == "Speaker 2")
        #expect(diarizer.detectedClusterLabels() == ["Me", "Speaker 2"])
        #expect(diarizer.clusterEmbeddings().count == 2)
        #expect(diarizer.clusterEmbeddings()[0].clusterLabel == "Me")
        #expect(diarizer.clusterEmbeddings()[1].clusterLabel == "Speaker 2")

        diarizer.reset()
        #expect(diarizer.currentSpeakerLabel() == "Me")
        #expect(diarizer.detectedClusterLabels().isEmpty)
    }

    @MainActor
    @Test("mic-only fallback diarizes distinct voices and excludes Me from matcher clusters")
    func micOnlyFallbackDiarizesAndExposesOtherClusters() {
        let engine = MeetingAudioCaptureEngine()
        engine.activateMicOnlyFallback(
            reason: "Screen Recording permission isn't active for this build.",
            permissionNeeded: true
        )

        #expect(!engine.systemAudioEnabled)
        #expect(engine.systemAudioPermissionNeeded)
        #expect(engine.systemAudioError?.contains("Screen Recording") == true)
        #expect(engine.currentMicSpeakerLabel() == "Me")

        // First voice in the room / on speakers starts as "Me"; no matcher clusters yet.
        engine.processMicBuffer(Self.voiceABuffer())
        #expect(engine.currentMicSpeakerLabel() == "Me")
        #expect(engine.detectedSpeakerClusters.isEmpty)
        #expect(engine.currentSpeakerClusters().isEmpty)

        // Second distinct voice switches to "Speaker 2" and is surfaced for speaker matching.
        engine.processMicBuffer(Self.voiceBBuffer())
        engine.processMicBuffer(Self.voiceBBuffer())
        #expect(engine.currentMicSpeakerLabel() == "Speaker 2")
        #expect(engine.detectedSpeakerClusters == ["Speaker 2"])
        let clusters = engine.currentSpeakerClusters()
        #expect(clusters.map(\.clusterLabel) == ["Speaker 2"])
        #expect(clusters[0].embedding.count == 12)

        engine.clearSystemAudioError()
        #expect(engine.systemAudioError == nil)
    }

    @MainActor
    @Test("SCStream runtime error surfaces warning and switches to mic-only diarization")
    func systemAudioRuntimeErrorSwitchesToMicDiarization() {
        let engine = MeetingAudioCaptureEngine()
        let streamErr = NSError(
            domain: "com.vesper.test.scstream",
            code: 42,
            userInfo: [NSLocalizedDescriptionKey: "Display configuration changed"]
        )

        engine.handleSystemAudioStoppedWithError(streamErr)

        #expect(!engine.systemAudioEnabled)
        #expect(engine.systemAudioError?.contains("Display configuration changed") == true)

        engine.processMicBuffer(Self.voiceABuffer())
        engine.processMicBuffer(Self.voiceBBuffer())
        engine.processMicBuffer(Self.voiceBBuffer())
        #expect(engine.currentMicSpeakerLabel() == "Speaker 2")
        #expect(engine.detectedSpeakerClusters == ["Speaker 2"])
    }
}

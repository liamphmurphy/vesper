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
                == "Diarized Microphone"
        )

        #expect(RecorderScreen.validatePlayableAudio(data: Data(), duration: 1.0) != nil)
        #expect(RecorderScreen.validatePlayableAudio(data: Data([0x01, 0x02]), duration: 0) != nil)
        #expect(RecorderScreen.validatePlayableAudio(data: Data([0x01, 0x02]), duration: 1.5) == nil)

        #expect(RecorderScreen.speakerClusterCountText(count: 1, systemAudioEnabled: true) == "1 remote speaker")
        #expect(RecorderScreen.speakerClusterCountText(count: 2, systemAudioEnabled: true) == "2 remote speakers")
        #expect(RecorderScreen.speakerClusterCountText(count: 1, systemAudioEnabled: false) == "1 other speaker")
        #expect(RecorderScreen.speakerClusterCountText(count: 3, systemAudioEnabled: false) == "3 other speakers")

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
}

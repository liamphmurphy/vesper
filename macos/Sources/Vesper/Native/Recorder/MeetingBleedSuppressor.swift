import Accelerate
import AVFoundation
import Foundation
import VesperCore

/// Suppresses speaker-to-mic acoustic bleed in dual-channel meeting recordings at two layers:
///
/// 1. **Audio-level energy gating (audio-thread safe):**
///    Tracks recent remote system-audio linear RMS energy. While remote audio is actively playing,
///    low-level mic buffers that fall below both the remote-relative bleed ratio and the local
///    barge-in threshold are flagged so the mic speech analyzer receives silence (while the raw
///    mic audio still writes to the recording file).
///
/// 2. **Transcript-level cross-channel near-duplicate suppression and late-remote retraction:**
///    Tracks recent remote finalized segments and the active remote partial. Suppresses `"Me"`
///    partials and finals that echo overlapping remote speech, and identifies premature `"Me"`
///    segments to retract when the remote channel finalizes the same utterance slightly afterward.
final class MeetingBleedSuppressor: Sendable {
    private let core: PeBleedSuppressor

    init(
        remoteActiveRMSThreshold: Float = 0.015,
        remoteActivityWindowMs: Int64 = 450,
        bleedRatioThreshold: Float = 0.65,
        bargeInMicRMSThreshold: Float = 0.14,
        transcriptOverlapLagMs: Int64 = 3_500,
        transcriptOverlapLeadMs: Int64 = 2_500
    ) {
        self.core = PeBleedSuppressor(
            remoteActiveRmsThreshold: remoteActiveRMSThreshold,
            remoteActivityWindowMs: remoteActivityWindowMs,
            bleedRatioThreshold: bleedRatioThreshold,
            bargeInMicRmsThreshold: bargeInMicRMSThreshold,
            transcriptOverlapLagMs: transcriptOverlapLagMs,
            transcriptOverlapLeadMs: transcriptOverlapLeadMs
        )
    }

    func reset() {
        core.reset()
    }

    // MARK: - Layer 1: Audio-Level Bleed Gating

    /// Records the linear RMS energy (`0...1`) of an incoming remote system-audio PCM buffer.
    func recordRemoteAudioRMS(_ rms: Float, atMs: Int64) {
        core.recordRemoteAudioRms(rms: rms, atMs: atMs)
    }

    /// Returns `true` when the microphone buffer's energy looks like low-level speaker bleed
    /// during active remote playback and should be muted before reaching the mic speech analyzer.
    func shouldGateMicBuffer(rms micRMS: Float, atMs: Int64) -> Bool {
        core.shouldGateMicBuffer(rms: micRMS, atMs: atMs)
    }

    // MARK: - Layer 2: Transcript-Level Near-Duplicate Suppression & Retraction

    func updateRemotePartial(text: String, atMs: Int64) {
        core.updateRemotePartial(text: text, atMs: atMs)
    }

    func recordRemoteFinal(text: String, startMs: Int64, endMs: Int64) {
        core.recordRemoteFinal(text: text, startMs: startMs, endMs: endMs)
    }

    func shouldSuppressMicPartial(text: String, atMs: Int64) -> Bool {
        core.shouldSuppressMicPartial(text: text, atMs: atMs)
    }

    func shouldSuppressMicFinal(text: String, startMs: Int64, endMs: Int64) -> Bool {
        core.shouldSuppressMicFinal(text: text, startMs: startMs, endMs: endMs)
    }

    /// Identifies recent `"Me"` segments in `segments` that were prematurely emitted from speaker
    /// bleed before the remote channel finalized the same utterance.
    func retractableMicSegmentIDs(
        forRemoteText text: String,
        startMs: Int64,
        endMs: Int64,
        in segments: [RecordingTranscriptSegment]
    ) -> [String] {
        let ffiSegments = segments.map {
            PeBleedSegment(
                id: $0.id,
                speaker: $0.speaker,
                text: $0.text,
                startMs: $0.startMs,
                endMs: $0.endMs
            )
        }
        return core.retractableMicSegmentIds(
            remoteText: text,
            startMs: startMs,
            endMs: endMs,
            segments: ffiSegments
        )
    }

    // MARK: - Audio & Text Utilities

    /// Computes linear RMS amplitude (`0...1`) across the buffer's audio channels.
    static func linearRMS(_ buffer: AVAudioPCMBuffer) -> Float {
        let frameCount = Int(buffer.frameLength)
        let channelCount = Int(buffer.format.channelCount)
        guard frameCount > 0, channelCount > 0 else { return 0 }

        if let floatData = buffer.floatChannelData {
            var peakChannelRMS: Float = 0
            if buffer.format.isInterleaved {
                let ptr = floatData[0]
                for ch in 0..<channelCount {
                    var rms: Float = 0
                    vDSP_rmsqv(ptr.advanced(by: ch), vDSP_Stride(channelCount), &rms, vDSP_Length(frameCount))
                    if rms.isFinite, rms > peakChannelRMS {
                        peakChannelRMS = rms
                    }
                }
            } else {
                for ch in 0..<channelCount {
                    var rms: Float = 0
                    vDSP_rmsqv(floatData[ch], 1, &rms, vDSP_Length(frameCount))
                    if rms.isFinite, rms > peakChannelRMS {
                        peakChannelRMS = rms
                    }
                }
            }
            return min(1, max(0, peakChannelRMS))
        }

        if let int16Data = buffer.int16ChannelData {
            let norm: Float = 1.0 / Float(Int16.max)
            var peakChannelRMS: Float = 0
            if buffer.format.isInterleaved {
                let ptr = int16Data[0]
                for ch in 0..<channelCount {
                    var sum: Float = 0
                    for i in 0..<frameCount {
                        let s = Float(ptr[i * channelCount + ch]) * norm
                        sum += s * s
                    }
                    let rms = (sum / Float(frameCount)).squareRoot()
                    if rms.isFinite, rms > peakChannelRMS {
                        peakChannelRMS = rms
                    }
                }
            } else {
                for ch in 0..<channelCount {
                    let ptr = int16Data[ch]
                    var sum: Float = 0
                    for i in 0..<frameCount {
                        let s = Float(ptr[i]) * norm
                        sum += s * s
                    }
                    let rms = (sum / Float(frameCount)).squareRoot()
                    if rms.isFinite, rms > peakChannelRMS {
                        peakChannelRMS = rms
                    }
                }
            }
            return min(1, max(0, peakChannelRMS))
        }

        return 0
    }

    /// Allocates a zero-filled PCM buffer matching `format` and `frameLength`.
    static func makeSilenceBuffer(
        matching format: AVAudioFormat,
        frameLength: AVAudioFrameCount
    ) -> AVAudioPCMBuffer? {
        guard frameLength > 0,
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frameLength)
        else { return nil }
        buffer.frameLength = frameLength
        let abl = UnsafeMutableAudioBufferListPointer(buffer.mutableAudioBufferList)
        for audioBuffer in abl {
            if let data = audioBuffer.mData, audioBuffer.mDataByteSize > 0 {
                memset(data, 0, Int(audioBuffer.mDataByteSize))
            }
        }
        return buffer
    }

    static func normalizedTokens(_ text: String) -> [String] {
        peBleedNormalizedTokens(text: text)
    }
}

import Accelerate
import AVFoundation
import Foundation
import os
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
    private struct EnergySample: Sendable {
        var atMs: Int64
        var rms: Float
    }

    private struct RemoteSegmentRecord: Sendable {
        let startMs: Int64
        let endMs: Int64
        let tokens: [String]
    }

    private struct RemotePartialRecord: Sendable {
        let atMs: Int64
        let tokens: [String]
    }

    private struct State: Sendable {
        var energySamples: [EnergySample] = []
        var remoteSegments: [RemoteSegmentRecord] = []
        var remotePartial: RemotePartialRecord?
    }

    private let state = OSAllocatedUnfairLock(initialState: State())
    private let remoteActiveRMSThreshold: Float
    private let remoteActivityWindowMs: Int64
    private let bleedRatioThreshold: Float
    private let bargeInMicRMSThreshold: Float
    private let transcriptOverlapLagMs: Int64
    private let transcriptOverlapLeadMs: Int64

    init(
        remoteActiveRMSThreshold: Float = 0.015,
        remoteActivityWindowMs: Int64 = 450,
        bleedRatioThreshold: Float = 0.65,
        bargeInMicRMSThreshold: Float = 0.14,
        transcriptOverlapLagMs: Int64 = 3_500,
        transcriptOverlapLeadMs: Int64 = 2_500
    ) {
        self.remoteActiveRMSThreshold = remoteActiveRMSThreshold
        self.remoteActivityWindowMs = max(50, remoteActivityWindowMs)
        self.bleedRatioThreshold = bleedRatioThreshold
        self.bargeInMicRMSThreshold = bargeInMicRMSThreshold
        self.transcriptOverlapLagMs = max(500, transcriptOverlapLagMs)
        self.transcriptOverlapLeadMs = max(500, transcriptOverlapLeadMs)
    }

    func reset() {
        state.withLock { st in
            st.energySamples.removeAll()
            st.remoteSegments.removeAll()
            st.remotePartial = nil
        }
    }

    // MARK: - Layer 1: Audio-Level Bleed Gating

    /// Records the linear RMS energy (`0...1`) of an incoming remote system-audio PCM buffer.
    func recordRemoteAudioRMS(_ rms: Float, atMs: Int64) {
        guard rms.isFinite else { return }
        let clamped = max(0, rms)
        state.withLock { st in
            if let lastIdx = st.energySamples.indices.last,
               atMs >= st.energySamples[lastIdx].atMs,
               atMs - st.energySamples[lastIdx].atMs < 40
            {
                st.energySamples[lastIdx].rms = max(st.energySamples[lastIdx].rms, clamped)
                st.energySamples[lastIdx].atMs = atMs
            } else {
                st.energySamples.append(EnergySample(atMs: atMs, rms: clamped))
            }

            let cutoff = atMs - 12_000
            if st.energySamples.count > 64, let firstKeep = st.energySamples.firstIndex(where: { $0.atMs >= cutoff }) {
                if firstKeep > 0 {
                    st.energySamples.removeFirst(firstKeep)
                }
            }
        }
    }

    /// Returns `true` when the microphone buffer's energy looks like low-level speaker bleed
    /// during active remote playback and should be muted before reaching the mic speech analyzer.
    func shouldGateMicBuffer(rms micRMS: Float, atMs: Int64) -> Bool {
        guard micRMS.isFinite, micRMS >= 0.002, micRMS < bargeInMicRMSThreshold else {
            return false
        }
        let peakRemoteRMS: Float = state.withLock { st in
            var peak: Float = 0
            for sample in st.energySamples.reversed() {
                let age = atMs - sample.atMs
                if age > remoteActivityWindowMs {
                    break
                }
                if age >= -100, sample.rms > peak {
                    peak = sample.rms
                }
            }
            return peak
        }
        guard peakRemoteRMS >= remoteActiveRMSThreshold else {
            return false
        }
        return micRMS < peakRemoteRMS * bleedRatioThreshold
    }

    // MARK: - Layer 2: Transcript-Level Near-Duplicate Suppression & Retraction

    func updateRemotePartial(text: String, atMs: Int64) {
        let tokens = Self.normalizedTokens(text)
        state.withLock { st in
            if tokens.isEmpty {
                st.remotePartial = nil
            } else {
                st.remotePartial = RemotePartialRecord(atMs: atMs, tokens: tokens)
            }
        }
    }

    func recordRemoteFinal(text: String, startMs: Int64, endMs: Int64) {
        let tokens = Self.normalizedTokens(text)
        let normalizedEnd = max(startMs, endMs)
        state.withLock { st in
            st.remotePartial = nil
            guard !tokens.isEmpty else { return }
            st.remoteSegments.append(
                RemoteSegmentRecord(startMs: startMs, endMs: normalizedEnd, tokens: tokens)
            )
            let cutoff = normalizedEnd - 20_000
            st.remoteSegments.removeAll { $0.endMs < cutoff }
            if st.remoteSegments.count > 32 {
                st.remoteSegments.removeFirst(st.remoteSegments.count - 32)
            }
        }
    }

    func shouldSuppressMicPartial(text: String, atMs: Int64) -> Bool {
        let micTokens = Self.normalizedTokens(text)
        guard !micTokens.isEmpty else { return false }

        return state.withLock { st in
            let hasTelemetry = !st.energySamples.isEmpty
            let remoteActive = Self.remoteAudioWasActive(
                in: st.energySamples,
                startMs: atMs,
                endMs: atMs,
                threshold: remoteActiveRMSThreshold,
                padMs: remoteActivityWindowMs
            )

            if let partial = st.remotePartial, abs(atMs - partial.atMs) <= 4_000 {
                if Self.isBleedMatch(
                    micTokens: micTokens,
                    remoteTokens: partial.tokens,
                    micStartMs: atMs,
                    micEndMs: atMs,
                    remoteStartMs: partial.atMs - 1_500,
                    remoteEndMs: partial.atMs,
                    hasAudioTelemetry: hasTelemetry,
                    remoteAudioWasActive: remoteActive,
                    lagMs: transcriptOverlapLagMs,
                    leadMs: transcriptOverlapLeadMs
                ) {
                    return true
                }
            }

            for seg in st.remoteSegments.reversed() {
                if atMs > seg.endMs + transcriptOverlapLagMs {
                    continue
                }
                if Self.isBleedMatch(
                    micTokens: micTokens,
                    remoteTokens: seg.tokens,
                    micStartMs: atMs,
                    micEndMs: atMs,
                    remoteStartMs: seg.startMs,
                    remoteEndMs: seg.endMs,
                    hasAudioTelemetry: hasTelemetry,
                    remoteAudioWasActive: remoteActive,
                    lagMs: transcriptOverlapLagMs,
                    leadMs: transcriptOverlapLeadMs
                ) {
                    return true
                }
            }

            return false
        }
    }

    func shouldSuppressMicFinal(text: String, startMs: Int64, endMs: Int64) -> Bool {
        let micTokens = Self.normalizedTokens(text)
        guard !micTokens.isEmpty else { return false }
        let normalizedEnd = max(startMs, endMs)

        return state.withLock { st in
            let hasTelemetry = !st.energySamples.isEmpty
            let remoteActive = Self.remoteAudioWasActive(
                in: st.energySamples,
                startMs: startMs,
                endMs: normalizedEnd,
                threshold: remoteActiveRMSThreshold,
                padMs: remoteActivityWindowMs
            )

            // 1. Check against each overlapping finalized remote segment.
            var overlappingSegments: [RemoteSegmentRecord] = []
            for seg in st.remoteSegments.reversed() {
                guard startMs <= seg.endMs + transcriptOverlapLagMs,
                      normalizedEnd >= seg.startMs - transcriptOverlapLeadMs
                else { continue }

                overlappingSegments.append(seg)
                if Self.isBleedMatch(
                    micTokens: micTokens,
                    remoteTokens: seg.tokens,
                    micStartMs: startMs,
                    micEndMs: normalizedEnd,
                    remoteStartMs: seg.startMs,
                    remoteEndMs: seg.endMs,
                    hasAudioTelemetry: hasTelemetry,
                    remoteAudioWasActive: remoteActive,
                    lagMs: transcriptOverlapLagMs,
                    leadMs: transcriptOverlapLeadMs
                ) {
                    return true
                }
            }

            // 2. Check against combined recent remote segments (handles one mic bleed segment
            //    spanning two consecutive remote segments).
            if overlappingSegments.count >= 2, micTokens.count >= 3 {
                let ordered = overlappingSegments.reversed()
                let combinedTokens = ordered.flatMap(\.tokens)
                let combinedStart = ordered.map(\.startMs).min() ?? startMs
                let combinedEnd = ordered.map(\.endMs).max() ?? normalizedEnd
                if Self.isBleedMatch(
                    micTokens: micTokens,
                    remoteTokens: combinedTokens,
                    micStartMs: startMs,
                    micEndMs: normalizedEnd,
                    remoteStartMs: combinedStart,
                    remoteEndMs: combinedEnd,
                    hasAudioTelemetry: hasTelemetry,
                    remoteAudioWasActive: remoteActive,
                    lagMs: transcriptOverlapLagMs,
                    leadMs: transcriptOverlapLeadMs
                ) {
                    return true
                }
            }

            // 3. Check against the active remote partial (handles mic finalizing slightly ahead
            //    of the remote channel).
            if let partial = st.remotePartial,
               startMs <= partial.atMs + transcriptOverlapLagMs,
               normalizedEnd >= partial.atMs - 4_000
            {
                if Self.isBleedMatch(
                    micTokens: micTokens,
                    remoteTokens: partial.tokens,
                    micStartMs: startMs,
                    micEndMs: normalizedEnd,
                    remoteStartMs: min(startMs, partial.atMs - 1_500),
                    remoteEndMs: partial.atMs,
                    hasAudioTelemetry: hasTelemetry,
                    remoteAudioWasActive: remoteActive,
                    lagMs: transcriptOverlapLagMs,
                    leadMs: transcriptOverlapLeadMs
                ) {
                    return true
                }
            }

            return false
        }
    }

    /// Identifies recent `"Me"` segments in `segments` that were prematurely emitted from speaker
    /// bleed before the remote channel finalized the same utterance.
    func retractableMicSegmentIDs(
        forRemoteText text: String,
        startMs: Int64,
        endMs: Int64,
        in segments: [RecordingTranscriptSegment]
    ) -> [String] {
        let remoteTokens = Self.normalizedTokens(text)
        guard !remoteTokens.isEmpty else { return [] }
        let normalizedEnd = max(startMs, endMs)

        let energySnapshot: [EnergySample] = state.withLock { $0.energySamples }
        let hasTelemetry = !energySnapshot.isEmpty

        var ids: [String] = []
        for seg in segments.reversed() {
            if seg.endMs < startMs - transcriptOverlapLeadMs - 2_000 {
                break
            }
            guard seg.speaker.trimmingCharacters(in: .whitespacesAndNewlines).caseInsensitiveCompare("Me") == .orderedSame else {
                continue
            }
            guard seg.startMs <= normalizedEnd + transcriptOverlapLagMs,
                  seg.endMs >= startMs - transcriptOverlapLeadMs
            else { continue }

            let micTokens = Self.normalizedTokens(seg.text)
            guard !micTokens.isEmpty else { continue }

            let remoteActive = Self.remoteAudioWasActive(
                in: energySnapshot,
                startMs: seg.startMs,
                endMs: seg.endMs,
                threshold: remoteActiveRMSThreshold,
                padMs: remoteActivityWindowMs
            )

            if Self.isBleedMatch(
                micTokens: micTokens,
                remoteTokens: remoteTokens,
                micStartMs: seg.startMs,
                micEndMs: seg.endMs,
                remoteStartMs: startMs,
                remoteEndMs: normalizedEnd,
                hasAudioTelemetry: hasTelemetry,
                remoteAudioWasActive: remoteActive,
                lagMs: transcriptOverlapLagMs,
                leadMs: transcriptOverlapLeadMs
            ) {
                ids.append(seg.id)
            }
        }
        return ids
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
        let stripped = text
            .lowercased()
            .replacingOccurrences(of: "'", with: "")
            .replacingOccurrences(of: "\u{2019}", with: "")
        var tokens: [String] = []
        var current = ""
        for scalar in stripped.unicodeScalars {
            if CharacterSet.alphanumerics.contains(scalar) {
                current.unicodeScalars.append(scalar)
            } else if !current.isEmpty {
                tokens.append(current)
                current.removeAll(keepingCapacity: true)
            }
        }
        if !current.isEmpty {
            tokens.append(current)
        }
        return tokens
    }

    private static func remoteAudioWasActive(
        in samples: [EnergySample],
        startMs: Int64,
        endMs: Int64,
        threshold: Float,
        padMs: Int64
    ) -> Bool {
        let low = startMs - padMs
        let high = endMs + padMs
        for sample in samples.reversed() {
            if sample.atMs < low {
                break
            }
            if sample.atMs <= high, sample.rms >= threshold {
                return true
            }
        }
        return false
    }

    private static func multisetIntersectionCount(_ a: [String], _ b: [String]) -> Int {
        var counts: [String: Int] = [:]
        counts.reserveCapacity(b.count)
        for token in b {
            counts[token, default: 0] += 1
        }
        var common = 0
        for token in a {
            if let remaining = counts[token], remaining > 0 {
                common += 1
                counts[token] = remaining - 1
            }
        }
        return common
    }

    private static func isBleedMatch(
        micTokens: [String],
        remoteTokens: [String],
        micStartMs: Int64,
        micEndMs: Int64,
        remoteStartMs: Int64,
        remoteEndMs: Int64,
        hasAudioTelemetry: Bool,
        remoteAudioWasActive: Bool,
        lagMs: Int64,
        leadMs: Int64
    ) -> Bool {
        guard !micTokens.isEmpty, !remoteTokens.isEmpty else { return false }
        guard micStartMs <= remoteEndMs + lagMs,
              micEndMs >= remoteStartMs - leadMs
        else { return false }

        let common = multisetIntersectionCount(micTokens, remoteTokens)
        guard common > 0 else { return false }

        let containment = Double(common) / Double(micTokens.count)
        let dice = (2.0 * Double(common)) / Double(micTokens.count + remoteTokens.count)

        // Short 1–2 word utterances (e.g. "okay", "yeah") need full token containment AND tight
        // temporal overlap (or confirmed active remote audio) so genuine user backchannels spoken
        // during pauses aren't swallowed.
        if micTokens.count <= 2 {
            guard containment >= 1.0 else { return false }
            let directOverlap = micStartMs <= remoteEndMs + 500 && micEndMs >= remoteStartMs - 500
            if remoteTokens.count > 2 {
                return directOverlap || (hasAudioTelemetry && remoteAudioWasActive)
            }
            if hasAudioTelemetry {
                return directOverlap || remoteAudioWasActive
            }
            return micStartMs <= remoteEndMs + 750 && micEndMs >= remoteStartMs - 750
        }

        return containment >= 0.72 || dice >= 0.65
    }
}

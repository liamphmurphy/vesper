import AVFoundation
import Foundation

/// Lightweight `AVAudioEngine` PCM player consuming `PORT_DISPLAY` `AudioPacket`
/// frames (`codec == 1` / S16LE interleaved PCM) from the guest PipeWire monitor.
@MainActor
final class DesktopAudioPlayer {
    var muted: Bool = false {
        didSet {
            playerNode.volume = muted ? 0.0 : 1.0
        }
    }

    private let engine = AVAudioEngine()
    private let playerNode = AVAudioPlayerNode()
    private var configuredFormat: AVAudioFormat?
    private var attached = false

    func enqueuePcmS16Le(data: Data, sampleRate: Double, channels: AVAudioChannelCount) {
        guard !muted, sampleRate >= 8_000, channels >= 1, channels <= 2 else { return }
        let bytesPerFrame = Int(channels) * MemoryLayout<Int16>.size
        guard bytesPerFrame > 0, data.count >= bytesPerFrame else { return }
        let frameCount = AVAudioFrameCount(data.count / bytesPerFrame)
        guard frameCount > 0 else { return }

        guard let format = ensureEngineStarted(sampleRate: sampleRate, channels: channels),
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frameCount),
              let floatData = buffer.floatChannelData else { return }

        buffer.frameLength = frameCount
        let chCount = Int(channels)
        let frames = Int(frameCount)
        data.withUnsafeBytes { raw in
            guard let samples = raw.bindMemory(to: Int16.self).baseAddress else { return }
            let scale: Float = 1.0 / 32768.0
            for f in 0..<frames {
                for c in 0..<chCount {
                    let s = Int16(littleEndian: samples[f * chCount + c])
                    floatData[c][f] = Float(s) * scale
                }
            }
        }
        playerNode.scheduleBuffer(buffer, completionHandler: nil)
        if !playerNode.isPlaying {
            playerNode.play()
        }
    }

    func stop() {
        if playerNode.isPlaying {
            playerNode.stop()
        }
        if engine.isRunning {
            engine.stop()
        }
    }

    private func ensureEngineStarted(sampleRate: Double, channels: AVAudioChannelCount) -> AVAudioFormat? {
        if let existing = configuredFormat,
           existing.sampleRate == sampleRate,
           existing.channelCount == channels {
            if !engine.isRunning {
                try? engine.start()
            }
            return existing
        }

        guard let format = AVAudioFormat(
            commonFormat: .pcmFormatFloat32,
            sampleRate: sampleRate,
            channels: channels,
            interleaved: false
        ) else { return nil }

        if engine.isRunning {
            playerNode.stop()
            engine.stop()
        }
        if !attached {
            engine.attach(playerNode)
            attached = true
        } else {
            engine.disconnectNodeOutput(playerNode)
        }
        engine.connect(playerNode, to: engine.mainMixerNode, format: format)
        playerNode.volume = muted ? 0.0 : 1.0
        do {
            try engine.start()
            configuredFormat = format
            return format
        } catch {
            configuredFormat = nil
            return nil
        }
    }
}

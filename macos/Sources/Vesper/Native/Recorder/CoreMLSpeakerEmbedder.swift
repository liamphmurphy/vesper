import Accelerate
import AVFoundation
import CoreML
import Foundation
import os

/// Abstracts neural speaker embedding extraction so `OnDeviceSpeakerDiarizer` can run CoreML
/// WeSpeaker inference in production and deterministic mock embedders in unit tests.
protocol SpeakerEmbeddingExtractor: Sendable {
    var embeddingDimension: Int { get }
    /// Computes an L2-normalized speaker embedding from 16 kHz mono Float32 speech samples.
    func embed(samples16kHz: [Float]) -> [Double]?
}

/// Frame-level speaker activity and overlap classification produced by a powerset segmentation model
/// (e.g. `pyannote_segmentation.mlmodelc`, ~17 ms per frame at 16 kHz).
struct SpeakerSegmentationFrame: Equatable, Sendable {
    /// Probability of non-speech / silence in `0...1`.
    let silenceProbability: Double
    /// Probability of two or more speakers talking simultaneously in `0...1`.
    let overlapProbability: Double
    /// Solo local speaker index (`0..<3`) when exactly one speaker is active without overlap,
    /// otherwise `nil` (silence or overlap).
    let soloLocalSpeaker: Int?
    /// Confidence of `soloLocalSpeaker` in `0...1` (0 when silence or overlap).
    let soloConfidence: Double
    /// Number of simultaneously active local speakers estimated in this frame (`0`, `1`, or `>= 2`).
    let activeSpeakerCount: Int

    var isSpeech: Bool { (1.0 - silenceProbability) >= 0.5 }
    var isOverlap: Bool { isSpeech && activeSpeakerCount >= 2 }
}

/// Result of running frame-level speaker segmentation over a continuous 16 kHz mono audio buffer.
struct SpeakerSegmentationResult: Equatable, Sendable {
    /// Active frames covering the real audio prefix (excluding right-padded silence tail).
    let frames: [SpeakerSegmentationFrame]
    /// Number of 16 kHz audio samples represented by each segmentation frame (~271.65 samples / ~17 ms).
    let samplesPerFrame: Double
}

/// Abstracts neural frame-level VAD + overlap + local-speaker segmentation so
/// `OnDeviceSpeakerDiarizer` can run `pyannote_segmentation.mlmodelc` on Apple Silicon and
/// deterministic mock segmenters in unit tests.
protocol SpeakerActivitySegmenter: Sendable {
    /// Maximum 16 kHz mono samples accepted per chunk (160,000 = 10 s for Pyannote 3.0).
    var maxChunkSamples: Int { get }
    /// Segments a continuous 16 kHz mono audio chunk into per-frame speech / solo-speaker / overlap states.
    func segment(samples16kHz: [Float]) -> SpeakerSegmentationResult?
}

/// Lifecycle state of the on-device CoreML diarization models (WeSpeaker + Pyannote segmentation).
enum SpeakerModelStatus: Equatable, Sendable {
    case notDownloaded
    case downloading(progress: Double, detail: String)
    case loading
    case ready(modelName: String, embeddingDimension: Int, segmentationActive: Bool = false)
    case failed(String)

    var isReady: Bool {
        if case .ready = self { return true }
        return false
    }

    var isBusy: Bool {
        switch self {
        case .downloading, .loading: return true
        default: return false
        }
    }
}

/// Fast audio utilities for converting arbitrary CoreAudio / ScreenCaptureKit PCM buffers into
/// 16 kHz mono Float32 samples suitable for WeSpeaker CoreML inference.
enum SpeakerAudioPreprocessor {
    static let targetSampleRate: Double = 16_000

    /// Extracts mono Float32 samples from any interleaved or non-interleaved Float32 / Int16
    /// `AVAudioPCMBuffer` and resamples them to 16 kHz.
    static func extractMono16kHz(from buffer: AVAudioPCMBuffer) -> [Float]? {
        guard let mono = extractMonoSamples(from: buffer), !mono.isEmpty else {
            return nil
        }
        let sourceRate = buffer.format.sampleRate > 0 ? buffer.format.sampleRate : 48_000
        return resample(mono, fromSampleRate: sourceRate, toSampleRate: targetSampleRate)
    }

    /// Computes linear RMS amplitude for a Float32 sample slice.
    static func linearRMS(_ samples: [Float]) -> Float {
        guard !samples.isEmpty else { return 0 }
        var rms: Float = 0
        vDSP_rmsqv(samples, 1, &rms, vDSP_Length(samples.count))
        return rms.isFinite ? max(0, rms) : 0
    }

    /// Extracts mono Float32 samples in `-1...1` from a PCM buffer (handling interleaved and
    /// non-interleaved Float32 and Int16 layouts safely).
    static func extractMonoSamples(from buffer: AVAudioPCMBuffer) -> [Float]? {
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

    /// Resamples a mono Float32 array using linear interpolation (with exact integer-ratio box
    /// averaging when downsampling by an integer factor such as 48 kHz -> 16 kHz to reduce aliasing).
    static func resample(_ samples: [Float], fromSampleRate sourceRate: Double, toSampleRate targetRate: Double) -> [Float] {
        guard !samples.isEmpty, sourceRate > 0, targetRate > 0 else { return [] }
        if abs(sourceRate - targetRate) < 1.0 {
            return samples
        }

        // Common macOS case: 48 kHz -> 16 kHz (exact 3:1 decimation with box anti-aliasing).
        let exactRatio = sourceRate / targetRate
        let roundedRatio = exactRatio.rounded()
        if roundedRatio >= 2.0, abs(exactRatio - roundedRatio) < 0.001 {
            let factor = Int(roundedRatio)
            let outCount = samples.count / factor
            guard outCount > 0 else { return [] }
            var out = [Float](repeating: 0, count: outCount)
            let inv = 1.0 / Float(factor)
            for i in 0..<outCount {
                var sum: Float = 0
                let base = i * factor
                for j in 0..<factor {
                    sum += samples[base + j]
                }
                out[i] = sum * inv
            }
            return out
        }

        let outCount = max(1, Int((Double(samples.count) * targetRate / sourceRate).rounded()))
        var out = [Float](repeating: 0, count: outCount)
        let step = sourceRate / targetRate
        let maxIdx = samples.count - 1
        for i in 0..<outCount {
            let pos = Double(i) * step
            let low = min(maxIdx, Int(pos))
            let high = min(maxIdx, low + 1)
            let frac = Float(pos - Double(low))
            out[i] = samples[low] * (1.0 - frac) + samples[high] * frac
        }
        return out
    }
}

/// CoreML wrapper for the WeSpeaker ResNet34-LM compiled model (`wespeaker_v2.mlmodelc` from
/// `FluidInference/speaker-diarization-coreml`), which bakes Kaldi STFT, 80-bin Mel filterbanks,
/// frame masking, per-utterance CMN, and Attentive Statistics Pooling directly into CoreML for
/// Apple Neural Engine / GPU execution.
final class CoreMLWeSpeakerEmbedder: SpeakerEmbeddingExtractor, @unchecked Sendable {
    struct TensorSpec: Sendable, Equatable {
        let waveformName: String
        let waveformShape: [Int]
        let waveformDataType: MLMultiArrayDataType
        let maskName: String?
        let maskShape: [Int]?
        let maskDataType: MLMultiArrayDataType?
        let outputName: String
        let embeddingDimension: Int

        var batchSize: Int {
            waveformShape.count >= 2 ? max(1, waveformShape[0]) : 1
        }

        var maxSamples: Int {
            waveformShape.last.map { max(1, $0) } ?? 160_000
        }

        var maskFrames: Int {
            maskShape?.last.map { max(1, $0) } ?? 589
        }
    }

    enum EmbedderError: LocalizedError {
        case incompatibleModel(String)
        case invalidTensorShape

        var errorDescription: String? {
            switch self {
            case .incompatibleModel(let detail):
                return "Speaker model has an unexpected CoreML schema: \(detail)"
            case .invalidTensorShape:
                return "Failed to allocate CoreML input tensors for speaker embedding."
            }
        }
    }

    let modelName: String
    let spec: TensorSpec
    var embeddingDimension: Int { spec.embeddingDimension }

    private let model: MLModel
    private let predictionLock = NSLock()

    init(compiledModelURL: URL, modelName: String = "WeSpeaker ResNet34") throws {
        let config = MLModelConfiguration()
        config.computeUnits = .all
        let loaded = try MLModel(contentsOf: compiledModelURL, configuration: config)
        self.spec = try Self.inspectSpec(from: loaded.modelDescription)
        self.model = loaded
        self.modelName = modelName
    }

    /// Inspects an `MLModelDescription` to resolve the exact waveform input, optional mask input,
    /// and speaker embedding output names, shapes, and data types.
    static func inspectSpec(from description: MLModelDescription) throws -> TensorSpec {
        let inputs = description.inputDescriptionsByName
        let outputs = description.outputDescriptionsByName

        guard let waveformDesc = inputs["waveform"]
            ?? inputs.values.first(where: { $0.name.localizedCaseInsensitiveContains("wave") || $0.name.localizedCaseInsensitiveContains("audio") })
            ?? inputs.values.first(where: { ($0.multiArrayConstraint?.shape.last?.intValue ?? 0) >= 16_000 }),
              let waveformConstraint = waveformDesc.multiArrayConstraint
        else {
            throw EmbedderError.incompatibleModel("missing waveform input tensor")
        }

        let waveformShape = resolvedShape(from: waveformConstraint, fallback: [1, 160_000])
        let maskDesc = inputs["mask"]
            ?? inputs.values.first(where: { $0.name != waveformDesc.name && ($0.name.localizedCaseInsensitiveContains("mask") || $0.name.localizedCaseInsensitiveContains("weight")) })
        let maskConstraint = maskDesc?.multiArrayConstraint
        let maskShape = maskConstraint.map { resolvedShape(from: $0, fallback: [waveformShape.first ?? 1, 589]) }

        guard let outputDesc = outputs["embedding"]
            ?? outputs["embeddings"]
            ?? outputs.values.first(where: { $0.multiArrayConstraint != nil }),
              let outputConstraint = outputDesc.multiArrayConstraint
        else {
            throw EmbedderError.incompatibleModel("missing embedding output tensor")
        }

        let outShape = resolvedShape(from: outputConstraint, fallback: [waveformShape.first ?? 1, 256])
        let dim = max(1, outShape.last ?? 256)

        return TensorSpec(
            waveformName: waveformDesc.name,
            waveformShape: waveformShape,
            waveformDataType: waveformConstraint.dataType,
            maskName: maskDesc?.name,
            maskShape: maskShape,
            maskDataType: maskConstraint?.dataType,
            outputName: outputDesc.name,
            embeddingDimension: dim
        )
    }

    func embed(samples16kHz: [Float]) -> [Double]? {
        guard !samples16kHz.isEmpty else { return nil }
        do {
            guard let provider = try Self.makeInputFeatureProvider(samples16kHz: samples16kHz, spec: spec) else {
                return nil
            }
            let output: MLFeatureProvider = try predictionLock.withLock {
                try model.prediction(from: provider)
            }
            guard let array = output.featureValue(for: spec.outputName)?.multiArrayValue else {
                return nil
            }
            return Self.extractNormalizedEmbedding(from: array, expectedDimension: spec.embeddingDimension)
        } catch {
            return nil
        }
    }

    /// Strips exact digital-silence frames (25 ms / 400 samples at 16 kHz) and repeat-pads (loops)
    /// active speech to fill `targetCount` samples (160,000 = 10 s for `wespeaker_v2.mlmodelc`).
    ///
    /// Why repeat-pad instead of zero-pad: `wespeaker_v2.mlmodelc` fuses Kaldi FBank + per-utterance
    /// CMN (`mel - reduce_mean(mel, all_frames)`) over the full 10 s input before mask pooling.
    /// Zero-padding 8.5 s of silence fills 85% of the frames with the `-15.9` log floor, shifting
    /// every real speech frame by ~`+13.5` and collapsing all voices onto the same embedding.
    /// Repeat-padding matches FluidAudio's `EmbeddingExtractor.fillWaveformBuffer` so CMN computes
    /// the true mean of the speaker's voice across all frames.
    static func repeatPadWaveform(_ samples16kHz: [Float], targetCount: Int) -> [Float]? {
        guard targetCount > 0, !samples16kHz.isEmpty else { return nil }

        // Remove exact digital-silence 25 ms frames so log(0 + eps) never contaminates FBank CMN.
        let frameLength = 400
        let silenceFloor: Float = 1e-6
        var active: [Float] = []
        active.reserveCapacity(samples16kHz.count)

        var idx = 0
        while idx < samples16kHz.count {
            let end = min(idx + frameLength, samples16kHz.count)
            var peak: Float = 0
            for j in idx..<end {
                let a = abs(samples16kHz[j])
                if a > peak { peak = a }
            }
            if peak >= silenceFloor {
                active.append(contentsOf: samples16kHz[idx..<end])
            }
            idx = end
        }

        guard !active.isEmpty else { return nil }
        if active.count >= targetCount {
            return Array(active.suffix(targetCount))
        }

        // Loop (doubling copy) until the full 10 s waveform buffer is filled with active speech.
        var padded = [Float](repeating: 0, count: targetCount)
        padded.withUnsafeMutableBufferPointer { dst in
            guard let base = dst.baseAddress else { return }
            active.withUnsafeBufferPointer { src in
                guard let srcBase = src.baseAddress else { return }
                base.update(from: srcBase, count: active.count)
            }
            var filled = active.count
            while filled < targetCount {
                let copyCount = min(filled, targetCount - filled)
                base.advanced(by: filled).update(from: base, count: copyCount)
                filled += copyCount
            }
        }
        return padded
    }

    /// Packs a 16 kHz mono speech window into `waveform` (repeat-padded across all `maxSamples` with
    /// zero digital silence) and `mask` (`1.0` across all `maskFrames`, matching the repeat-padded
    /// waveform), honoring `MLMultiArray.strides` for ANE-padded layouts.
    static func makeInputFeatureProvider(
        samples16kHz: [Float],
        spec: TensorSpec
    ) throws -> MLDictionaryFeatureProvider? {
        let maxSamples = spec.maxSamples
        guard let paddedWaveform = repeatPadWaveform(samples16kHz, targetCount: maxSamples) else {
            return nil
        }

        let waveformArray = try MLMultiArray(
            shape: spec.waveformShape.map { NSNumber(value: $0) },
            dataType: spec.waveformDataType
        )
        let batchSize = spec.batchSize

        fillZero(waveformArray)
        for batch in 0..<batchSize {
            writeRow(paddedWaveform, into: waveformArray, batch: batch)
        }

        var features: [String: MLFeatureValue] = [
            spec.waveformName: MLFeatureValue(multiArray: waveformArray),
        ]

        if let maskName = spec.maskName,
           let maskShape = spec.maskShape,
           let maskDataType = spec.maskDataType
        {
            let maskArray = try MLMultiArray(
                shape: maskShape.map { NSNumber(value: $0) },
                dataType: maskDataType
            )
            let maskBatch = maskShape.count >= 2 ? max(1, maskShape[0]) : 1
            let totalFrames = spec.maskFrames
            let ones = [Float](repeating: 1.0, count: totalFrames)

            fillZero(maskArray)
            for batch in 0..<maskBatch {
                writeRow(ones, into: maskArray, batch: batch)
            }
            features[maskName] = MLFeatureValue(multiArray: maskArray)
        }

        return try MLDictionaryFeatureProvider(dictionary: features)
    }

    /// Reads the first batch row of the output `MLMultiArray` (honoring `strides`) and returns an
    /// L2-normalized `[Double]` embedding vector.
    static func extractNormalizedEmbedding(from array: MLMultiArray, expectedDimension: Int) -> [Double]? {
        let shape = array.shape.map(\.intValue)
        let dim = shape.last ?? expectedDimension
        guard dim > 0, array.count >= dim else { return nil }

        let colStride = max(1, array.strides.last?.intValue ?? 1)
        let storageCount = storageSpan(of: array)
        guard (dim - 1) * colStride < storageCount else { return nil }

        var raw = [Double](repeating: 0, count: dim)
        switch array.dataType {
        case .float32:
            let ptr = array.dataPointer.bindMemory(to: Float.self, capacity: storageCount)
            for i in 0..<dim {
                raw[i] = Double(ptr[i * colStride])
            }
        case .float16:
            let ptr = array.dataPointer.bindMemory(to: Float16.self, capacity: storageCount)
            for i in 0..<dim {
                raw[i] = Double(ptr[i * colStride])
            }
        case .double:
            let ptr = array.dataPointer.bindMemory(to: Double.self, capacity: storageCount)
            for i in 0..<dim {
                raw[i] = ptr[i * colStride]
            }
        default:
            for i in 0..<dim {
                raw[i] = array[i * colStride].doubleValue
            }
        }

        var normSq = 0.0
        for v in raw {
            guard v.isFinite else { return nil }
            normSq += v * v
        }
        guard normSq > 1e-12 else { return nil }
        let invNorm = 1.0 / sqrt(normSq)
        return raw.map { $0 * invNorm }
    }

    static func storageSpan(of array: MLMultiArray) -> Int {
        guard !array.shape.isEmpty, array.shape.count == array.strides.count else {
            return array.count
        }
        var maxIndex = 0
        for (dim, stride) in zip(array.shape, array.strides) {
            let d = dim.intValue
            let s = stride.intValue
            if d > 1 && s > 0 {
                maxIndex += (d - 1) * s
            }
        }
        return max(array.count, maxIndex + 1)
    }

    static func resolvedShape(from constraint: MLMultiArrayConstraint, fallback: [Int]) -> [Int] {
        let raw = constraint.shape.map(\.intValue)
        if !raw.isEmpty, raw.allSatisfy({ $0 > 0 }) {
            return raw
        }
        if let enumerated = constraint.shapeConstraint.enumeratedShapes.first {
            let candidate = enumerated.map(\.intValue)
            if !candidate.isEmpty, candidate.allSatisfy({ $0 > 0 }) {
                return candidate
            }
        }
        return fallback
    }

    static func fillZero(_ array: MLMultiArray) {
        let span = storageSpan(of: array)
        guard span > 0 else { return }
        switch array.dataType {
        case .float32:
            memset(array.dataPointer, 0, span * MemoryLayout<Float>.stride)
        case .float16:
            memset(array.dataPointer, 0, span * MemoryLayout<Float16>.stride)
        case .double:
            memset(array.dataPointer, 0, span * MemoryLayout<Double>.stride)
        default:
            for i in 0..<array.count {
                array[i] = 0
            }
        }
    }

    static func writeRow(_ source: [Float], into array: MLMultiArray, batch: Int) {
        let count = source.count
        guard count > 0 else { return }
        let strides = array.strides.map(\.intValue)
        let rowStride = strides.count >= 2 ? max(0, strides[0]) : 0
        let colStride = max(1, strides.last ?? 1)
        let rowStart = batch * rowStride
        let span = storageSpan(of: array)
        guard rowStart >= 0, rowStart + (count - 1) * colStride < span else { return }

        switch array.dataType {
        case .float32:
            let dst = array.dataPointer.bindMemory(to: Float.self, capacity: span)
            if colStride == 1 {
                source.withUnsafeBufferPointer { buf in
                    guard let base = buf.baseAddress else { return }
                    dst.advanced(by: rowStart).update(from: base, count: count)
                }
            } else {
                for i in 0..<count {
                    dst[rowStart + i * colStride] = source[i]
                }
            }
        case .float16:
            let dst = array.dataPointer.bindMemory(to: Float16.self, capacity: span)
            for i in 0..<count {
                dst[rowStart + i * colStride] = Float16(source[i])
            }
        case .double:
            let dst = array.dataPointer.bindMemory(to: Double.self, capacity: span)
            for i in 0..<count {
                dst[rowStart + i * colStride] = Double(source[i])
            }
        default:
            for i in 0..<count {
                array[rowStart + i * colStride] = NSNumber(value: source[i])
            }
        }
    }
}

/// CoreML wrapper for Pyannote 3.0 powerset speaker segmentation (`pyannote_segmentation.mlmodelc`
/// from `FluidInference/speaker-diarization-coreml`).
///
/// Processes up to 10 seconds (160,000 samples at 16 kHz mono) and emits 589 frame-level
/// powerset classifications (~17 ms/frame) across 7 classes:
/// - `0`: silence / non-speech
/// - `1...3`: solo local speaker 0, 1, or 2
/// - `4...6`: overlapping speech pairs (0+1, 0+2, 1+2)
///
/// Unlike WeSpeaker (which requires repeat-padding for utterance CMN), Pyannote's SincNet + BiLSTM
/// natively models silence, so shorter audio is right-zero-padded and only the active audio frame
/// prefix is returned.
final class CoreMLPyannoteSegmenter: SpeakerActivitySegmenter, @unchecked Sendable {
    struct TensorSpec: Sendable, Equatable {
        let waveformName: String
        let waveformShape: [Int]
        let waveformDataType: MLMultiArrayDataType
        let outputName: String
        let outputShape: [Int]

        var batchSize: Int {
            waveformShape.count >= 2 ? max(1, waveformShape[0]) : 1
        }

        var maxSamples: Int {
            waveformShape.last.map { max(1, $0) } ?? 160_000
        }

        var totalFrames: Int {
            if outputShape.count >= 3 {
                return max(1, outputShape[1])
            }
            if outputShape.count == 2 {
                return max(1, outputShape[0])
            }
            return 589
        }

        var classCount: Int {
            outputShape.last.map { max(1, $0) } ?? 7
        }
    }

    enum SegmenterError: LocalizedError {
        case incompatibleModel(String)

        var errorDescription: String? {
            switch self {
            case .incompatibleModel(let detail):
                return "Segmentation model has an unexpected CoreML schema: \(detail)"
            }
        }
    }

    let modelName: String
    let spec: TensorSpec
    var maxChunkSamples: Int { spec.maxSamples }

    private let model: MLModel
    private let predictionLock = NSLock()

    init(compiledModelURL: URL, modelName: String = "Pyannote Segmentation 3.0") throws {
        let config = MLModelConfiguration()
        config.computeUnits = .all
        let loaded = try MLModel(contentsOf: compiledModelURL, configuration: config)
        self.spec = try Self.inspectSpec(from: loaded.modelDescription)
        self.model = loaded
        self.modelName = modelName
    }

    static func inspectSpec(from description: MLModelDescription) throws -> TensorSpec {
        let inputs = description.inputDescriptionsByName
        let outputs = description.outputDescriptionsByName

        guard let waveformDesc = inputs["audio"]
            ?? inputs["waveform"]
            ?? inputs.values.first(where: { $0.name.localizedCaseInsensitiveContains("audio") || $0.name.localizedCaseInsensitiveContains("wave") })
            ?? inputs.values.first(where: { ($0.multiArrayConstraint?.shape.last?.intValue ?? 0) >= 16_000 }),
              let waveformConstraint = waveformDesc.multiArrayConstraint
        else {
            throw SegmenterError.incompatibleModel("missing audio/waveform input tensor")
        }

        let waveformShape = CoreMLWeSpeakerEmbedder.resolvedShape(from: waveformConstraint, fallback: [1, 160_000])

        guard let outputDesc = outputs["segments"]
            ?? outputs["logits"]
            ?? outputs["output"]
            ?? outputs.values.first(where: { $0.multiArrayConstraint != nil }),
              let outputConstraint = outputDesc.multiArrayConstraint
        else {
            throw SegmenterError.incompatibleModel("missing segmentation output tensor")
        }

        let outputShape = CoreMLWeSpeakerEmbedder.resolvedShape(from: outputConstraint, fallback: [1, 589, 7])
        return TensorSpec(
            waveformName: waveformDesc.name,
            waveformShape: waveformShape,
            waveformDataType: waveformConstraint.dataType,
            outputName: outputDesc.name,
            outputShape: outputShape
        )
    }

    func segment(samples16kHz: [Float]) -> SpeakerSegmentationResult? {
        guard !samples16kHz.isEmpty else { return nil }
        do {
            let activeSamples = samples16kHz.count > spec.maxSamples
                ? Array(samples16kHz.suffix(spec.maxSamples))
                : samples16kHz
            let provider = try Self.makeInputFeatureProvider(samples16kHz: activeSamples, spec: spec)
            let output: MLFeatureProvider = try predictionLock.withLock {
                try model.prediction(from: provider)
            }
            guard let array = output.featureValue(for: spec.outputName)?.multiArrayValue else {
                return nil
            }
            return Self.decodeSegmentationOutput(
                from: array,
                activeSampleCount: activeSamples.count,
                maxSamples: spec.maxSamples
            )
        } catch {
            return nil
        }
    }

    /// Packs a continuous 16 kHz mono audio buffer into the segmentation input tensor,
    /// right-zero-padding shorter buffers cleanly up to `spec.maxSamples`.
    static func makeInputFeatureProvider(
        samples16kHz: [Float],
        spec: TensorSpec
    ) throws -> MLDictionaryFeatureProvider {
        let maxSamples = spec.maxSamples
        let slice = samples16kHz.count > maxSamples
            ? Array(samples16kHz.suffix(maxSamples))
            : samples16kHz

        let waveformArray = try MLMultiArray(
            shape: spec.waveformShape.map { NSNumber(value: $0) },
            dataType: spec.waveformDataType
        )
        CoreMLWeSpeakerEmbedder.fillZero(waveformArray)
        for batch in 0..<spec.batchSize {
            CoreMLWeSpeakerEmbedder.writeRow(slice, into: waveformArray, batch: batch)
        }
        return try MLDictionaryFeatureProvider(dictionary: [
            spec.waveformName: MLFeatureValue(multiArray: waveformArray),
        ])
    }

    /// Decodes a stride-aware `[1, frames, classes]` or `[frames, classes]` segmentation tensor
    /// into per-frame speech, solo-speaker, and overlap classifications covering only the active
    /// audio prefix (`activeSampleCount` out of `maxSamples`).
    static func decodeSegmentationOutput(
        from array: MLMultiArray,
        activeSampleCount: Int,
        maxSamples: Int
    ) -> SpeakerSegmentationResult? {
        let shape = array.shape.map(\.intValue)
        let strides = array.strides.map(\.intValue)
        guard shape.count == strides.count, shape.count >= 2 else { return nil }

        let totalFrames: Int
        let classCount: Int
        let frameStride: Int
        let classStride: Int

        if shape.count >= 3 {
            totalFrames = shape[shape.count - 2]
            classCount = shape[shape.count - 1]
            frameStride = max(1, strides[strides.count - 2])
            classStride = max(1, strides[strides.count - 1])
        } else {
            totalFrames = shape[0]
            classCount = shape[1]
            frameStride = max(1, strides[0])
            classStride = max(1, strides[1])
        }

        guard totalFrames > 0, classCount >= 3, maxSamples > 0, activeSampleCount > 0 else {
            return nil
        }

        let span = CoreMLWeSpeakerEmbedder.storageSpan(of: array)
        let activeFraction = min(1.0, Double(activeSampleCount) / Double(maxSamples))
        let activeFrames = max(1, min(totalFrames, Int((activeFraction * Double(totalFrames)).rounded(.up))))
        let samplesPerFrame = Double(maxSamples) / Double(totalFrames)

        var frames: [SpeakerSegmentationFrame] = []
        frames.reserveCapacity(activeFrames)
        var row = [Double](repeating: 0, count: classCount)

        for frameIdx in 0..<activeFrames {
            let base = frameIdx * frameStride
            guard base + (classCount - 1) * classStride < span else { break }

            switch array.dataType {
            case .float32:
                let ptr = array.dataPointer.bindMemory(to: Float.self, capacity: span)
                for c in 0..<classCount {
                    row[c] = Double(ptr[base + c * classStride])
                }
            case .float16:
                let ptr = array.dataPointer.bindMemory(to: Float16.self, capacity: span)
                for c in 0..<classCount {
                    row[c] = Double(ptr[base + c * classStride])
                }
            case .double:
                let ptr = array.dataPointer.bindMemory(to: Double.self, capacity: span)
                for c in 0..<classCount {
                    row[c] = ptr[base + c * classStride]
                }
            default:
                for c in 0..<classCount {
                    row[c] = array[base + c * classStride].doubleValue
                }
            }

            if classCount >= 7 {
                frames.append(decodePowersetFrame(row))
            } else {
                frames.append(decodeMultiLabelFrame(row))
            }
        }

        guard !frames.isEmpty else { return nil }
        return SpeakerSegmentationResult(frames: frames, samplesPerFrame: samplesPerFrame)
    }

    /// Decodes a 7-class Pyannote powerset frame (`0`: silence, `1...3`: solo speakers 0..2,
    /// `4...6`: overlapping pairs 0+1, 0+2, 1+2). Handles log-probabilities, raw logits, and
    /// pre-normalized probabilities identically.
    static func decodePowersetFrame(_ rawValues: [Double]) -> SpeakerSegmentationFrame {
        guard rawValues.count >= 7, rawValues.allSatisfy(\.isFinite) else {
            return SpeakerSegmentationFrame(
                silenceProbability: 1.0,
                overlapProbability: 0.0,
                soloLocalSpeaker: nil,
                soloConfidence: 0.0,
                activeSpeakerCount: 0
            )
        }

        let probs = normalizedProbabilities(rawValues)
        let silenceProb = min(1.0, max(0.0, probs[0]))
        let overlapProb = min(1.0, max(0.0, probs[4] + probs[5] + probs[6]))

        var bestClass = 0
        var bestProb = probs[0]
        for idx in 1..<probs.count where probs[idx] > bestProb {
            bestProb = probs[idx]
            bestClass = idx
        }

        let isSpeech = (1.0 - silenceProb) >= 0.5
        guard isSpeech else {
            return SpeakerSegmentationFrame(
                silenceProbability: silenceProb,
                overlapProbability: overlapProb,
                soloLocalSpeaker: nil,
                soloConfidence: 0.0,
                activeSpeakerCount: 0
            )
        }

        if bestClass >= 4 || overlapProb >= 0.35 {
            return SpeakerSegmentationFrame(
                silenceProbability: silenceProb,
                overlapProbability: overlapProb,
                soloLocalSpeaker: nil,
                soloConfidence: 0.0,
                activeSpeakerCount: 2
            )
        }

        var bestSolo = 0
        var bestSoloProb = probs[1]
        for speaker in 1..<3 where probs[1 + speaker] > bestSoloProb {
            bestSoloProb = probs[1 + speaker]
            bestSolo = speaker
        }

        return SpeakerSegmentationFrame(
            silenceProbability: silenceProb,
            overlapProbability: overlapProb,
            soloLocalSpeaker: bestSoloProb >= 0.30 ? bestSolo : nil,
            soloConfidence: bestSoloProb,
            activeSpeakerCount: 1
        )
    }

    /// Decodes a 3-speaker multi-label frame (sigmoid/probabilities per local speaker) as a
    /// compatibility fallback if a custom multi-label CoreML segmentation model is loaded.
    static func decodeMultiLabelFrame(_ rawValues: [Double]) -> SpeakerSegmentationFrame {
        guard !rawValues.isEmpty, rawValues.allSatisfy(\.isFinite) else {
            return SpeakerSegmentationFrame(
                silenceProbability: 1.0,
                overlapProbability: 0.0,
                soloLocalSpeaker: nil,
                soloConfidence: 0.0,
                activeSpeakerCount: 0
            )
        }

        let alreadyProbs = rawValues.allSatisfy { $0 >= 0.0 && $0 <= 1.0 }
        let probs = alreadyProbs ? rawValues : rawValues.map { 1.0 / (1.0 + exp(-max(-30.0, min(30.0, $0)))) }

        var activeSpeakers: [(Int, Double)] = []
        var maxProb = 0.0
        for (idx, p) in probs.enumerated() {
            if p > maxProb { maxProb = p }
            if p >= 0.5 {
                activeSpeakers.append((idx, p))
            }
        }

        let silenceProb = max(0.0, min(1.0, 1.0 - maxProb))
        if activeSpeakers.isEmpty {
            return SpeakerSegmentationFrame(
                silenceProbability: silenceProb,
                overlapProbability: 0.0,
                soloLocalSpeaker: nil,
                soloConfidence: 0.0,
                activeSpeakerCount: 0
            )
        }
        if activeSpeakers.count >= 2 {
            let sorted = probs.sorted(by: >)
            let overlapProb = sorted.count >= 2 ? sorted[1] : 0.5
            return SpeakerSegmentationFrame(
                silenceProbability: silenceProb,
                overlapProbability: overlapProb,
                soloLocalSpeaker: nil,
                soloConfidence: 0.0,
                activeSpeakerCount: activeSpeakers.count
            )
        }
        let solo = activeSpeakers[0]
        return SpeakerSegmentationFrame(
            silenceProbability: silenceProb,
            overlapProbability: 0.0,
            soloLocalSpeaker: solo.0,
            soloConfidence: solo.1,
            activeSpeakerCount: 1
        )
    }

    private static func normalizedProbabilities(_ values: [Double]) -> [Double] {
        let sum = values.reduce(0.0, +)
        if values.allSatisfy({ $0 >= -1e-4 && $0 <= 1.0001 }), abs(sum - 1.0) <= 0.02 {
            return values.map { min(1.0, max(0.0, $0)) }
        }
        // Softmax works identically on raw logits and log-probabilities (since log-probs differ
        // from logits only by an additive constant per frame).
        let maxVal = values.max() ?? 0.0
        var exps = [Double](repeating: 0, count: values.count)
        var expSum = 0.0
        for i in 0..<values.count {
            let e = exp(values[i] - maxVal)
            exps[i] = e
            expSum += e
        }
        guard expSum > 0 else {
            return [Double](repeating: 1.0 / Double(values.count), count: values.count)
        }
        return exps.map { $0 / expSum }
    }
}

/// Manages local caching and on-demand Hugging Face download of the compiled CoreML diarization
/// pipeline (`wespeaker_v2.mlmodelc` + `pyannote_segmentation.mlmodelc` from
/// `FluidInference/speaker-diarization-coreml`).
enum CoreMLSpeakerModelStore {
    static let repoID = "FluidInference/speaker-diarization-coreml"
    static let modelFolderName = "wespeaker_v2.mlmodelc"
    static let segmentationFolderName = "pyannote_segmentation.mlmodelc"
    static let displayName = "WeSpeaker + Pyannote (CoreML)"
    static let embedderOnlyDisplayName = "WeSpeaker ResNet34 (CoreML)"

    private struct HFTreeEntry: Decodable {
        let type: String
        let path: String
        let size: Int64?
    }

    enum StoreError: LocalizedError {
        case invalidURL
        case httpStatus(Int, String)
        case emptyModelTree(String)

        var errorDescription: String? {
            switch self {
            case .invalidURL:
                return "Invalid Hugging Face model URL."
            case .httpStatus(let code, let path):
                return "Download failed (HTTP \(code)) for \(path)."
            case .emptyModelTree(let folder):
                return "No files found in \(repoID)/\(folder)."
            }
        }
    }

    /// Returns the base directory where CoreML speaker models are cached.
    static func modelsRootDirectoryURL(environment: [String: String] = ProcessInfo.processInfo.environment) -> URL {
        if let custom = environment["VESPER_SPEAKER_MODEL_DIR"]?.trimmingCharacters(in: .whitespacesAndNewlines),
           !custom.isEmpty
        {
            let url = URL(fileURLWithPath: custom)
            if url.lastPathComponent.hasSuffix(".mlmodelc") {
                return url.deletingLastPathComponent()
            }
            return url
        }
        let appSupport = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support", isDirectory: true)
        return appSupport
            .appendingPathComponent("Vesper", isDirectory: true)
            .appendingPathComponent("Models", isDirectory: true)
    }

    /// Returns the local directory where `wespeaker_v2.mlmodelc` is stored.
    /// Honors `VESPER_SPEAKER_MODEL_DIR` if set; otherwise uses
    /// `~/Library/Application Support/Vesper/Models/wespeaker_v2.mlmodelc`.
    static func modelDirectoryURL(environment: [String: String] = ProcessInfo.processInfo.environment) -> URL {
        if let custom = environment["VESPER_SPEAKER_MODEL_DIR"]?.trimmingCharacters(in: .whitespacesAndNewlines),
           !custom.isEmpty
        {
            let url = URL(fileURLWithPath: custom)
            if url.lastPathComponent.hasSuffix(".mlmodelc") {
                return url
            }
        }
        return modelsRootDirectoryURL(environment: environment)
            .appendingPathComponent(modelFolderName, isDirectory: true)
    }

    /// Returns the local directory where `pyannote_segmentation.mlmodelc` is stored.
    static func segmentationModelDirectoryURL(environment: [String: String] = ProcessInfo.processInfo.environment) -> URL {
        modelsRootDirectoryURL(environment: environment)
            .appendingPathComponent(segmentationFolderName, isDirectory: true)
    }

    /// Returns `true` when a complete compiled `.mlmodelc` bundle is already cached locally.
    static func isModelInstalled(at url: URL = modelDirectoryURL()) -> Bool {
        let fm = FileManager.default
        let metadata = url.appendingPathComponent("metadata.json").path
        let coremlData = url.appendingPathComponent("coremldata.bin").path
        let modelMil = url.appendingPathComponent("model.mil").path
        return fm.fileExists(atPath: metadata) && (fm.fileExists(atPath: coremlData) || fm.fileExists(atPath: modelMil))
    }

    /// Returns `true` when `pyannote_segmentation.mlmodelc` is cached locally.
    static func isSegmentationModelInstalled(at url: URL = segmentationModelDirectoryURL()) -> Bool {
        isModelInstalled(at: url)
    }

    /// Returns `true` when both WeSpeaker and Pyannote segmentation bundles are cached locally.
    static func areAllModelsInstalled(environment: [String: String] = ProcessInfo.processInfo.environment) -> Bool {
        isModelInstalled(at: modelDirectoryURL(environment: environment))
            && isSegmentationModelInstalled(at: segmentationModelDirectoryURL(environment: environment))
    }

    /// Removes the locally cached WeSpeaker CoreML bundle.
    static func deleteLocalModel(at url: URL = modelDirectoryURL()) throws {
        if FileManager.default.fileExists(atPath: url.path) {
            try FileManager.default.removeItem(at: url)
        }
    }

    /// Removes both WeSpeaker and Pyannote segmentation local bundles.
    static func deleteLocalModels(environment: [String: String] = ProcessInfo.processInfo.environment) throws {
        try deleteLocalModel(at: modelDirectoryURL(environment: environment))
        try deleteLocalModel(at: segmentationModelDirectoryURL(environment: environment))
    }

    /// Downloads `wespeaker_v2.mlmodelc` from Hugging Face into a staging directory and atomically
    /// moves it to `destinationURL`, reporting progress in `0...1`.
    static func downloadModel(
        to destinationURL: URL = modelDirectoryURL(),
        session: URLSession = .shared,
        onProgress: @escaping @Sendable (Double, String) -> Void
    ) async throws -> URL {
        try await downloadBundle(
            folderName: modelFolderName,
            label: "WeSpeaker",
            to: destinationURL,
            session: session,
            onProgress: onProgress
        )
    }

    /// Downloads `pyannote_segmentation.mlmodelc` from Hugging Face into a staging directory and
    /// atomically moves it to `destinationURL`, reporting progress in `0...1`.
    static func downloadSegmentationModel(
        to destinationURL: URL = segmentationModelDirectoryURL(),
        session: URLSession = .shared,
        onProgress: @escaping @Sendable (Double, String) -> Void
    ) async throws -> URL {
        try await downloadBundle(
            folderName: segmentationFolderName,
            label: "Pyannote Overlap",
            to: destinationURL,
            session: session,
            onProgress: onProgress
        )
    }

    /// Downloads whichever of `wespeaker_v2.mlmodelc` and `pyannote_segmentation.mlmodelc` are not
    /// yet cached locally, reporting unified progress in `0...1`.
    static func downloadAllModels(
        embedderDestination: URL = modelDirectoryURL(),
        segmentationDestination: URL = segmentationModelDirectoryURL(),
        session: URLSession = .shared,
        onProgress: @escaping @Sendable (Double, String) -> Void
    ) async throws -> (embedderURL: URL, segmentationURL: URL) {
        let needEmbedder = !isModelInstalled(at: embedderDestination)
        let needSegmentation = !isModelInstalled(at: segmentationDestination)

        if !needEmbedder && !needSegmentation {
            onProgress(1.0, "Ready")
            return (embedderDestination, segmentationDestination)
        }

        // Approximate relative download weights (~26 MB WeSpeaker vs ~5.8 MB Pyannote).
        let embedWeight = needEmbedder ? (needSegmentation ? 0.80 : 1.0) : 0.0
        let segWeight = needSegmentation ? (needEmbedder ? 0.20 : 1.0) : 0.0

        let embedURL: URL
        if needEmbedder {
            embedURL = try await downloadModel(to: embedderDestination, session: session) { frac, detail in
                onProgress(min(0.99, frac * embedWeight), detail)
            }
        } else {
            embedURL = embedderDestination
        }

        let segURL: URL
        if needSegmentation {
            segURL = try await downloadSegmentationModel(to: segmentationDestination, session: session) { frac, detail in
                onProgress(min(0.99, embedWeight + frac * segWeight), detail)
            }
        } else {
            segURL = segmentationDestination
        }

        onProgress(1.0, "Compiling for Apple Neural Engine\u{2026}")
        return (embedURL, segURL)
    }

    private static func downloadBundle(
        folderName: String,
        label: String,
        to destinationURL: URL,
        session: URLSession,
        onProgress: @escaping @Sendable (Double, String) -> Void
    ) async throws -> URL {
        if isModelInstalled(at: destinationURL) {
            onProgress(1.0, "Ready")
            return destinationURL
        }

        guard let treeURL = URL(
            string: "https://huggingface.co/api/models/\(repoID)/tree/main/\(folderName)?recursive=true"
        ) else {
            throw StoreError.invalidURL
        }

        onProgress(0.02, "Fetching \(label) manifest\u{2026}")
        let (treeData, treeResp) = try await session.data(from: treeURL)
        if let http = treeResp as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
            throw StoreError.httpStatus(http.statusCode, folderName)
        }

        let entries = try JSONDecoder().decode([HFTreeEntry].self, from: treeData)
        let files = entries.filter { $0.type == "file" && $0.path.hasPrefix("\(folderName)/") }
        guard !files.isEmpty else {
            throw StoreError.emptyModelTree(folderName)
        }

        let totalBytes = max(1, files.reduce(Int64(0)) { $0 + max($1.size ?? 0, 1) })
        let parentDir = destinationURL.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: parentDir, withIntermediateDirectories: true)

        let stagingURL = parentDir.appendingPathComponent(".\(folderName).download-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: stagingURL, withIntermediateDirectories: true)
        defer {
            try? FileManager.default.removeItem(at: stagingURL)
        }

        var downloadedBytes: Int64 = 0
        for (idx, entry) in files.enumerated() {
            try Task.checkCancellation()
            let relativePath = String(entry.path.dropFirst("\(folderName)/".count))
            let encodedPath = entry.path
                .split(separator: "/")
                .map { segment in
                    String(segment).addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? String(segment)
                }
                .joined(separator: "/")

            guard let fileURL = URL(string: "https://huggingface.co/\(repoID)/resolve/main/\(encodedPath)") else {
                throw StoreError.invalidURL
            }

            let targetFile = stagingURL.appendingPathComponent(relativePath)
            try FileManager.default.createDirectory(at: targetFile.deletingLastPathComponent(), withIntermediateDirectories: true)

            let fileLabel = targetFile.lastPathComponent
            let baseProgress = min(0.95, Double(downloadedBytes) / Double(totalBytes))
            onProgress(max(0.05, baseProgress), "\(label): \(fileLabel) (\(idx + 1)/\(files.count))\u{2026}")

            let (tempFile, resp) = try await session.download(from: fileURL)
            if let http = resp as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
                throw StoreError.httpStatus(http.statusCode, entry.path)
            }

            if FileManager.default.fileExists(atPath: targetFile.path) {
                try FileManager.default.removeItem(at: targetFile)
            }
            try FileManager.default.moveItem(at: tempFile, to: targetFile)

            downloadedBytes += max(entry.size ?? 0, 1)
            let progress = min(0.98, Double(downloadedBytes) / Double(totalBytes))
            onProgress(progress, "\(label): \(fileLabel) (\(idx + 1)/\(files.count))")
        }

        if FileManager.default.fileExists(atPath: destinationURL.path) {
            try FileManager.default.removeItem(at: destinationURL)
        }
        try FileManager.default.moveItem(at: stagingURL, to: destinationURL)
        onProgress(1.0, "\(label) downloaded")
        return destinationURL
    }
}

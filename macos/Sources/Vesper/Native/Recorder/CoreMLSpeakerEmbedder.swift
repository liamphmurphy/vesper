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

/// Lifecycle state of the on-device CoreML WeSpeaker model.
enum SpeakerModelStatus: Equatable, Sendable {
    case notDownloaded
    case downloading(progress: Double, detail: String)
    case loading
    case ready(modelName: String, embeddingDimension: Int)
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

    private static func storageSpan(of array: MLMultiArray) -> Int {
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

    private static func resolvedShape(from constraint: MLMultiArrayConstraint, fallback: [Int]) -> [Int] {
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

    private static func fillZero(_ array: MLMultiArray) {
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

    private static func writeRow(_ source: [Float], into array: MLMultiArray, batch: Int) {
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

/// Manages local caching and on-demand Hugging Face download of the compiled CoreML WeSpeaker
/// model (`wespeaker_v2.mlmodelc` from `FluidInference/speaker-diarization-coreml`).
enum CoreMLSpeakerModelStore {
    static let repoID = "FluidInference/speaker-diarization-coreml"
    static let modelFolderName = "wespeaker_v2.mlmodelc"
    static let displayName = "WeSpeaker ResNet34 (CoreML)"

    private struct HFTreeEntry: Decodable {
        let type: String
        let path: String
        let size: Int64?
    }

    enum StoreError: LocalizedError {
        case invalidURL
        case httpStatus(Int, String)
        case emptyModelTree

        var errorDescription: String? {
            switch self {
            case .invalidURL:
                return "Invalid Hugging Face model URL."
            case .httpStatus(let code, let path):
                return "Download failed (HTTP \(code)) for \(path)."
            case .emptyModelTree:
                return "No files found in \(repoID)/\(modelFolderName)."
            }
        }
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
            return url.appendingPathComponent(modelFolderName, isDirectory: true)
        }
        let appSupport = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support", isDirectory: true)
        return appSupport
            .appendingPathComponent("Vesper", isDirectory: true)
            .appendingPathComponent("Models", isDirectory: true)
            .appendingPathComponent(modelFolderName, isDirectory: true)
    }

    /// Returns `true` when a complete compiled `.mlmodelc` bundle is already cached locally.
    static func isModelInstalled(at url: URL = modelDirectoryURL()) -> Bool {
        let fm = FileManager.default
        let metadata = url.appendingPathComponent("metadata.json").path
        let coremlData = url.appendingPathComponent("coremldata.bin").path
        let modelMil = url.appendingPathComponent("model.mil").path
        return fm.fileExists(atPath: metadata) && (fm.fileExists(atPath: coremlData) || fm.fileExists(atPath: modelMil))
    }

    /// Removes the locally cached CoreML model bundle.
    static func deleteLocalModel(at url: URL = modelDirectoryURL()) throws {
        if FileManager.default.fileExists(atPath: url.path) {
            try FileManager.default.removeItem(at: url)
        }
    }

    /// Downloads `wespeaker_v2.mlmodelc` from Hugging Face into a staging directory and atomically
    /// moves it to `destinationURL`, reporting progress in `0...1`.
    static func downloadModel(
        to destinationURL: URL = modelDirectoryURL(),
        session: URLSession = .shared,
        onProgress: @escaping @Sendable (Double, String) -> Void
    ) async throws -> URL {
        if isModelInstalled(at: destinationURL) {
            onProgress(1.0, "Ready")
            return destinationURL
        }

        guard let treeURL = URL(
            string: "https://huggingface.co/api/models/\(repoID)/tree/main/\(modelFolderName)?recursive=true"
        ) else {
            throw StoreError.invalidURL
        }

        onProgress(0.02, "Fetching model manifest\u{2026}")
        let (treeData, treeResp) = try await session.data(from: treeURL)
        if let http = treeResp as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
            throw StoreError.httpStatus(http.statusCode, modelFolderName)
        }

        let entries = try JSONDecoder().decode([HFTreeEntry].self, from: treeData)
        let files = entries.filter { $0.type == "file" && $0.path.hasPrefix("\(modelFolderName)/") }
        guard !files.isEmpty else {
            throw StoreError.emptyModelTree
        }

        let totalBytes = max(1, files.reduce(Int64(0)) { $0 + max($1.size ?? 0, 1) })
        let parentDir = destinationURL.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: parentDir, withIntermediateDirectories: true)

        let stagingURL = parentDir.appendingPathComponent(".\(modelFolderName).download-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: stagingURL, withIntermediateDirectories: true)
        defer {
            try? FileManager.default.removeItem(at: stagingURL)
        }

        var downloadedBytes: Int64 = 0
        for (idx, entry) in files.enumerated() {
            try Task.checkCancellation()
            let relativePath = String(entry.path.dropFirst("\(modelFolderName)/".count))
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
            onProgress(max(0.05, baseProgress), "Downloading \(fileLabel) (\(idx + 1)/\(files.count))\u{2026}")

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
            onProgress(progress, "Downloaded \(fileLabel) (\(idx + 1)/\(files.count))")
        }

        if FileManager.default.fileExists(atPath: destinationURL.path) {
            try FileManager.default.removeItem(at: destinationURL)
        }
        try FileManager.default.moveItem(at: stagingURL, to: destinationURL)
        onProgress(1.0, "Compiling for Apple Neural Engine\u{2026}")
        return destinationURL
    }
}

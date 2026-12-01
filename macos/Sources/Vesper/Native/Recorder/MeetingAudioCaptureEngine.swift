import AVFoundation
import CoreGraphics
import CoreMedia
import Foundation
import os
import Speech
import VesperCore
#if canImport(ScreenCaptureKit)
import ScreenCaptureKit
#endif

/// Dual-channel local meeting recorder: captures microphone audio via `AVAudioEngine` (writing a
/// local `.m4a` or `.wav` recording file) and optionally captures bot-free system audio via
/// `ScreenCaptureKit` (`SCStream`), feeding both channels into on-device macOS 26
/// `SpeechAnalyzer`/`SpeechTranscriber` streams. In Call/Desktop mode, the microphone is labeled
/// `"Me"` and remote system audio is diarized (`"Speaker 1"`, `"Speaker 2"`, …). In In-Person /
/// Mic-Only mode (or fallback), the single microphone is diarized into `"Speaker 1"`, `"Speaker 2"`,
/// … so every voice in the room can be matched to saved voiceprints.
@MainActor
@Observable
final class MeetingAudioCaptureEngine {
    enum CaptureChannelSource: Sendable {
        case mic
        case remote
    }

    private struct ChannelState: Sendable {
        var systemAudioActive = false
        var micDiarizationEnabled = false
    }

    private(set) var isRecording = false
    private(set) var elapsedMs: Int64 = 0
    /// Normalized microphone input loudness in `0...1`.
    private(set) var micLevel: Float = 0
    private(set) var systemAudioEnabled = false
    private(set) var systemAudioPermissionNeeded = false
    private(set) var systemAudioError: String?
    private(set) var downloadingModel = false
    private(set) var speakerModelStatus: SpeakerModelStatus = .notDownloaded
    private(set) var diarizationSettings: SpeakerDiarizationSettings
    private(set) var diarizationTelemetry: DiarizationTelemetry = DiarizationTelemetry()
    private(set) var liveSegments: [RecordingTranscriptSegment] = []
    private(set) var partialText: String = ""
    private(set) var detectedSpeakerClusters: [String] = []
    private(set) var recordedFileURL: URL?
    private(set) var errorMessage: String?

    /// Invoked on the main actor whenever a finalized transcript segment is emitted.
    @ObservationIgnored var onFinalSegment: ((RecordingTranscriptSegment) -> Void)?
    /// Invoked on the main actor when late-finalizing remote speech retracts premature `"Me"`
    /// bleed segments that were already emitted.
    @ObservationIgnored var onRetractSegments: (([String]) -> Void)?
    /// Invoked on the main actor when newly confirmed speaker clusters retroactively relabel
    /// earlier opening segments in `liveSegments`.
    @ObservationIgnored var onRelabelSegments: (([RecordingTranscriptSegment]) -> Void)?

    @ObservationIgnored private let audioEngine = AVAudioEngine()
    @ObservationIgnored private let remoteDiarizer: OnDeviceSpeakerDiarizer
    @ObservationIgnored private let micDiarizer: OnDeviceSpeakerDiarizer
    @ObservationIgnored private let bleedSuppressor = MeetingBleedSuppressor()
    @ObservationIgnored private let channelState = OSAllocatedUnfairLock(initialState: ChannelState())
    @ObservationIgnored private var segmentSources: [String: CaptureChannelSource] = [:]
    @ObservationIgnored private var speakerModelLoadTask: Task<Void, Never>?
    @ObservationIgnored private var startedAt: Date?
    @ObservationIgnored private var startMonotonicNs: UInt64?
    @ObservationIgnored private var timerTask: Task<Void, Never>?
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var micChannel: TranscriptionChannel?
    @ObservationIgnored private var remoteChannel: TranscriptionChannel?
    @ObservationIgnored private var fileWriter: DualChannelAudioFileMixer?
    #if canImport(ScreenCaptureKit)
    @ObservationIgnored private var systemStream: SCStream?
    @ObservationIgnored private var systemStreamOutput: SystemAudioStreamOutput?
    #endif

    private struct TranscriptionChannel {
        let analyzer: SpeechAnalyzer
        let input: AsyncStream<AnalyzerInput>.Continuation
        let results: Task<Void, Never>
    }

    private static let settleLimit: Duration = .seconds(1)

    init(
        speakerExtractor: (any SpeakerEmbeddingExtractor)? = nil,
        speakerSegmenter: (any SpeakerActivitySegmenter)? = nil,
        settings: SpeakerDiarizationSettings? = nil,
        synchronousDiarization: Bool = false
    ) {
        let initialSettings = (settings ?? SpeakerDiarizationSettings.load()).clamped()
        self.diarizationSettings = initialSettings

        let notifyBox = RecorderSendableBox<(@Sendable () -> Void)?>(value: nil)
        let onChanged: @Sendable () -> Void = {
            notifyBox.value?()
        }
        let remoteRelabelBox = RecorderSendableBox<(@Sendable (Int64, Int64, String) -> Void)?>(value: nil)
        let micRelabelBox = RecorderSendableBox<(@Sendable (Int64, Int64, String) -> Void)?>(value: nil)

        self.remoteDiarizer = OnDeviceSpeakerDiarizer(
            firstSpeakerLabel: "Speaker 1",
            settings: initialSettings,
            extractor: speakerExtractor,
            segmenter: speakerSegmenter,
            synchronousInference: synchronousDiarization,
            onStateChanged: onChanged,
            onTimelineRelabeled: { fromMs, toMs, label in
                remoteRelabelBox.value?(fromMs, toMs, label)
            }
        )
        self.micDiarizer = OnDeviceSpeakerDiarizer(
            firstSpeakerLabel: "Speaker 1",
            settings: initialSettings,
            extractor: speakerExtractor,
            segmenter: speakerSegmenter,
            synchronousInference: synchronousDiarization,
            onStateChanged: onChanged,
            onTimelineRelabeled: { fromMs, toMs, label in
                micRelabelBox.value?(fromMs, toMs, label)
            }
        )
        if let speakerExtractor {
            let hasSeg = speakerSegmenter != nil
            self.speakerModelStatus = .ready(
                modelName: hasSeg ? CoreMLSpeakerModelStore.displayName : CoreMLSpeakerModelStore.embedderOnlyDisplayName,
                embeddingDimension: speakerExtractor.embeddingDimension,
                segmentationActive: hasSeg
            )
        }
        self.diarizationTelemetry = remoteDiarizer.telemetry()

        notifyBox.value = { [weak self] in
            Task { @MainActor [weak self] in
                self?.refreshDiarizerState()
            }
        }
        remoteRelabelBox.value = { [weak self] fromMs, toMs, newLabel in
            Task { @MainActor [weak self] in
                self?.relabelSegments(source: .remote, fromMs: fromMs, toMs: toMs, newLabel: newLabel)
            }
        }
        micRelabelBox.value = { [weak self] fromMs, toMs, newLabel in
            Task { @MainActor [weak self] in
                self?.relabelSegments(source: .mic, fromMs: fromMs, toMs: toMs, newLabel: newLabel)
            }
        }
    }

    /// Loads the CoreML WeSpeaker + Pyannote segmentation models from disk if cached, or downloads
    /// whichever bundle is missing from Hugging Face (`FluidInference/speaker-diarization-coreml`)
    /// when `downloadIfMissing` is true. Hot-swaps loaded models into both diarizers mid-recording.
    func prepareSpeakerModel(downloadIfMissing: Bool = true) async {
        if case .ready(_, _, let segActive) = speakerModelStatus {
            if segActive || !downloadIfMissing {
                return
            }
        }
        if let existing = speakerModelLoadTask {
            await existing.value
            return
        }

        let embedURL = CoreMLSpeakerModelStore.modelDirectoryURL()
        let segURL = CoreMLSpeakerModelStore.segmentationModelDirectoryURL()
        let embedInstalled = CoreMLSpeakerModelStore.isModelInstalled(at: embedURL)
        let segInstalled = CoreMLSpeakerModelStore.isSegmentationModelInstalled(at: segURL)

        if !embedInstalled && !downloadIfMissing {
            speakerModelStatus = .notDownloaded
            return
        }

        let task = Task { [weak self] in
            guard let self else { return }
            do {
                let targetEmbedURL: URL
                let targetSegURL: URL?

                if embedInstalled && (segInstalled || !downloadIfMissing) {
                    self.speakerModelStatus = .loading
                    targetEmbedURL = embedURL
                    targetSegURL = segInstalled ? segURL : nil
                } else {
                    self.speakerModelStatus = .downloading(progress: 0.02, detail: "Preparing CoreML models\u{2026}")
                    let (downloadedEmbed, downloadedSeg) = try await CoreMLSpeakerModelStore.downloadAllModels(
                        embedderDestination: embedURL,
                        segmentationDestination: segURL
                    ) { [weak self] progress, detail in
                        Task { @MainActor [weak self] in
                            self?.speakerModelStatus = .downloading(progress: progress, detail: detail)
                        }
                    }
                    self.speakerModelStatus = .loading
                    targetEmbedURL = downloadedEmbed
                    targetSegURL = downloadedSeg
                }

                let loaded: (CoreMLWeSpeakerEmbedder, CoreMLPyannoteSegmenter?) = try await Task.detached(priority: .userInitiated) {
                    let embedder = try CoreMLWeSpeakerEmbedder(
                        compiledModelURL: targetEmbedURL,
                        modelName: CoreMLSpeakerModelStore.embedderOnlyDisplayName
                    )
                    // Segmentation enhances crosstalk & turn-boundary accuracy; keep WeSpeaker
                    // active with subspace overlap fallback even if segmentation fails to load.
                    let segmenter: CoreMLPyannoteSegmenter?
                    if let segPath = targetSegURL, CoreMLSpeakerModelStore.isSegmentationModelInstalled(at: segPath) {
                        segmenter = try? CoreMLPyannoteSegmenter(compiledModelURL: segPath)
                    } else {
                        segmenter = nil
                    }
                    return (embedder, segmenter)
                }.value

                let (embedder, segmenter) = loaded
                self.remoteDiarizer.setExtractor(embedder)
                self.micDiarizer.setExtractor(embedder)
                self.remoteDiarizer.setSegmenter(segmenter)
                self.micDiarizer.setSegmenter(segmenter)

                let segActive = segmenter != nil
                self.speakerModelStatus = .ready(
                    modelName: segActive ? CoreMLSpeakerModelStore.displayName : embedder.modelName,
                    embeddingDimension: embedder.embeddingDimension,
                    segmentationActive: segActive
                )
                self.refreshDiarizerState()
            } catch is CancellationError {
                self.speakerModelStatus = .notDownloaded
            } catch {
                self.speakerModelStatus = .failed(error.localizedDescription)
            }
            self.speakerModelLoadTask = nil
        }

        speakerModelLoadTask = task
        await task.value
    }

    /// Deletes the locally cached CoreML WeSpeaker + Pyannote bundles and downloads fresh copies.
    func redownloadSpeakerModel() async {
        speakerModelLoadTask?.cancel()
        speakerModelLoadTask = nil
        remoteDiarizer.setExtractor(nil)
        micDiarizer.setExtractor(nil)
        remoteDiarizer.setSegmenter(nil)
        micDiarizer.setSegmenter(nil)
        try? CoreMLSpeakerModelStore.deleteLocalModels()
        speakerModelStatus = .notDownloaded
        await prepareSpeakerModel(downloadIfMissing: true)
    }

    /// Updates neural diarization parameters live and persists them to `UserDefaults`.
    func updateDiarizationSettings(_ next: SpeakerDiarizationSettings, persist: Bool = true) {
        let clamped = next.clamped()
        diarizationSettings = clamped
        if persist {
            clamped.save()
        }
        remoteDiarizer.updateSettings(clamped)
        micDiarizer.updateSettings(clamped)
        refreshDiarizerState()
    }

    /// Resets live diarization parameters back to defaults.
    func resetDiarizationSettings(persist: Bool = true) {
        updateDiarizationSettings(.default, persist: persist)
    }

    /// Clears detected speaker clusters on the fly (keeping recording active) so updated tuning
    /// settings can be evaluated immediately on fresh clusters.
    func resetSpeakerClusters() {
        remoteDiarizer.reset()
        micDiarizer.reset()
        refreshDiarizerState()
    }

    /// Starts microphone capture (and optional system-audio capture) plus on-device live
    /// transcription. Gracefully degrades to mic-only if Screen Recording permission is missing.
    @discardableResult
    func start(captureSystemAudio: Bool) async -> Bool {
        guard !isRecording else { return true }
        errorMessage = nil
        systemAudioPermissionNeeded = false
        systemAudioError = nil
        systemAudioEnabled = false
        partialText = ""
        liveSegments = []
        segmentSources = [:]
        detectedSpeakerClusters = []
        remoteDiarizer.reset()
        micDiarizer.reset()
        bleedSuppressor.reset()
        channelState.withLock { st in
            st.systemAudioActive = false
            st.micDiarizationEnabled = !captureSystemAudio
        }
        refreshDiarizerState()
        elapsedMs = 0
        recordedFileURL = nil

        // 1. Microphone permission
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized:
            break
        case .notDetermined:
            guard await AVCaptureDevice.requestAccess(for: .audio) else {
                errorMessage = "Vesper can't use the microphone. Allow it in System Settings → Privacy & Security → Microphone."
                return false
            }
        default:
            errorMessage = "Vesper can't use the microphone. Allow it in System Settings → Privacy & Security → Microphone."
            return false
        }

        // 2. Prepare on-device SpeechTranscriber model (best-effort: audio still records if unavailable)
        let speechSetup = await prepareSpeechLocale()

        // Ensure both CoreML WeSpeaker + Pyannote overlap models are loading/downloading in the
        // background so recording starts with zero delay and full neural diarization lights up.
        let fullyReady: Bool
        if case .ready(_, _, true) = speakerModelStatus {
            fullyReady = true
        } else {
            fullyReady = false
        }
        if !fullyReady && !speakerModelStatus.isBusy {
            Task { [weak self] in
                await self?.prepareSpeakerModel(downloadIfMissing: true)
            }
        }

        generation += 1
        let gen = generation
        let startTime = Date()
        let startMonotonicNs = DispatchTime.now().uptimeNanoseconds
        startedAt = startTime
        self.startMonotonicNs = startMonotonicNs

        // 3. Configure microphone AVAudioEngine + local audio file.
        //    Keep standard AUHAL input (no VoiceProcessingIO): on macOS, AUVoiceIO mutates
        //    inputNode to a multi-channel AEC layout and requires a full-duplex output graph,
        //    which breaks passive tap-only recording alongside ScreenCaptureKit. Cross-channel
        //    speaker bleed is suppressed in software by `MeetingBleedSuppressor`.
        let startedMic = await startMicPipeline(
            speechSetup: speechSetup,
            startMonotonicNs: startMonotonicNs,
            gen: gen
        )
        guard startedMic else {
            return false
        }

        isRecording = true
        startElapsedTimer(gen: gen)

        // 4. Optional bot-free system audio via ScreenCaptureKit
        if captureSystemAudio {
            await startSystemAudioCapture(locale: speechSetup, startMonotonicNs: startMonotonicNs, gen: gen)
        }

        return true
    }

    private func startMicPipeline(
        speechSetup: Locale?,
        startMonotonicNs: UInt64,
        gen: Int
    ) async -> Bool {
        let inputNode = audioEngine.inputNode
        if inputNode.isVoiceProcessingEnabled {
            try? inputNode.setVoiceProcessingEnabled(false)
        }

        let micFormat = inputNode.outputFormat(forBus: 0)
        guard micFormat.sampleRate > 0, micFormat.channelCount > 0 else {
            errorMessage = "No microphone is connected."
            return false
        }

        guard let normalizedFormat = Self.normalizedMicFormat(for: micFormat) else {
            errorMessage = "Unsupported microphone audio format."
            return false
        }

        guard let (fileURL, audioFile) = Self.createRecordingFile(matching: normalizedFormat) else {
            errorMessage = "Couldn't create local recording file."
            return false
        }

        recordedFileURL = fileURL

        // Prepare mic SpeechAnalyzer channel if speech recognition is available.
        var micFeed: AsyncStream<AnalyzerInput>.Continuation?
        var micConverter: AVAudioConverter?
        var micAnalyzerFormat: AVAudioFormat?

        if let locale = speechSetup {
            let transcriber = Self.makeTranscriber(locale)
            if let bestFormat = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber], considering: normalizedFormat) {
                let converter: AVAudioConverter? = (normalizedFormat == bestFormat) ? nil : AVAudioConverter(from: normalizedFormat, to: bestFormat)
                if normalizedFormat == bestFormat || converter != nil {
                    let analyzer = SpeechAnalyzer(modules: [transcriber])
                    let (stream, feed) = AsyncStream<AnalyzerInput>.makeStream()
                    let stateLock = channelState
                    let localMicDiarizer = micDiarizer
                    let task = makeResultsTask(
                        source: .mic,
                        analyzer: analyzer,
                        transcriber: transcriber,
                        inputStream: stream,
                        speakerProvider: { startMs, endMs in
                            Self.resolveMicSpeakerLabel(
                                channelState: stateLock,
                                micDiarizer: localMicDiarizer,
                                startMs: startMs,
                                endMs: endMs
                            )
                        },
                        gen: gen
                    )
                    micChannel = TranscriptionChannel(analyzer: analyzer, input: feed, results: task)
                    micFeed = feed
                    micConverter = converter
                    micAnalyzerFormat = bestFormat
                }
            }
        }

        let writer = DualChannelAudioFileMixer(file: audioFile, format: normalizedFormat)
        fileWriter = writer

        inputNode.removeTap(onBus: 0)
        inputNode.installTap(
            onBus: 0,
            bufferSize: 4096,
            format: micFormat,
            block: Self.makeMicTap(
                normalizedFormat: normalizedFormat,
                fileWriter: writer,
                converter: micConverter,
                to: micAnalyzerFormat,
                feed: micFeed,
                channelState: channelState,
                micDiarizer: micDiarizer,
                bleedSuppressor: bleedSuppressor,
                startMonotonicNs: startMonotonicNs,
                onClustersUpdated: { [weak self] in
                    Task { @MainActor in self?.refreshDetectedSpeakerClusters(gen: gen) }
                }
            ) { [weak self] level in
                Task { @MainActor in self?.updateMicLevel(level, gen: gen) }
            }
        )

        audioEngine.prepare()
        do {
            try audioEngine.start()
            return true
        } catch {
            inputNode.removeTap(onBus: 0)
            writer.close()
            fileWriter = nil
            cancelChannel(&micChannel)
            try? FileManager.default.removeItem(at: fileURL)
            recordedFileURL = nil
            errorMessage = "The microphone didn't start: \(error.localizedDescription)"
            return false
        }
    }

    /// Stops audio capture, flushes the local audio file, settles active speech analyzers, and
    /// returns the recorded audio file URL.
    func stop() async -> URL? {
        guard isRecording else { return recordedFileURL }
        generation += 1
        isRecording = false
        timerTask?.cancel()
        timerTask = nil
        micLevel = 0
        partialText = ""

        if let startMonotonicNs {
            elapsedMs = max(elapsedMs, Self.elapsedMs(since: startMonotonicNs))
        } else if let startedAt {
            elapsedMs = max(elapsedMs, Int64(Date().timeIntervalSince(startedAt) * 1000))
        }
        startMonotonicNs = nil

        // Stop microphone tap, reset engine graph, and explicitly close the recording file so its
        // container header (`moov` atom) is flushed before `uploadAudio` reads it.
        audioEngine.stop()
        audioEngine.inputNode.removeTap(onBus: 0)
        audioEngine.reset()
        fileWriter?.close()
        fileWriter = nil

        // Stop system audio stream if running.
        #if canImport(ScreenCaptureKit)
        if let stream = systemStream {
            systemStream = nil
            systemStreamOutput = nil
            try? await stream.stopCapture()
        }
        #endif
        systemAudioEnabled = false
        channelState.withLock { st in
            st.systemAudioActive = false
            st.micDiarizationEnabled = false
        }

        // Settle both speech channels so trailing words aren't dropped.
        let mic = micChannel
        micChannel = nil
        let remote = remoteChannel
        remoteChannel = nil

        await settleChannel(mic)
        await settleChannel(remote)
        bleedSuppressor.reset()

        return recordedFileURL
    }

    /// Uploads a local recording file to `PUT /api/v1/recordings/{id}/audio` and returns the
    /// updated `MeetingRecording`.
    func uploadAudio(fileURL: URL, recordingId: String, client: APIClient) async throws -> MeetingRecording {
        let data = try await Task.detached(priority: .userInitiated) {
            try Data(contentsOf: fileURL)
        }.value
        let mime = Self.mimeType(for: fileURL)
        let path = "/api/v1/recordings/\(APIPath.escape(recordingId))/audio"
        let responseData = try await client.request(
            "PUT",
            path,
            body: data,
            contentType: mime,
            timeout: 180
        )
        do {
            return try JSONDecoder().decode(MeetingRecording.self, from: responseData)
        } catch {
            throw APIError.decoding("\(error)")
        }
    }

    /// Returns the acoustic speaker clusters collected by the on-device diarizer during the current
    /// or most recent recording session. In In-Person / mic-only mode, includes every detected room
    /// speaker (`"Speaker 1"`, `"Speaker 2"`, …) so all participants match against saved voiceprints.
    func currentSpeakerClusters() -> [SpeakerClusterInput] {
        var result: [SpeakerClusterInput] = []
        var seen = Set<String>()

        for cluster in remoteDiarizer.clusterEmbeddings() {
            let key = cluster.clusterLabel.lowercased()
            if seen.insert(key).inserted {
                result.append(cluster)
            }
        }
        for cluster in micDiarizer.clusterEmbeddings() {
            let key = cluster.clusterLabel.lowercased()
            if seen.insert(key).inserted {
                result.append(cluster)
            }
        }
        return result
    }

    func clearError() {
        errorMessage = nil
    }

    func clearSystemAudioError() {
        systemAudioError = nil
    }

    /// Returns the speaker label currently active for the microphone channel.
    func currentMicSpeakerLabel() -> String {
        Self.resolveMicSpeakerLabel(channelState: channelState, micDiarizer: micDiarizer)
    }

    /// Processes a microphone PCM buffer through the mic diarizer when mic-only diarization is
    /// active, refreshing `detectedSpeakerClusters` as speakers (`"Speaker 1"`, `"Speaker 2"`, …)
    /// are detected.
    func processMicBuffer(_ buffer: AVAudioPCMBuffer, atMs: Int64? = nil) {
        let shouldDiarize = channelState.withLock { $0.micDiarizationEnabled }
        guard shouldDiarize else { return }
        _ = micDiarizer.processAudioBuffer(buffer, atMs: atMs)
        refreshDetectedSpeakerClusters(gen: generation)
    }

    /// Transitions capture into dual-channel mode (mic as `"Me"` + diarized remote audio with
    /// cross-channel bleed suppression).
    func activateDualChannelMode(gen: Int? = nil) {
        let targetGen = gen ?? generation
        guard targetGen == generation else { return }
        systemAudioEnabled = true
        systemAudioError = nil
        channelState.withLock { st in
            st.systemAudioActive = true
            st.micDiarizationEnabled = false
        }
        refreshDiarizerState()
    }

    /// Feeds a remote audio RMS reading into the cross-channel bleed suppressor.
    func recordRemoteAudioRMS(_ rms: Float, atMs: Int64) {
        bleedSuppressor.recordRemoteAudioRMS(rms, atMs: atMs)
    }

    /// Transitions capture into mic-only diarization mode and surfaces the reason when system
    /// audio capture cannot start or stops unexpectedly.
    func activateMicOnlyFallback(reason: String? = nil, permissionNeeded: Bool = false, gen: Int? = nil) {
        let targetGen = gen ?? generation
        guard targetGen == generation else { return }
        systemAudioEnabled = false
        if permissionNeeded {
            systemAudioPermissionNeeded = true
        }
        if let reason, !reason.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            systemAudioError = reason
        }
        channelState.withLock { st in
            st.systemAudioActive = false
            st.micDiarizationEnabled = true
        }
        refreshDetectedSpeakerClusters(gen: targetGen)
    }

    // MARK: - Speech Setup & Result Collection

    private func prepareSpeechLocale() async -> Locale? {
        guard SpeechTranscriber.isAvailable,
              let locale = await SpeechTranscriber.supportedLocale(equivalentTo: .current)
        else {
            return nil
        }
        let transcriber = Self.makeTranscriber(locale)
        do {
            if let install = try await AssetInventory.assetInstallationRequest(supporting: [transcriber]) {
                downloadingModel = true
                defer { downloadingModel = false }
                try await install.downloadAndInstall()
            }
        } catch {
            // Audio recording still succeeds even if the speech asset fails to download.
            return nil
        }
        return locale
    }

    private func makeResultsTask(
        source: CaptureChannelSource,
        analyzer: SpeechAnalyzer,
        transcriber: SpeechTranscriber,
        inputStream: AsyncStream<AnalyzerInput>,
        speakerProvider: @escaping @Sendable (Int64, Int64) -> String,
        gen: Int
    ) -> Task<Void, Never> {
        Task { [weak self] in
            var segmentStartMs: Int64?
            do {
                try await analyzer.start(inputSequence: inputStream)
                for try await result in transcriber.results {
                    let text = String(result.text.characters).trimmingCharacters(in: .whitespacesAndNewlines)
                    guard !text.isEmpty else { continue }
                    let nowMs = self?.currentElapsedMs() ?? 0
                    if segmentStartMs == nil {
                        segmentStartMs = nowMs
                    }
                    let startMs = segmentStartMs ?? nowMs
                    let endMs = max(startMs, nowMs)
                    let speaker = speakerProvider(startMs, endMs)
                    if result.isFinal {
                        segmentStartMs = nil
                        self?.ingestTranscript(
                            source: source,
                            speaker: speaker,
                            text: text,
                            isFinal: true,
                            startMs: startMs,
                            endMs: endMs,
                            gen: gen
                        )
                    } else {
                        self?.ingestTranscript(
                            source: source,
                            speaker: speaker,
                            text: text,
                            isFinal: false,
                            startMs: startMs,
                            endMs: endMs,
                            gen: gen
                        )
                    }
                }
            } catch is CancellationError {
            } catch {
                // Keep recording audio even if a speech stream terminates unexpectedly.
            }
        }
    }

    private func settleChannel(_ channel: TranscriptionChannel?) async {
        guard let channel else { return }
        channel.input.finish()
        try? await channel.analyzer.finalizeAndFinishThroughEndOfInput()
        await withTaskGroup(of: Bool.self) { group in
            group.addTask {
                await channel.results.value
                return true
            }
            group.addTask {
                try? await Task.sleep(for: Self.settleLimit)
                return false
            }
            let finished = await group.next() ?? false
            if !finished {
                channel.results.cancel()
                await channel.analyzer.cancelAndFinishNow()
            }
            group.cancelAll()
        }
    }

    private func cancelChannel(_ channel: inout TranscriptionChannel?) {
        guard let current = channel else { return }
        channel = nil
        current.input.finish()
        current.results.cancel()
        Task { await current.analyzer.cancelAndFinishNow() }
    }

    // MARK: - System Audio (ScreenCaptureKit)

    private func startSystemAudioCapture(locale: Locale?, startMonotonicNs: UInt64, gen: Int) async {
        #if canImport(ScreenCaptureKit)
        guard CGPreflightScreenCaptureAccess() else {
            activateMicOnlyFallback(
                reason: "Screen Recording permission isn't active for this build. Recording with diarized microphone only.",
                permissionNeeded: true,
                gen: gen
            )
            return
        }
        guard let locale else {
            activateMicOnlyFallback(
                reason: "On-device speech recognition isn't available for system audio. Recording with diarized microphone.",
                permissionNeeded: false,
                gen: gen
            )
            return
        }

        var pendingRemoteFeed: AsyncStream<AnalyzerInput>.Continuation?
        var pendingRemoteTask: Task<Void, Never>?
        var pendingRemoteAnalyzer: SpeechAnalyzer?

        do {
            let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false)
            guard let display = content.displays.first else {
                activateMicOnlyFallback(
                    reason: "No display available for system audio capture. Recording with diarized microphone.",
                    permissionNeeded: false,
                    gen: gen
                )
                return
            }

            let filter = SCContentFilter(display: display, excludingWindows: [])
            let config = SCStreamConfiguration()
            config.capturesAudio = true
            config.excludesCurrentProcessAudio = true
            config.sampleRate = 48_000
            config.channelCount = 2
            // Minimal 2x2 video frame at 1 fps satisfies SCStream display filter with negligible overhead.
            config.width = 2
            config.height = 2
            config.minimumFrameInterval = CMTime(value: 1, timescale: 1)

            let remoteTranscriber = Self.makeTranscriber(locale)
            let remoteNatural = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 2)
            guard let remoteFormat = await SpeechAnalyzer.bestAvailableAudioFormat(
                compatibleWith: [remoteTranscriber],
                considering: remoteNatural
            ) else {
                activateMicOnlyFallback(
                    reason: "Couldn't configure system audio transcription format. Recording with diarized microphone.",
                    permissionNeeded: false,
                    gen: gen
                )
                return
            }

            let remoteAnalyzer = SpeechAnalyzer(modules: [remoteTranscriber])
            let (remoteStream, remoteFeed) = AsyncStream<AnalyzerInput>.makeStream()
            let diarizer = remoteDiarizer
            let remoteTask = makeResultsTask(
                source: .remote,
                analyzer: remoteAnalyzer,
                transcriber: remoteTranscriber,
                inputStream: remoteStream,
                speakerProvider: { startMs, endMs in
                    diarizer.dominantSpeakerLabel(from: startMs, to: endMs)
                },
                gen: gen
            )
            pendingRemoteFeed = remoteFeed
            pendingRemoteTask = remoteTask
            pendingRemoteAnalyzer = remoteAnalyzer

            let output = SystemAudioStreamOutput(
                targetFormat: remoteFormat,
                feed: remoteFeed,
                fileWriter: fileWriter,
                diarizer: diarizer,
                bleedSuppressor: bleedSuppressor,
                startMonotonicNs: startMonotonicNs,
                onClustersUpdated: { [weak self] _ in
                    Task { @MainActor in
                        self?.refreshDetectedSpeakerClusters(gen: gen)
                    }
                },
                onError: { [weak self] error in
                    Task { @MainActor in
                        self?.handleSystemAudioStoppedWithError(error, gen: gen)
                    }
                }
            )
            let stream = SCStream(filter: filter, configuration: config, delegate: output)
            let queue = DispatchQueue(label: "vesper.recorder.system-audio", qos: .userInitiated)
            try stream.addStreamOutput(output, type: .audio, sampleHandlerQueue: queue)
            try await stream.startCapture()

            guard gen == generation, isRecording else {
                try? await stream.stopCapture()
                remoteFeed.finish()
                remoteTask.cancel()
                await remoteAnalyzer.cancelAndFinishNow()
                return
            }

            remoteChannel = TranscriptionChannel(analyzer: remoteAnalyzer, input: remoteFeed, results: remoteTask)
            systemStreamOutput = output
            systemStream = stream
            activateDualChannelMode(gen: gen)
        } catch {
            pendingRemoteFeed?.finish()
            pendingRemoteTask?.cancel()
            if let analyzer = pendingRemoteAnalyzer {
                await analyzer.cancelAndFinishNow()
            }
            let permissionDenied = Self.isScreenCapturePermissionError(error) || !CGPreflightScreenCaptureAccess()
            let reason = permissionDenied
                ? "Screen Recording permission was declined or stale (\(error.localizedDescription)). Recording with diarized microphone."
                : "System audio capture couldn't start: \(error.localizedDescription). Recording with diarized microphone."
            activateMicOnlyFallback(reason: reason, permissionNeeded: permissionDenied, gen: gen)
        }
        #else
        activateMicOnlyFallback(
            reason: "System audio capture isn't supported on this platform. Recording with diarized microphone.",
            permissionNeeded: false,
            gen: gen
        )
        #endif
    }

    func handleSystemAudioStoppedWithError(_ error: any Error, gen: Int? = nil) {
        let targetGen = gen ?? generation
        guard targetGen == generation else { return }
        #if canImport(ScreenCaptureKit)
        systemStream = nil
        systemStreamOutput = nil
        #endif
        cancelChannel(&remoteChannel)
        let permissionDenied = Self.isScreenCapturePermissionError(error) || !CGPreflightScreenCaptureAccess()
        let reason = "System audio stopped: \(error.localizedDescription). Switched to diarized microphone."
        activateMicOnlyFallback(reason: reason, permissionNeeded: permissionDenied, gen: targetGen)
    }

    private static func isScreenCapturePermissionError(_ error: any Error) -> Bool {
        #if canImport(ScreenCaptureKit)
        let nsError = error as NSError
        if nsError.domain == SCStreamErrorDomain, nsError.code == SCStreamError.userDeclined.rawValue {
            return true
        }
        #endif
        return false
    }

    // MARK: - State Updates

    private func startElapsedTimer(gen: Int) {
        timerTask?.cancel()
        timerTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(200))
                guard let self, self.generation == gen, self.isRecording else { break }
                self.elapsedMs = self.currentElapsedMs()
            }
        }
    }

    private func currentElapsedMs() -> Int64 {
        if let startMonotonicNs {
            return Self.elapsedMs(since: startMonotonicNs)
        }
        guard let startedAt else { return elapsedMs }
        return max(0, Int64(Date().timeIntervalSince(startedAt) * 1000))
    }

    private func updateMicLevel(_ level: Float, gen: Int) {
        guard gen == generation, isRecording else { return }
        micLevel = max(level, micLevel * 0.78)
    }

    private func refreshDetectedSpeakerClusters(gen: Int) {
        guard gen == generation else { return }
        refreshDiarizerState()
    }

    private func refreshDiarizerState() {
        let labels = currentSpeakerClusters().map(\.clusterLabel)
        if detectedSpeakerClusters != labels {
            detectedSpeakerClusters = labels
        }
        let isRemoteActive = channelState.withLock { $0.systemAudioActive }
        let nextTelemetry = isRemoteActive ? remoteDiarizer.telemetry() : micDiarizer.telemetry()
        if diarizationTelemetry != nextTelemetry {
            diarizationTelemetry = nextTelemetry
        }
    }

    /// Processes a remote/system audio PCM buffer through the remote diarizer and refreshes live
    /// clusters/telemetry (also used directly in unit tests).
    func processRemoteBuffer(_ buffer: AVAudioPCMBuffer, atMs: Int64? = nil) {
        _ = remoteDiarizer.processAudioBuffer(buffer, atMs: atMs)
        refreshDetectedSpeakerClusters(gen: generation)
    }

    /// Retroactively updates finalized transcript segments in `[fromMs, toMs]` on `source` when a
    /// new speaker cluster confirms after the speaker's opening sentence already finalized.
    func relabelSegments(
        source: CaptureChannelSource,
        fromMs: Int64,
        toMs: Int64,
        newLabel: String
    ) {
        let padMs: Int64 = 250
        let low = min(fromMs, toMs) - padMs
        let high = max(fromMs, toMs) + padMs
        var changed = false

        for idx in liveSegments.indices {
            let seg = liveSegments[idx]
            if let recordedSource = segmentSources[seg.id], recordedSource != source {
                continue
            }
            if source == .remote, seg.speaker.caseInsensitiveCompare("Me") == .orderedSame {
                continue
            }
            if OnDeviceSpeakerDiarizer.isOverlapLabel(seg.speaker) {
                continue
            }
            guard seg.endMs >= low && seg.startMs <= high else { continue }
            guard seg.speaker != newLabel else { continue }
            liveSegments[idx] = RecordingTranscriptSegment(
                id: seg.id,
                startMs: seg.startMs,
                endMs: seg.endMs,
                speaker: newLabel,
                text: seg.text
            )
            changed = true
        }

        if changed {
            onRelabelSegments?(liveSegments)
        }
    }

    /// Ingests a partial or finalized transcript result from either the mic or remote channel,
    /// applying cross-channel speaker-bleed suppression and premature-bleed retraction when dual
    /// channel capture is active.
    func ingestTranscript(
        source: CaptureChannelSource,
        speaker: String,
        text: String,
        isFinal: Bool,
        startMs: Int64,
        endMs: Int64,
        gen: Int? = nil
    ) {
        let targetGen = gen ?? generation
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }

        let normalizedStart = max(0, startMs)
        let normalizedEnd = max(normalizedStart, endMs)
        let isDualChannel = channelState.withLock { $0.systemAudioActive }

        if !isFinal {
            guard targetGen == generation else { return }
            if isDualChannel {
                switch source {
                case .remote:
                    bleedSuppressor.updateRemotePartial(text: trimmed, atMs: normalizedEnd)
                case .mic:
                    if bleedSuppressor.shouldSuppressMicPartial(text: trimmed, atMs: normalizedEnd) {
                        return
                    }
                }
            }
            partialText = "\(speaker): \(trimmed)"
            return
        }

        // Allow trailing finalized segments flushed by `settleChannel` right after `stop()`.
        guard targetGen == generation || !isRecording else { return }

        if isDualChannel {
            switch source {
            case .mic:
                if bleedSuppressor.shouldSuppressMicFinal(
                    text: trimmed,
                    startMs: normalizedStart,
                    endMs: normalizedEnd
                ) {
                    if partialText.hasPrefix("\(speaker): ") {
                        partialText = ""
                    }
                    return
                }
            case .remote:
                bleedSuppressor.recordRemoteFinal(
                    text: trimmed,
                    startMs: normalizedStart,
                    endMs: normalizedEnd
                )
                let retractedIDs = bleedSuppressor.retractableMicSegmentIDs(
                    forRemoteText: trimmed,
                    startMs: normalizedStart,
                    endMs: normalizedEnd,
                    in: liveSegments
                )
                if !retractedIDs.isEmpty {
                    let idSet = Set(retractedIDs)
                    liveSegments.removeAll { idSet.contains($0.id) }
                    for id in retractedIDs {
                        segmentSources.removeValue(forKey: id)
                    }
                    onRetractSegments?(retractedIDs)
                }
            }
        }

        let segment = RecordingTranscriptSegment(
            id: UUID().uuidString,
            startMs: normalizedStart,
            endMs: normalizedEnd,
            speaker: speaker,
            text: trimmed
        )
        segmentSources[segment.id] = source
        liveSegments.append(segment)
        partialText = ""
        onFinalSegment?(segment)
    }

    private static func makeTranscriber(_ locale: Locale) -> SpeechTranscriber {
        SpeechTranscriber(locale: locale, preset: .progressiveTranscription)
    }

    nonisolated static func normalizedMicFormat(for micFormat: AVAudioFormat) -> AVAudioFormat? {
        guard micFormat.sampleRate > 0, micFormat.channelCount > 0 else { return nil }
        if micFormat.channelCount <= 2,
           !micFormat.isInterleaved,
           micFormat.commonFormat == .pcmFormatFloat32
        {
            return micFormat
        }
        return AVAudioFormat(standardFormatWithSampleRate: micFormat.sampleRate, channels: 1)
    }

    nonisolated static func normalizeMicBuffer(
        _ buffer: AVAudioPCMBuffer,
        to targetFormat: AVAudioFormat
    ) -> AVAudioPCMBuffer? {
        if buffer.format == targetFormat {
            return buffer
        }
        let frameCount = buffer.frameLength
        guard frameCount > 0 else { return nil }

        if buffer.format.commonFormat == .pcmFormatFloat32,
           targetFormat.commonFormat == .pcmFormatFloat32,
           !targetFormat.isInterleaved,
           targetFormat.channelCount == 1,
           buffer.format.sampleRate == targetFormat.sampleRate,
           let src = buffer.floatChannelData,
           let out = AVAudioPCMBuffer(pcmFormat: targetFormat, frameCapacity: frameCount),
           let dst = out.floatChannelData?[0]
        {
            out.frameLength = frameCount
            let frames = Int(frameCount)
            if !buffer.format.isInterleaved {
                dst.update(from: src[0], count: frames)
            } else {
                let stride = max(1, Int(buffer.format.channelCount))
                let interleaved = src[0]
                for i in 0..<frames {
                    dst[i] = interleaved[i * stride]
                }
            }
            return out
        }

        guard let converter = AVAudioConverter(from: buffer.format, to: targetFormat) else {
            return nil
        }
        if buffer.format.channelCount > targetFormat.channelCount, targetFormat.channelCount == 1 {
            converter.channelMap = [0]
        }
        return convertBuffer(buffer, with: converter, to: targetFormat)
    }

    nonisolated static func createRecordingFile(matching format: AVAudioFormat) -> (URL, AVAudioFile)? {
        let dir = FileManager.default.temporaryDirectory
        let baseName = "vesper-recording-\(UUID().uuidString)"

        // Prefer compact AAC (.m4a) so long meetings stay well under the 256 MiB upload limit.
        let m4aURL = dir.appendingPathComponent("\(baseName).m4a")
        let aacSettings: [String: Any] = [
            AVFormatIDKey: kAudioFormatMPEG4AAC,
            AVSampleRateKey: format.sampleRate,
            AVNumberOfChannelsKey: Int(min(format.channelCount, 2)),
            AVEncoderAudioQualityKey: AVAudioQuality.high.rawValue,
            AVEncoderBitRateKey: 96_000,
        ]
        if let aacFile = try? AVAudioFile(
            forWriting: m4aURL,
            settings: aacSettings,
            commonFormat: format.commonFormat,
            interleaved: format.isInterleaved
        ) {
            return (m4aURL, aacFile)
        }

        // Fall back to standard PCM WAV if AAC encoding isn't supported for this input format.
        let wavURL = dir.appendingPathComponent("\(baseName).wav")
        if let wavFile = try? AVAudioFile(
            forWriting: wavURL,
            settings: format.settings,
            commonFormat: format.commonFormat,
            interleaved: format.isInterleaved
        ) {
            return (wavURL, wavFile)
        }
        return nil
    }

    private static func mimeType(for url: URL) -> String {
        switch url.pathExtension.lowercased() {
        case "m4a", "mp4": return "audio/mp4"
        case "wav": return "audio/wav"
        case "mp3": return "audio/mpeg"
        case "ogg": return "audio/ogg"
        case "webm": return "audio/webm"
        case "aac": return "audio/aac"
        default: return "audio/mp4"
        }
    }

    // MARK: - Off the Main Actor (Audio Thread Helpers)

    private nonisolated static func resolveMicSpeakerLabel(
        channelState: OSAllocatedUnfairLock<ChannelState>,
        micDiarizer: OnDeviceSpeakerDiarizer,
        startMs: Int64? = nil,
        endMs: Int64? = nil
    ) -> String {
        let shouldDiarize = channelState.withLock { $0.micDiarizationEnabled }
        guard shouldDiarize else { return "Me" }
        if let startMs, let endMs {
            return micDiarizer.dominantSpeakerLabel(from: startMs, to: endMs)
        }
        return micDiarizer.currentSpeakerLabel()
    }

    fileprivate nonisolated static func elapsedMs(since startMonotonicNs: UInt64) -> Int64 {
        let now = DispatchTime.now().uptimeNanoseconds
        guard now >= startMonotonicNs else { return 0 }
        return Int64((now - startMonotonicNs) / 1_000_000)
    }

    private nonisolated static func makeMicTap(
        normalizedFormat: AVAudioFormat,
        fileWriter: DualChannelAudioFileMixer,
        converter: AVAudioConverter?,
        to format: AVAudioFormat?,
        feed: AsyncStream<AnalyzerInput>.Continuation?,
        channelState: OSAllocatedUnfairLock<ChannelState>,
        micDiarizer: OnDeviceSpeakerDiarizer,
        bleedSuppressor: MeetingBleedSuppressor,
        startMonotonicNs: UInt64,
        onClustersUpdated: @escaping @Sendable () -> Void,
        level: @escaping @Sendable (Float) -> Void
    ) -> @Sendable (AVAudioPCMBuffer, AVAudioTime) -> Void {
        let conversionBox = RecorderSendableBox(value: (normalizedFormat: normalizedFormat, converter: converter, format: format))
        let lastMicClusterCount = RecorderSendableBox(value: 0)
        return { rawBuffer, _ in
            guard let buffer = normalizeMicBuffer(rawBuffer, to: conversionBox.value.normalizedFormat) else { return }
            let linearRMS = MeetingBleedSuppressor.linearRMS(buffer)
            level(rmsLoudness(linearRMS: linearRMS))
            fileWriter.writeMicBuffer(buffer)
            let mode = channelState.withLock { $0 }
            let nowMs = elapsedMs(since: startMonotonicNs)
            if mode.micDiarizationEnabled {
                _ = micDiarizer.processAudioBuffer(buffer, atMs: nowMs)
                let clusterCount = micDiarizer.detectedClusterLabels().count
                if clusterCount != lastMicClusterCount.value {
                    lastMicClusterCount.value = clusterCount
                    onClustersUpdated()
                }
            }
            guard let feed, let targetFormat = conversionBox.value.format else { return }

            if mode.systemAudioActive {
                if bleedSuppressor.shouldGateMicBuffer(rms: linearRMS, atMs: nowMs) {
                    let ratio = buffer.format.sampleRate > 0
                        ? targetFormat.sampleRate / buffer.format.sampleRate
                        : 1.0
                    let frames = max(1, AVAudioFrameCount((Double(buffer.frameLength) * ratio).rounded()))
                    if let silence = MeetingBleedSuppressor.makeSilenceBuffer(matching: targetFormat, frameLength: frames) {
                        feed.yield(AnalyzerInput(buffer: silence))
                    }
                    return
                }
            }

            guard let converted = convertBuffer(buffer, with: conversionBox.value.converter, to: targetFormat) else { return }
            feed.yield(AnalyzerInput(buffer: converted))
        }
    }

    nonisolated static func convertBuffer(
        _ buffer: AVAudioPCMBuffer,
        with converter: AVAudioConverter?,
        to format: AVAudioFormat
    ) -> AVAudioPCMBuffer? {
        guard let converter else { return buffer }
        let ratio = format.sampleRate / buffer.format.sampleRate
        let capacity = AVAudioFrameCount((Double(buffer.frameLength) * ratio).rounded(.up)) + 1
        guard let out = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: capacity) else { return nil }
        let supplied = RecorderSuppliedOnce()
        var error: NSError?
        converter.convert(to: out, error: &error) { _, status in
            if supplied.done {
                status.pointee = .noDataNow
                return nil
            }
            supplied.done = true
            status.pointee = .haveData
            return buffer
        }
        guard error == nil, out.frameLength > 0 else { return nil }
        return out
    }

    /// Maps linear RMS amplitude from roughly -50...0 dBFS into 0...1.
    private nonisolated static func rmsLoudness(linearRMS rms: Float) -> Float {
        guard rms > 0 else { return 0 }
        return min(1, max(0, (20 * log10(rms) + 50) / 50))
    }
}

// MARK: - ScreenCaptureKit System Audio Output

#if canImport(ScreenCaptureKit)
private final class SystemAudioStreamOutput: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    private let targetFormat: AVAudioFormat
    private let feed: AsyncStream<AnalyzerInput>.Continuation
    private let fileWriter: DualChannelAudioFileMixer?
    private let diarizer: OnDeviceSpeakerDiarizer
    private let bleedSuppressor: MeetingBleedSuppressor
    private let startMonotonicNs: UInt64
    private let onClustersUpdated: @Sendable ([String]) -> Void
    private let onError: @Sendable (any Error) -> Void
    private var lastClusterCount = 0
    private var converter: AVAudioConverter?
    private var lastSourceFormat: AVAudioFormat?

    init(
        targetFormat: AVAudioFormat,
        feed: AsyncStream<AnalyzerInput>.Continuation,
        fileWriter: DualChannelAudioFileMixer?,
        diarizer: OnDeviceSpeakerDiarizer,
        bleedSuppressor: MeetingBleedSuppressor,
        startMonotonicNs: UInt64,
        onClustersUpdated: @escaping @Sendable ([String]) -> Void,
        onError: @escaping @Sendable (any Error) -> Void
    ) {
        self.targetFormat = targetFormat
        self.feed = feed
        self.fileWriter = fileWriter
        self.diarizer = diarizer
        self.bleedSuppressor = bleedSuppressor
        self.startMonotonicNs = startMonotonicNs
        self.onClustersUpdated = onClustersUpdated
        self.onError = onError
        super.init()
    }

    nonisolated func stream(
        _ stream: SCStream,
        didOutputSampleBuffer sampleBuffer: CMSampleBuffer,
        of type: SCStreamOutputType
    ) {
        guard type == .audio, sampleBuffer.isValid else { return }
        guard let pcm = Self.pcmBuffer(from: sampleBuffer) else { return }

        let nowMs = MeetingAudioCaptureEngine.elapsedMs(since: startMonotonicNs)
        let rms = MeetingBleedSuppressor.linearRMS(pcm)
        bleedSuppressor.recordRemoteAudioRMS(rms, atMs: nowMs)
        fileWriter?.appendRemoteAudio(pcm)

        _ = diarizer.processAudioBuffer(pcm, atMs: nowMs)
        let labels = diarizer.detectedClusterLabels()
        if labels.count != lastClusterCount {
            lastClusterCount = labels.count
            onClustersUpdated(labels)
        }

        let activeConverter: AVAudioConverter?
        if pcm.format == targetFormat {
            activeConverter = nil
        } else {
            if lastSourceFormat != pcm.format || converter == nil {
                lastSourceFormat = pcm.format
                converter = AVAudioConverter(from: pcm.format, to: targetFormat)
            }
            activeConverter = converter
        }

        if let converted = MeetingAudioCaptureEngine.convertBuffer(pcm, with: activeConverter, to: targetFormat) {
            feed.yield(AnalyzerInput(buffer: converted))
        }
    }

    nonisolated func stream(_ stream: SCStream, didStopWithError error: any Error) {
        feed.finish()
        onError(error)
    }

    private nonisolated static func pcmBuffer(from sampleBuffer: CMSampleBuffer) -> AVAudioPCMBuffer? {
        guard let formatDesc = CMSampleBufferGetFormatDescription(sampleBuffer),
              let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(formatDesc)
        else { return nil }

        let frameCount = CMSampleBufferGetNumSamples(sampleBuffer)
        guard frameCount > 0 else { return nil }

        guard let format = AVAudioFormat(streamDescription: asbd),
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frameCount))
        else { return nil }

        buffer.frameLength = AVAudioFrameCount(frameCount)
        let status = CMSampleBufferCopyPCMDataIntoAudioBufferList(
            sampleBuffer,
            at: 0,
            frameCount: Int32(frameCount),
            into: buffer.mutableAudioBufferList
        )
        guard status == noErr else { return nil }
        return buffer
    }
}
#endif

// MARK: - Dual-Channel Audio File Mixer & Concurrency Helpers

/// Thread-safe audio file writer that mixes microphone audio and ScreenCaptureKit system audio
/// into a single local recording file (`.m4a` / `.wav`) driven by the mic tap's clock.
///
/// Remote samples are resampled to the recording file's sample rate into a bounded FIFO so even
/// recordings with a muted mic capture crisp desktop audio playback with zero clipping.
final class DualChannelAudioFileMixer: @unchecked Sendable {
    private let lock = NSLock()
    private var file: AVAudioFile?
    private let targetSampleRate: Double
    private let maxQueuedRemoteSamples: Int
    private var remoteQueue: [Float] = []
    private var remoteReadOffset: Int = 0

    init(file: AVAudioFile, format: AVAudioFormat) {
        self.file = file
        let rate = format.sampleRate > 0 ? format.sampleRate : 48_000
        self.targetSampleRate = rate
        // Keep at most ~2 seconds of queued remote audio to prevent drift or unbounded growth.
        self.maxQueuedRemoteSamples = max(16_000, Int((rate * 2.0).rounded()))
    }

    /// Queues a ScreenCaptureKit system audio buffer to be mixed into the recorded file.
    func appendRemoteAudio(_ buffer: AVAudioPCMBuffer) {
        guard let mono = SpeakerAudioPreprocessor.extractMonoSamples(from: buffer), !mono.isEmpty else {
            return
        }
        let sourceRate = buffer.format.sampleRate > 0 ? buffer.format.sampleRate : targetSampleRate
        let resampled = SpeakerAudioPreprocessor.resample(
            mono,
            fromSampleRate: sourceRate,
            toSampleRate: targetSampleRate
        )
        guard !resampled.isEmpty else { return }

        lock.lock()
        defer { lock.unlock() }
        guard file != nil else { return }
        remoteQueue.append(contentsOf: resampled)
        let unread = remoteQueue.count - remoteReadOffset
        if unread > maxQueuedRemoteSamples {
            let excess = unread - maxQueuedRemoteSamples
            remoteReadOffset += excess
        }
        compactQueueIfNeeded()
    }

    /// Mixes any queued remote samples into `micBuffer` (without mutating the caller's buffer) and
    /// writes the result to the output `AVAudioFile`.
    func writeMicBuffer(_ micBuffer: AVAudioPCMBuffer) {
        let frameCount = Int(micBuffer.frameLength)
        guard frameCount > 0 else { return }

        lock.lock()
        defer { lock.unlock() }
        guard let file else { return }

        let unread = remoteQueue.count - remoteReadOffset
        guard unread > 0 else {
            try? file.write(from: micBuffer)
            return
        }

        let takeCount = min(frameCount, unread)
        let remoteSlice = Array(remoteQueue[remoteReadOffset..<(remoteReadOffset + takeCount)])
        remoteReadOffset += takeCount
        compactQueueIfNeeded()

        guard let mixed = Self.mix(micBuffer: micBuffer, remoteMono: remoteSlice) else {
            try? file.write(from: micBuffer)
            return
        }
        try? file.write(from: mixed)
    }

    /// Pure mixing helper: sums `micBuffer` with `remoteMono` (applying soft limiting only above
    /// `0.95` full scale so loud simultaneous speech never digitally clips).
    static func mix(micBuffer: AVAudioPCMBuffer, remoteMono: [Float]) -> AVAudioPCMBuffer? {
        let frameCount = Int(micBuffer.frameLength)
        let channelCount = Int(micBuffer.format.channelCount)
        guard frameCount > 0, channelCount > 0,
              micBuffer.format.commonFormat == .pcmFormatFloat32,
              !micBuffer.format.isInterleaved,
              let srcChannels = micBuffer.floatChannelData,
              let out = AVAudioPCMBuffer(pcmFormat: micBuffer.format, frameCapacity: micBuffer.frameLength),
              let dstChannels = out.floatChannelData
        else {
            return nil
        }

        out.frameLength = micBuffer.frameLength
        let mixCount = min(frameCount, remoteMono.count)
        for ch in 0..<channelCount {
            let src = srcChannels[ch]
            let dst = dstChannels[ch]
            for i in 0..<mixCount {
                dst[i] = softLimit(src[i] + remoteMono[i])
            }
            if mixCount < frameCount {
                dst.advanced(by: mixCount).update(from: src.advanced(by: mixCount), count: frameCount - mixCount)
            }
        }
        return out
    }

    static func softLimit(_ sample: Float) -> Float {
        let absVal = abs(sample)
        if absVal <= 0.95 {
            return sample
        }
        return tanh(sample)
    }

    func close() {
        lock.lock()
        defer { lock.unlock() }
        file?.close()
        file = nil
        remoteQueue.removeAll(keepingCapacity: false)
        remoteReadOffset = 0
    }

    private func compactQueueIfNeeded() {
        if remoteReadOffset == remoteQueue.count {
            remoteQueue.removeAll(keepingCapacity: true)
            remoteReadOffset = 0
        } else if remoteReadOffset >= 32_768 && remoteReadOffset * 2 >= remoteQueue.count {
            remoteQueue.removeFirst(remoteReadOffset)
            remoteReadOffset = 0
        }
    }
}

private final class RecorderSendableBox<Value>: @unchecked Sendable {
    var value: Value
    init(value: Value) { self.value = value }
}

private final class RecorderSuppliedOnce: @unchecked Sendable {
    var done = false
}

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
/// `SpeechAnalyzer`/`SpeechTranscriber` streams. When system audio isn't active, runs on-device
/// acoustic diarization on the microphone channel (`"Me"`, `"Speaker 2"`, …) instead of stamping
/// every voice as `"Me"`.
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
    private(set) var liveSegments: [RecordingTranscriptSegment] = []
    private(set) var partialText: String = ""
    private(set) var detectedSpeakerClusters: [String] = []
    private(set) var recordedFileURL: URL?
    private(set) var errorMessage: String?

    /// Invoked on the main actor whenever a finalized transcript segment is emitted.
    @ObservationIgnored var onFinalSegment: ((RecordingTranscriptSegment) -> Void)?

    @ObservationIgnored private let audioEngine = AVAudioEngine()
    @ObservationIgnored private let remoteDiarizer = OnDeviceSpeakerDiarizer()
    @ObservationIgnored private let micDiarizer = OnDeviceSpeakerDiarizer(firstSpeakerLabel: "Me")
    @ObservationIgnored private let channelState = OSAllocatedUnfairLock(initialState: ChannelState())
    @ObservationIgnored private var startedAt: Date?
    @ObservationIgnored private var timerTask: Task<Void, Never>?
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var micChannel: TranscriptionChannel?
    @ObservationIgnored private var remoteChannel: TranscriptionChannel?
    @ObservationIgnored private var fileBox: RecorderSendableBox<AVAudioFile?>?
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
        detectedSpeakerClusters = []
        remoteDiarizer.reset()
        micDiarizer.reset()
        channelState.withLock { st in
            st.systemAudioActive = false
            st.micDiarizationEnabled = !captureSystemAudio
        }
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

        // 3. Configure microphone AVAudioEngine + local audio file
        let inputNode = audioEngine.inputNode
        let micFormat = inputNode.outputFormat(forBus: 0)
        guard micFormat.sampleRate > 0, micFormat.channelCount > 0 else {
            errorMessage = "No microphone is connected."
            return false
        }

        guard let (fileURL, audioFile) = Self.createRecordingFile(matching: micFormat) else {
            errorMessage = "Couldn't create local recording file."
            return false
        }

        generation += 1
        let gen = generation
        let startTime = Date()
        startedAt = startTime
        recordedFileURL = fileURL

        // Prepare mic SpeechAnalyzer channel if speech recognition is available.
        var micFeed: AsyncStream<AnalyzerInput>.Continuation?
        var micConverter: AVAudioConverter?
        var micAnalyzerFormat: AVAudioFormat?

        if let locale = speechSetup {
            let transcriber = Self.makeTranscriber(locale)
            if let bestFormat = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber], considering: micFormat) {
                let converter: AVAudioConverter? = (micFormat == bestFormat) ? nil : AVAudioConverter(from: micFormat, to: bestFormat)
                if micFormat == bestFormat || converter != nil {
                    let analyzer = SpeechAnalyzer(modules: [transcriber])
                    let (stream, feed) = AsyncStream<AnalyzerInput>.makeStream()
                    let stateLock = channelState
                    let localMicDiarizer = micDiarizer
                    let task = makeResultsTask(
                        analyzer: analyzer,
                        transcriber: transcriber,
                        inputStream: stream,
                        speakerProvider: {
                            Self.resolveMicSpeakerLabel(channelState: stateLock, micDiarizer: localMicDiarizer)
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

        let writableBox = RecorderSendableBox<AVAudioFile?>(value: audioFile)
        fileBox = writableBox

        inputNode.removeTap(onBus: 0)
        inputNode.installTap(
            onBus: 0,
            bufferSize: 4096,
            format: micFormat,
            block: Self.makeMicTap(
                fileBox: writableBox,
                converter: micConverter,
                to: micAnalyzerFormat,
                feed: micFeed,
                channelState: channelState,
                micDiarizer: micDiarizer,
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
        } catch {
            inputNode.removeTap(onBus: 0)
            fileBox = nil
            cancelChannel(&micChannel)
            errorMessage = "The microphone didn't start: \(error.localizedDescription)"
            return false
        }

        isRecording = true
        startElapsedTimer(gen: gen)

        // 4. Optional bot-free system audio via ScreenCaptureKit
        if captureSystemAudio {
            await startSystemAudioCapture(locale: speechSetup, gen: gen)
        }

        return true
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

        if let startedAt {
            elapsedMs = max(elapsedMs, Int64(Date().timeIntervalSince(startedAt) * 1000))
        }

        // Stop microphone tap and close the recording file.
        audioEngine.stop()
        audioEngine.inputNode.removeTap(onBus: 0)
        fileBox = nil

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
    /// or most recent recording session. In mic-only mode, excludes `"Me"` so auto-matching binds
    /// other detected voices (`"Speaker 2"`, …) without relabeling the local speaker.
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
            guard key != "me" else { continue }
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
    /// active, refreshing `detectedSpeakerClusters` when a new non-`"Me"` voice appears.
    func processMicBuffer(_ buffer: AVAudioPCMBuffer) {
        let shouldDiarize = channelState.withLock { $0.micDiarizationEnabled }
        guard shouldDiarize else { return }
        _ = micDiarizer.processAudioBuffer(buffer)
        refreshDetectedSpeakerClusters(gen: generation)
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
        analyzer: SpeechAnalyzer,
        transcriber: SpeechTranscriber,
        inputStream: AsyncStream<AnalyzerInput>,
        speakerProvider: @escaping @Sendable () -> String,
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
                    let speaker = speakerProvider()
                    if result.isFinal {
                        let startMs = segmentStartMs ?? nowMs
                        segmentStartMs = nil
                        self?.appendFinalSegment(speaker: speaker, text: text, startMs: startMs, endMs: max(startMs, nowMs), gen: gen)
                    } else {
                        self?.updatePartial(speaker: speaker, text: text, gen: gen)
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

    private func startSystemAudioCapture(locale: Locale?, gen: Int) async {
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
                analyzer: remoteAnalyzer,
                transcriber: remoteTranscriber,
                inputStream: remoteStream,
                speakerProvider: { diarizer.currentSpeakerLabel() },
                gen: gen
            )
            pendingRemoteFeed = remoteFeed
            pendingRemoteTask = remoteTask
            pendingRemoteAnalyzer = remoteAnalyzer

            let output = SystemAudioStreamOutput(
                targetFormat: remoteFormat,
                feed: remoteFeed,
                diarizer: diarizer,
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
            systemAudioEnabled = true
            systemAudioError = nil
            channelState.withLock { st in
                st.systemAudioActive = true
                st.micDiarizationEnabled = false
            }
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
        guard let startedAt else { return elapsedMs }
        return max(0, Int64(Date().timeIntervalSince(startedAt) * 1000))
    }

    private func updateMicLevel(_ level: Float, gen: Int) {
        guard gen == generation, isRecording else { return }
        micLevel = max(level, micLevel * 0.78)
    }

    private func refreshDetectedSpeakerClusters(gen: Int) {
        guard gen == generation else { return }
        let labels = currentSpeakerClusters().map(\.clusterLabel)
        if detectedSpeakerClusters != labels {
            detectedSpeakerClusters = labels
        }
    }

    private func updatePartial(speaker: String, text: String, gen: Int) {
        guard gen == generation, isRecording else { return }
        partialText = "\(speaker): \(text)"
    }

    private func appendFinalSegment(speaker: String, text: String, startMs: Int64, endMs: Int64, gen: Int) {
        guard gen == generation || !isRecording else { return }
        let segment = RecordingTranscriptSegment(
            id: UUID().uuidString,
            startMs: max(0, startMs),
            endMs: max(startMs, endMs),
            speaker: speaker,
            text: text
        )
        liveSegments.append(segment)
        partialText = ""
        onFinalSegment?(segment)
    }

    private static func makeTranscriber(_ locale: Locale) -> SpeechTranscriber {
        SpeechTranscriber(locale: locale, preset: .progressiveTranscription)
    }

    private static func createRecordingFile(matching micFormat: AVAudioFormat) -> (URL, AVAudioFile)? {
        let dir = FileManager.default.temporaryDirectory
        let baseName = "vesper-recording-\(UUID().uuidString)"

        // Prefer compact AAC (.m4a) so long meetings stay well under the 256 MiB upload limit.
        let m4aURL = dir.appendingPathComponent("\(baseName).m4a")
        let aacSettings: [String: Any] = [
            AVFormatIDKey: kAudioFormatMPEG4AAC,
            AVSampleRateKey: micFormat.sampleRate,
            AVNumberOfChannelsKey: Int(min(micFormat.channelCount, 2)),
            AVEncoderAudioQualityKey: AVAudioQuality.high.rawValue,
            AVEncoderBitRateKey: 96_000,
        ]
        if let aacFile = try? AVAudioFile(
            forWriting: m4aURL,
            settings: aacSettings,
            commonFormat: micFormat.commonFormat,
            interleaved: micFormat.isInterleaved
        ) {
            return (m4aURL, aacFile)
        }

        // Fall back to standard PCM WAV if AAC encoding isn't supported for this input format.
        let wavURL = dir.appendingPathComponent("\(baseName).wav")
        if let wavFile = try? AVAudioFile(
            forWriting: wavURL,
            settings: micFormat.settings,
            commonFormat: micFormat.commonFormat,
            interleaved: micFormat.isInterleaved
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
        micDiarizer: OnDeviceSpeakerDiarizer
    ) -> String {
        let shouldDiarize = channelState.withLock { $0.micDiarizationEnabled }
        return shouldDiarize ? micDiarizer.currentSpeakerLabel() : "Me"
    }

    private nonisolated static func makeMicTap(
        fileBox: RecorderSendableBox<AVAudioFile?>,
        converter: AVAudioConverter?,
        to format: AVAudioFormat?,
        feed: AsyncStream<AnalyzerInput>.Continuation?,
        channelState: OSAllocatedUnfairLock<ChannelState>,
        micDiarizer: OnDeviceSpeakerDiarizer,
        onClustersUpdated: @escaping @Sendable () -> Void,
        level: @escaping @Sendable (Float) -> Void
    ) -> @Sendable (AVAudioPCMBuffer, AVAudioTime) -> Void {
        let conversionBox = RecorderSendableBox(value: (converter: converter, format: format))
        let lastMicClusterCount = RecorderSendableBox(value: 0)
        return { buffer, _ in
            level(rmsLoudness(buffer))
            if let file = fileBox.value {
                try? file.write(from: buffer)
            }
            let shouldDiarize = channelState.withLock { $0.micDiarizationEnabled }
            if shouldDiarize {
                _ = micDiarizer.processAudioBuffer(buffer)
                let otherCount = micDiarizer.detectedClusterLabels().reduce(into: 0) { count, label in
                    if label.caseInsensitiveCompare("Me") != .orderedSame {
                        count += 1
                    }
                }
                if otherCount != lastMicClusterCount.value {
                    lastMicClusterCount.value = otherCount
                    onClustersUpdated()
                }
            }
            guard let feed, let targetFormat = conversionBox.value.format else { return }
            guard let converted = convertBuffer(buffer, with: conversionBox.value.converter, to: targetFormat) else { return }
            feed.yield(AnalyzerInput(buffer: converted))
        }
    }

    fileprivate nonisolated static func convertBuffer(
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

    /// RMS of the first channel mapped from roughly -50...0 dBFS into 0...1.
    private nonisolated static func rmsLoudness(_ buffer: AVAudioPCMBuffer) -> Float {
        guard let samples = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return 0 }
        let n = Int(buffer.frameLength)
        var sum: Float = 0
        for i in 0..<n {
            sum += samples[i] * samples[i]
        }
        let rms = (sum / Float(n)).squareRoot()
        guard rms > 0 else { return 0 }
        return min(1, max(0, (20 * log10(rms) + 50) / 50))
    }
}

// MARK: - ScreenCaptureKit System Audio Output

#if canImport(ScreenCaptureKit)
private final class SystemAudioStreamOutput: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    private let targetFormat: AVAudioFormat
    private let feed: AsyncStream<AnalyzerInput>.Continuation
    private let diarizer: OnDeviceSpeakerDiarizer
    private let onClustersUpdated: @Sendable ([String]) -> Void
    private let onError: @Sendable (any Error) -> Void
    private var lastClusterCount = 0
    private var converter: AVAudioConverter?
    private var lastSourceFormat: AVAudioFormat?

    init(
        targetFormat: AVAudioFormat,
        feed: AsyncStream<AnalyzerInput>.Continuation,
        diarizer: OnDeviceSpeakerDiarizer,
        onClustersUpdated: @escaping @Sendable ([String]) -> Void,
        onError: @escaping @Sendable (any Error) -> Void
    ) {
        self.targetFormat = targetFormat
        self.feed = feed
        self.diarizer = diarizer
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

        _ = diarizer.processAudioBuffer(pcm)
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

// MARK: - Concurrency Helpers

private final class RecorderSendableBox<Value>: @unchecked Sendable {
    var value: Value
    init(value: Value) { self.value = value }
}

private final class RecorderSuppliedOnce: @unchecked Sendable {
    var done = false
}

import AVFoundation
import Speech

/// The person's speech as text for Live Voice on iPhone: microphone buffers from `LiveVoiceAudio`
/// into a `SpeechAnalyzer` running Apple's on-device `SpeechTranscriber`, so speech never leaves
/// the phone. One analyzer per utterance, like the desktop's `LiveSpeechRecognizer`; unlike it,
/// this doesn't own the microphone, because on iPhone the microphone and the persona's voice share
/// one voice-processing engine for echo cancellation.
@Observable
@MainActor
final class LiveVoiceRecognizer {
    enum Problem: Equatable {
        case microphoneDenied
        case speechDenied
        case unavailable
        case failed(String)

        var message: String {
            switch self {
            case .microphoneDenied: "Vesper can't use the microphone. Allow it in Settings → Vesper."
            case .speechDenied: "Vesper can't recognize speech. Allow Speech Recognition in Settings → Vesper."
            case .unavailable: "On-device speech recognition isn't available for your language on this iPhone."
            case let .failed(reason): reason
            }
        }

        /// Whether the fix is in the app's Settings page.
        var needsSettings: Bool {
            switch self {
            case .microphoneDenied, .speechDenied: true
            case .unavailable, .failed: false
            }
        }
    }

    /// What the person has said in the current utterance so far: the transcriber's final text
    /// followed by its volatile guess at the latest words.
    private(set) var transcript = ""
    private(set) var listening = false
    /// The language's speech model is downloading (first use only).
    private(set) var downloadingModel = false
    private(set) var problem: Problem?
    /// When the transcript last changed, for end-of-utterance.
    @ObservationIgnored private(set) var lastChange = Date()
    /// Everything heard so far is final: no volatile guess is still pending.
    @ObservationIgnored private(set) var settled = true

    @ObservationIgnored private var locale: Locale?
    /// The audio format the analyzer wants; the microphone is converted to it.
    @ObservationIgnored private var analyzerFormat: AVAudioFormat?
    @ObservationIgnored private var utterance: Utterance?
    @ObservationIgnored private var router: LiveVoiceMicRouter?
    /// Bumped whenever an utterance ends so late results from it are dropped.
    @ObservationIgnored private var generation = 0

    private struct Utterance {
        let analyzer: SpeechAnalyzer
        let input: AsyncStream<AnalyzerInput>.Continuation
        /// Collects results; its value is the utterance's text once the analyzer finishes.
        let results: Task<String, Never>
    }

    /// How long `finish()` waits for the final text.
    static let settleLimit: Duration = .seconds(1)

    /// Asks for the microphone and speech recognition the first time. False (with `problem` set)
    /// when either is refused. Must succeed before the audio engine starts, or it records silence.
    func authorize() async -> Bool {
        switch AVAudioApplication.shared.recordPermission {
        case .granted: break
        case .undetermined:
            guard await AVAudioApplication.requestRecordPermission() else {
                problem = .microphoneDenied
                return false
            }
        default:
            problem = .microphoneDenied
            return false
        }
        var status = SFSpeechRecognizer.authorizationStatus()
        if status == .notDetermined {
            status = await withCheckedContinuation { cont in
                SFSpeechRecognizer.requestAuthorization { cont.resume(returning: $0) }
            }
        }
        guard status == .authorized else {
            problem = .speechDenied
            return false
        }
        return true
    }

    /// Checks the language is supported on device and downloads its model if the phone doesn't
    /// have it yet; picks the analyzer's format for `micFormat`. False (with `problem`) on failure.
    func prepare(micFormat: AVAudioFormat, router: LiveVoiceMicRouter) async -> Bool {
        self.router = router
        guard SpeechTranscriber.isAvailable, let locale = await SpeechTranscriber.supportedLocale(equivalentTo: .current) else {
            problem = .unavailable
            return false
        }
        let transcriber = Self.transcriber(locale)
        do {
            if let install = try await AssetInventory.assetInstallationRequest(supporting: [transcriber]) {
                downloadingModel = true
                defer { downloadingModel = false }
                try await install.downloadAndInstall()
            }
        } catch {
            problem = .failed("The speech model didn't download: \(error.localizedDescription)")
            return false
        }
        guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber], considering: micFormat) else {
            problem = .unavailable
            return false
        }
        self.locale = locale
        analyzerFormat = format
        return true
    }

    func clearProblem() {
        problem = nil
    }

    /// Starts a new utterance. Audio is queued from the first buffer, so nothing said while the
    /// analyzer starts is lost.
    func start() {
        guard !listening, let locale, let analyzerFormat, let router else { return }
        generation += 1
        let gen = generation
        let transcriber = Self.transcriber(locale)
        let analyzer = SpeechAnalyzer(modules: [transcriber])
        let (stream, feed) = AsyncStream<AnalyzerInput>.makeStream()
        router.set(Self.consumer(to: analyzerFormat, feed: feed))

        let results = Task { [weak self] () -> String in
            var finalized = ""
            var volatile = ""
            do {
                try await analyzer.start(inputSequence: stream)
                for try await result in transcriber.results {
                    let text = String(result.text.characters)
                    if result.isFinal {
                        finalized += text
                        volatile = ""
                    } else {
                        volatile = text
                    }
                    self?.heard(transcript: finalized + volatile, settled: volatile.isEmpty, gen: gen)
                }
            } catch is CancellationError {
            } catch {
                self?.failed(error, gen: gen)
            }
            return (finalized + volatile).trimmingCharacters(in: .whitespacesAndNewlines)
        }
        utterance = Utterance(analyzer: analyzer, input: feed, results: results)
        transcript = ""
        settled = true
        lastChange = Date()
        problem = nil
        listening = true
    }

    /// Ends the utterance and settles its text. A settled transcript is already final, so it
    /// returns at once; otherwise the analyzer finalizes its volatile tail, falling back to what
    /// was shown after `settleLimit`.
    func finish() -> Task<String, Never> {
        let shown = transcript.trimmingCharacters(in: .whitespacesAndNewlines)
        if settled && !shown.isEmpty {
            stop()
            return Task { shown }
        }
        guard let current = close() else { return Task { shown } }
        current.input.finish()
        return Task {
            try? await current.analyzer.finalizeAndFinishThroughEndOfInput()
            let settled = await withTaskGroup(of: String?.self) { group in
                group.addTask { await current.results.value }
                group.addTask {
                    try? await Task.sleep(for: Self.settleLimit)
                    return nil
                }
                let first = await group.next() ?? nil
                if first == nil {
                    current.results.cancel()
                    await current.analyzer.cancelAndFinishNow()
                }
                group.cancelAll()
                return first
            }
            return settled.flatMap { $0.isEmpty ? nil : $0 } ?? shown
        }
    }

    /// Ends the utterance and drops it.
    func stop() {
        guard let current = close() else { return }
        current.input.finish()
        current.results.cancel()
        Task { await current.analyzer.cancelAndFinishNow() }
    }

    private func close() -> Utterance? {
        guard listening, let current = utterance else { return nil }
        generation += 1
        router?.set(nil)
        utterance = nil
        listening = false
        transcript = ""
        return current
    }

    private func heard(transcript text: String, settled: Bool, gen: Int) {
        guard gen == generation else { return }
        self.settled = settled
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed != transcript else { return }
        transcript = trimmed
        lastChange = Date()
    }

    private func failed(_ error: Error, gen: Int) {
        guard gen == generation else { return }
        stop()
        problem = .failed("Speech recognition stopped: \(error.localizedDescription)")
    }

    private static func transcriber(_ locale: Locale) -> SpeechTranscriber {
        // Progressive: quick volatile results while speaking, replaced by final text.
        SpeechTranscriber(locale: locale, preset: .progressiveTranscription)
    }

    /// Converts each microphone buffer to the analyzer's format and queues it. The converter is
    /// rebuilt if the microphone's format changes mid-utterance (a headset connecting).
    private nonisolated static func consumer(
        to format: AVAudioFormat,
        feed: AsyncStream<AnalyzerInput>.Continuation
    ) -> @Sendable (AVAudioPCMBuffer) -> Void {
        let conversion = LiveVoiceResamplerCache(target: format)
        return { buffer in
            guard let converted = conversion.convert(buffer) else { return }
            feed.yield(AnalyzerInput(buffer: converted))
        }
    }
}

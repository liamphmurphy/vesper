import AVFoundation
import VesperCore

enum LiveVoiceAudioError: LocalizedError {
    case noMicrophone

    var errorDescription: String? {
        switch self {
        case .noMicrophone: "No microphone is available."
        }
    }
}

/// The audio side of Live Voice on iPhone: one `AVAudioEngine` for the whole session, with the
/// microphone and the persona's voice sharing its voice-processing I/O. Because the echo canceller
/// hears everything the persona says through the same unit, the microphone can stay open while
/// it speaks, so the person can talk over it (barge-in) without it hearing itself. (The desktop
/// closes the microphone instead and uses a separate engine per clip; a shared engine is what makes
/// full duplex possible.)
///
/// It also owns the app's audio session for the duration (`.playAndRecord` + `.voiceChat`, so
/// AirPods and other Bluetooth headsets carry both directions) and follows interruptions (calls,
/// Siri), route changes and media-server resets.
@Observable
@MainActor
final class LiveVoiceAudio {
    /// Microphone loudness, 0…1.
    private(set) var micLevel: Float = 0
    /// The persona's voice loudness as it plays, 0…1.
    private(set) var voiceLevel: Float = 0
    /// The persona's voice is audibly playing (past the jitter buffer).
    private(set) var playing = false
    /// The system took the audio session (a call, Siri, an alarm); nothing plays or records.
    private(set) var suspended = false
    /// Where the audio is going, for the route label ("iPhone Speaker", "AirPods Pro").
    private(set) var routeName = ""
    private(set) var routeIsHeadset = false

    /// The persona's voice stopped for a reason other than finishing: the session was interrupted,
    /// the headset that carried it went away, or the engine was rebuilt.
    @ObservationIgnored var onPlaybackLost: (() -> Void)?
    /// The system interruption began (`true`) or ended and may resume (`false`).
    @ObservationIgnored var onSuspendChange: ((Bool) -> Void)?

    /// Microphone buffers go to whoever is transcribing; between utterances they're dropped.
    @ObservationIgnored let mic = LiveVoiceMicRouter()

    @ObservationIgnored private var engine = AVAudioEngine()
    @ObservationIgnored private var player = AVAudioPlayerNode()
    @ObservationIgnored private var observers: [NSObjectProtocol] = []
    @ObservationIgnored private var active = false
    @ObservationIgnored private var micMuted = false
    @ObservationIgnored private var playback: Playback?
    /// Bumped whenever playback starts or stops so late callbacks from an old clip are dropped.
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var synthesizer: AVSpeechSynthesizer?
    @ObservationIgnored private var synthesisEnd: SynthesisEnd?
    @ObservationIgnored private var synthesisTask: Task<Void, Never>?

    /// Initial audio buffered before playback starts, so bursty network chunks don't stutter.
    nonisolated static let prebufferSeconds: Double = 0.12
    /// Every clip is converted to this before it's scheduled, so the player's connection never has
    /// to change while the engine runs. 24 kHz is what the voice provider streams.
    nonisolated static let playerSampleRate: Double = 24_000

    var isActive: Bool { active }

    /// The microphone's format as the engine delivers it (after voice processing).
    var micFormat: AVAudioFormat { engine.inputNode.outputFormat(forBus: 0) }

    /// One clip being played: decoded, converted and scheduled as it streams in.
    private final class Playback {
        let generation: Int
        var framer: PCMChunkFramer
        let sourceFormat: AVAudioFormat?
        let resampler: LiveVoiceResampler?
        let prebufferSamples: Int
        var scheduledSamples = 0
        var pending = 0
        var started = false
        var inputFinished = false
        let onStarted: @MainActor () -> Void
        let onEnd: @MainActor () -> Void

        init(generation: Int, sampleRate: Int, onStarted: @escaping @MainActor () -> Void, onEnd: @escaping @MainActor () -> Void) {
            self.generation = generation
            self.framer = PCMChunkFramer(sampleRate: sampleRate)
            let rate = Double(max(1, sampleRate))
            if rate == LiveVoiceAudio.playerSampleRate {
                sourceFormat = nil
                resampler = nil
            } else {
                let format = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: rate, channels: 1, interleaved: false)
                sourceFormat = format
                resampler = format.flatMap { LiveVoiceResampler(from: $0, to: LiveVoiceAudio.playerFormat) }
            }
            prebufferSamples = max(1, Int((LiveVoiceAudio.playerSampleRate * LiveVoiceAudio.prebufferSeconds).rounded()))
            self.onStarted = onStarted
            self.onEnd = onEnd
        }
    }

    nonisolated static var playerFormat: AVAudioFormat {
        // A standard mono float format at a fixed rate always exists.
        AVAudioFormat(standardFormatWithSampleRate: playerSampleRate, channels: 1)!
    }

    // MARK: - Session lifetime

    /// Takes the audio session and starts the engine. Call after microphone access is granted.
    func start() throws {
        try configureSession()
        try buildEngine()
        observeSession()
        active = true
        updateRoute()
    }

    /// Stops everything and gives the audio session back so other apps' audio resumes.
    func shutdown() {
        guard active else { return }
        active = false
        stopSpeech()
        for observer in observers { NotificationCenter.default.removeObserver(observer) }
        observers = []
        tearDownEngine()
        mic.set(nil)
        micLevel = 0
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    /// Mutes the microphone at the voice-processing unit, so nothing is captured at all.
    func setMicMuted(_ muted: Bool) {
        micMuted = muted
        engine.inputNode.isVoiceProcessingInputMuted = muted
        if muted { micLevel = 0 }
    }

    /// Reclaims the audio session after an interruption that didn't offer to resume on its own.
    func resume() {
        guard active, suspended else { return }
        do {
            try AVAudioSession.sharedInstance().setActive(true)
            if !engine.isRunning { try restartOrRebuild() }
            suspended = false
            onSuspendChange?(false)
        } catch {
            // Still held by the call or app that interrupted; stay suspended until it lets go.
        }
    }

    private func configureSession() throws {
        let session = AVAudioSession.sharedInstance()
        // Voice chat mode brings the system's echo cancellation and the headset mic; HFP lets
        // AirPods carry the microphone, A2DP keeps high-quality output on output-only headsets,
        // and without a headset the persona speaks from the loudspeaker rather than the earpiece.
        try session.setCategory(.playAndRecord, mode: .voiceChat, options: [.allowBluetoothHFP, .allowBluetoothA2DP, .defaultToSpeaker])
        try session.setActive(true)
    }

    private func buildEngine() throws {
        let engine = AVAudioEngine()
        let player = AVAudioPlayerNode()
        let input = engine.inputNode
        try input.setVoiceProcessingEnabled(true)
        input.isVoiceProcessingInputMuted = micMuted
        engine.attach(player)
        engine.connect(player, to: engine.mainMixerNode, format: Self.playerFormat)

        let micFormat = input.outputFormat(forBus: 0)
        guard micFormat.sampleRate > 0, micFormat.channelCount > 0 else { throw LiveVoiceAudioError.noMicrophone }
        input.installTap(onBus: 0, bufferSize: 2048, format: micFormat, block: Self.micTap(router: mic) { [weak self] level in
            Task { @MainActor in self?.heardMic(level) }
        })
        player.installTap(onBus: 0, bufferSize: 1024, format: Self.playerFormat, block: Self.levelTap { [weak self] level in
            Task { @MainActor in self?.heardVoice(level) }
        })
        engine.prepare()
        try engine.start()
        self.engine = engine
        self.player = player
    }

    private func tearDownEngine() {
        player.stop()
        engine.inputNode.removeTap(onBus: 0)
        player.removeTap(onBus: 0)
        engine.stop()
        // Voice processing is a property of the engine's I/O unit; turn it off so the next engine
        // (or dictation) gets the plain microphone back.
        try? engine.inputNode.setVoiceProcessingEnabled(false)
    }

    /// After an interruption the engine usually just needs starting again; if the hardware changed
    /// underneath it, start over with a fresh one.
    private func restartOrRebuild() throws {
        do {
            try engine.start()
        } catch {
            try rebuild()
        }
    }

    private func rebuild() throws {
        loseSpeech()
        tearDownEngine()
        try buildEngine()
    }

    private func observeSession() {
        let center = NotificationCenter.default
        let session = AVAudioSession.sharedInstance()
        observers.append(center.addObserver(forName: AVAudioSession.interruptionNotification, object: session, queue: .main) { [weak self] note in
            let type = (note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt).flatMap(AVAudioSession.InterruptionType.init(rawValue:))
            let options = AVAudioSession.InterruptionOptions(rawValue: note.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0)
            MainActor.assumeIsolated { self?.interrupted(type, shouldResume: options.contains(.shouldResume)) }
        })
        observers.append(center.addObserver(forName: AVAudioSession.routeChangeNotification, object: session, queue: .main) { [weak self] note in
            let reason = (note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt).flatMap(AVAudioSession.RouteChangeReason.init(rawValue:))
            MainActor.assumeIsolated { self?.routeChanged(reason) }
        })
        observers.append(center.addObserver(forName: AVAudioSession.mediaServicesWereResetNotification, object: session, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.mediaServicesReset() }
        })
        observers.append(center.addObserver(forName: .AVAudioEngineConfigurationChange, object: nil, queue: .main) { [weak self] note in
            let changed = (note.object as AnyObject?).map(ObjectIdentifier.init)
            MainActor.assumeIsolated { self?.engineConfigurationChanged(changed) }
        })
    }

    private func interrupted(_ type: AVAudioSession.InterruptionType?, shouldResume: Bool) {
        guard active, let type else { return }
        switch type {
        case .began:
            guard !suspended else { return }
            suspended = true
            micLevel = 0
            loseSpeech()
            onSuspendChange?(true)
        case .ended:
            if shouldResume { resume() }
        @unknown default:
            break
        }
    }

    private func routeChanged(_ reason: AVAudioSession.RouteChangeReason?) {
        guard active else { return }
        updateRoute()
        // A headset that went away shouldn't hand the rest of the answer to the loudspeaker.
        if reason == .oldDeviceUnavailable { loseSpeech() }
    }

    private func engineConfigurationChanged(_ changed: ObjectIdentifier?) {
        // The engine stops itself when the hardware's rate or channel count changes (a Bluetooth
        // headset switching profile); its tap was installed for the old format, so rebuild it.
        guard active, !suspended, changed == ObjectIdentifier(engine), !engine.isRunning else { return }
        try? rebuild()
    }

    private func mediaServicesReset() {
        guard active else { return }
        // Every audio object is invalid after a reset; set the session and engine up again.
        loseSpeech()
        engine = AVAudioEngine()
        player = AVAudioPlayerNode()
        try? configureSession()
        try? buildEngine()
        updateRoute()
    }

    private func updateRoute() {
        let outputs = AVAudioSession.sharedInstance().currentRoute.outputs
        let headsetPorts: Set<AVAudioSession.Port> = [.bluetoothHFP, .bluetoothA2DP, .bluetoothLE, .headphones, .carAudio, .usbAudio, .airPlay]
        routeName = outputs.first?.portName ?? ""
        routeIsHeadset = outputs.contains { headsetPorts.contains($0.portType) }
    }

    private func heardMic(_ level: Float) {
        guard !micMuted, !suspended else { return }
        // Rise at once, fall gently, so the meter doesn't flicker between syllables.
        micLevel = max(level, micLevel * 0.8)
    }

    private func heardVoice(_ level: Float) {
        guard playing else { return }
        voiceLevel = max(level, voiceLevel * 0.8)
    }

    // MARK: - The persona's voice

    /// Starts a new clip of 16-bit mono PCM at `sampleRate`, replacing any clip still playing.
    /// `onStarted` fires when it becomes audible, `onEnd` when it has finished playing (not when
    /// it's stopped).
    func beginSpeech(sampleRate: Int, onStarted: @escaping @MainActor () -> Void, onEnd: @escaping @MainActor () -> Void) {
        stopSpeech()
        generation += 1
        playback = Playback(generation: generation, sampleRate: sampleRate, onStarted: onStarted, onEnd: onEnd)
    }

    /// Feeds the clip's next raw PCM bytes. False if they couldn't be played.
    @discardableResult
    func appendSpeech(_ data: Data) -> Bool {
        guard let current = playback, !current.inputFinished else { return false }
        let samples = current.framer.decode(data)
        guard !samples.isEmpty else { return true }
        if let resampler = current.resampler, let sourceFormat = current.sourceFormat {
            guard let source = Self.buffer(samples, format: sourceFormat),
                  let converted = resampler.convert(source) else { return false }
            return schedule(converted, in: current)
        }
        guard let buffer = Self.buffer(samples, format: Self.playerFormat) else { return false }
        return schedule(buffer, in: current)
    }

    /// Marks the clip complete; a clip shorter than the jitter buffer starts now.
    func finishSpeech() {
        guard let current = playback, !current.inputFinished else { return }
        current.inputFinished = true
        if !current.started {
            if current.pending > 0, startPlayback(current) { return }
            endPlayback(current)
        } else if current.pending == 0 {
            endPlayback(current)
        }
    }

    /// Stops the clip at once (barge-in, a newer reply, teardown) without firing `onEnd`.
    func stopSpeech() {
        synthesisTask?.cancel()
        synthesisTask = nil
        synthesizer?.stopSpeaking(at: .immediate)
        synthesizer = nil
        synthesisEnd = nil
        guard playback != nil else { return }
        generation += 1
        playback = nil
        player.stop()
        playing = false
        voiceLevel = 0
    }

    /// Reads `text` with the iPhone's own voice, rendered into the same engine so the echo
    /// canceller covers it just like the persona's voice.
    func speakWithSystemVoice(_ text: String, onStarted: @escaping @MainActor () -> Void, onEnd: @escaping @MainActor () -> Void) {
        beginSpeech(sampleRate: Int(Self.playerSampleRate), onStarted: onStarted, onEnd: onEnd)
        let synthesizer = AVSpeechSynthesizer()
        self.synthesizer = synthesizer
        let utterance = AVSpeechUtterance(string: text)
        utterance.voice = AVSpeechSynthesisVoice(language: AVSpeechSynthesisVoice.currentLanguageCode())

        // The synthesizer calls back on its own queue; a stream keeps the buffers in order.
        let (rendered, feed) = AsyncStream<[Float]>.makeStream()
        let conversion = LiveVoiceResamplerCache(target: Self.playerFormat)
        // The last callback normally carries an empty buffer; the delegate's finish is the backstop
        // so the turn can never wait on a clip that silently stopped.
        let end = SynthesisEnd(feed: feed)
        synthesisEnd = end
        synthesizer.delegate = end
        synthesizer.write(utterance) { buffer in
            guard let pcm = buffer as? AVAudioPCMBuffer, pcm.frameLength > 0 else {
                feed.finish()
                return
            }
            if let samples = conversion.samples(from: pcm) { feed.yield(samples) }
        }
        synthesisTask = Task { [weak self] in
            for await samples in rendered {
                guard let self, !Task.isCancelled else { return }
                guard let buffer = Self.buffer(samples, format: Self.playerFormat), let current = self.playback else { continue }
                _ = self.schedule(buffer, in: current)
            }
            guard !Task.isCancelled else { return }
            self?.finishSpeech()
        }
    }

    private func schedule(_ buffer: AVAudioPCMBuffer, in current: Playback) -> Bool {
        guard buffer.frameLength > 0 else { return true }
        current.pending += 1
        current.scheduledSamples += Int(buffer.frameLength)
        let gen = current.generation
        player.scheduleBuffer(buffer, completionCallbackType: .dataPlayedBack) { [weak self] _ in
            Task { @MainActor in self?.bufferPlayed(gen) }
        }
        if !current.started, current.scheduledSamples >= current.prebufferSamples {
            return startPlayback(current)
        }
        return true
    }

    private func startPlayback(_ current: Playback) -> Bool {
        guard !current.started, playback === current, !suspended else { return false }
        if !engine.isRunning {
            do { try engine.start() } catch { return false }
        }
        player.play()
        current.started = true
        playing = true
        current.onStarted()
        return true
    }

    private func bufferPlayed(_ gen: Int) {
        guard let current = playback, current.generation == gen else { return }
        current.pending = max(0, current.pending - 1)
        if current.inputFinished && current.pending == 0 { endPlayback(current) }
    }

    private func endPlayback(_ current: Playback) {
        guard playback === current else { return }
        playback = nil
        generation += 1
        player.stop()
        playing = false
        voiceLevel = 0
        synthesizer = nil
        synthesisEnd = nil
        synthesisTask = nil
        current.onEnd()
    }

    /// The clip can't go on (interruption, route loss, rebuild): stop it and tell the session.
    private func loseSpeech() {
        let hadSpeech = playback != nil || synthesizer != nil
        stopSpeech()
        if hadSpeech { onPlaybackLost?() }
    }

    // MARK: - Off the main actor

    private nonisolated static func buffer(_ samples: [Float], format: AVAudioFormat) -> AVAudioPCMBuffer? {
        guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(samples.count)),
              let channel = buffer.floatChannelData?[0] else { return nil }
        buffer.frameLength = AVAudioFrameCount(samples.count)
        samples.withUnsafeBufferPointer { src in
            if let base = src.baseAddress { channel.update(from: base, count: samples.count) }
        }
        return buffer
    }

    /// The microphone tap: reports loudness and hands the buffer to the current transcription.
    /// Built off the main actor because the engine calls it on its realtime thread.
    private nonisolated static func micTap(
        router: LiveVoiceMicRouter,
        level: @escaping @Sendable (Float) -> Void
    ) -> @Sendable (AVAudioPCMBuffer, AVAudioTime) -> Void {
        { buffer, _ in
            level(loudness(buffer))
            router.deliver(buffer)
        }
    }

    private nonisolated static func levelTap(_ level: @escaping @Sendable (Float) -> Void) -> @Sendable (AVAudioPCMBuffer, AVAudioTime) -> Void {
        { buffer, _ in level(loudness(buffer)) }
    }

    /// RMS of the first channel mapped from about -50…0 dBFS to 0…1.
    nonisolated static func loudness(_ buffer: AVAudioPCMBuffer) -> Float {
        guard let samples = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return 0 }
        let n = Int(buffer.frameLength)
        var sum: Float = 0
        for i in 0..<n { sum += samples[i] * samples[i] }
        let rms = (sum / Float(n)).squareRoot()
        guard rms > 0 else { return 0 }
        return min(1, max(0, (20 * log10(rms) + 50) / 50))
    }
}

/// Hands microphone buffers from the audio thread to the transcription that's listening, if any.
final class LiveVoiceMicRouter: @unchecked Sendable {
    private let lock = NSLock()
    private var consumer: (@Sendable (AVAudioPCMBuffer) -> Void)?

    func set(_ consumer: (@Sendable (AVAudioPCMBuffer) -> Void)?) {
        lock.withLock { self.consumer = consumer }
    }

    func deliver(_ buffer: AVAudioPCMBuffer) {
        let consumer = lock.withLock { self.consumer }
        consumer?(buffer)
    }
}

/// Converts audio to one target format, carrying the converter's state across buffers so a
/// resampled stream stays continuous.
final class LiveVoiceResampler {
    private let converter: AVAudioConverter
    private let target: AVAudioFormat

    init?(from source: AVAudioFormat, to target: AVAudioFormat) {
        guard let converter = AVAudioConverter(from: source, to: target) else { return nil }
        self.converter = converter
        self.target = target
    }

    var sourceFormat: AVAudioFormat { converter.inputFormat }

    func convert(_ buffer: AVAudioPCMBuffer) -> AVAudioPCMBuffer? {
        let ratio = target.sampleRate / buffer.format.sampleRate
        let capacity = AVAudioFrameCount((Double(buffer.frameLength) * ratio).rounded(.up)) + 1
        guard let out = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: capacity) else { return nil }
        let supplied = SuppliedOnce()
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
}

/// A `LiveVoiceResampler` for a source whose format is only known when its first buffer arrives
/// (the microphone after a route change, the synthesizer's output). Used from one thread at a
/// time: the audio thread or the synthesizer's queue.
final class LiveVoiceResamplerCache: @unchecked Sendable {
    private let target: AVAudioFormat
    private var resampler: LiveVoiceResampler?

    init(target: AVAudioFormat) {
        self.target = target
    }

    func convert(_ buffer: AVAudioPCMBuffer) -> AVAudioPCMBuffer? {
        if buffer.format == target { return buffer }
        if resampler?.sourceFormat != buffer.format {
            resampler = LiveVoiceResampler(from: buffer.format, to: target)
        }
        return resampler?.convert(buffer)
    }

    /// The buffer converted to the (mono float) target, as plain samples.
    func samples(from buffer: AVAudioPCMBuffer) -> [Float]? {
        guard let converted = convert(buffer), let channel = converted.floatChannelData?[0] else { return nil }
        return Array(UnsafeBufferPointer(start: channel, count: Int(converted.frameLength)))
    }
}

/// Ends the system voice's buffer stream when the synthesizer finishes or is cancelled.
private final class SynthesisEnd: NSObject, AVSpeechSynthesizerDelegate, @unchecked Sendable {
    private let feed: AsyncStream<[Float]>.Continuation

    init(feed: AsyncStream<[Float]>.Continuation) {
        self.feed = feed
    }

    func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        feed.finish()
    }

    func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
        feed.finish()
    }
}

/// The converter asks for input until told there's none; each call has exactly one buffer.
private final class SuppliedOnce: @unchecked Sendable {
    var done = false
}

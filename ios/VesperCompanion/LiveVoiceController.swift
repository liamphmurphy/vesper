import Foundation
import VesperCore

/// Drives a Live Voice conversation on iPhone, following the desktop's `LiveVoiceSession`: listen,
/// send what the person said once they pause, wait while the persona works, speak its answer, and
/// listen again (`LiveVoiceTurn`). Unlike the desktop, the microphone stays open while the persona
/// speaks, behind the voice-processing engine's echo cancellation, so the person can talk over the
/// answer to cut it short (`LiveVoiceBargeIn`) instead of having to tap.
@Observable
@MainActor
final class LiveVoiceController {
    /// One side of the conversation, for the live transcript.
    struct Line: Identifiable, Equatable {
        enum Speaker: Equatable { case person, persona }
        let id: String
        let speaker: Speaker
        /// Markdown for the persona's replies, plain text for the person's.
        var text: String
        /// The person talked over this reply before it finished.
        var cutShort = false
    }

    let recognizer = LiveVoiceRecognizer()
    let audio = LiveVoiceAudio()
    let personaName: String

    private(set) var turn = LiveVoiceTurn()
    private(set) var lines: [Line] = []
    private(set) var micMuted = false
    /// Microphone, speech model and the chat's starting point are ready.
    private(set) var ready = false
    /// The audio engine couldn't start.
    private(set) var startError: String?
    private(set) var sendError: String?
    /// Why the iPhone's own voice is reading replies instead of the persona's.
    private(set) var voiceNotice: String?
    /// The persona's voice is loading or playing; the microphone stays closed to new turns.
    private(set) var speaking = false
    private(set) var turnRunning = false

    @ObservationIgnored private let connection: CompanionConnectionManager
    @ObservationIgnored private let chatId: String
    @ObservationIgnored private var ended = false
    @ObservationIgnored private var starting = false
    @ObservationIgnored private var loopsStarted = false
    @ObservationIgnored private var coolingDown = false
    @ObservationIgnored private var tickTask: Task<Void, Never>?
    @ObservationIgnored private var pollTask: Task<Void, Never>?
    @ObservationIgnored private var reopenTask: Task<Void, Never>?
    @ObservationIgnored private var voiceTask: Task<Void, Never>?
    @ObservationIgnored private var voiceTimeout: Task<Void, Never>?
    /// The chat's latest reply; the first one seen is history and is never spoken.
    @ObservationIgnored private var lastReplyId: String?
    @ObservationIgnored private var seenFirstList = false
    @ObservationIgnored private var speakingMessageId: String?
    /// The reply whose persona voice is streaming into the player (rather than the system voice).
    @ObservationIgnored private var streamingMessageId: String?
    /// Loudest the microphone has been since it opened over the persona's answer.
    @ObservationIgnored private var peakLevel: Float = 0
    @ObservationIgnored private var refreshing = false
    @ObservationIgnored private var refreshAgain = false
    @ObservationIgnored private var speechSession: URLSession?

    /// How long a reply waits for its voice before the iPhone's own voice reads it instead.
    static let voiceWait: Duration = .seconds(8)
    /// How often the chat is re-read while a turn is in flight, in case the event stream drops
    /// (cellular, or the screen locked).
    static let pollInterval: Duration = .milliseconds(1500)

    init(connection: CompanionConnectionManager, chatId: String, personaName: String) {
        self.connection = connection
        self.chatId = chatId
        self.personaName = personaName
    }

    /// Microphone level while the person has the floor, the persona's voice level while it speaks.
    var level: Float {
        lvDisplayLevel(
            phase: turn.phase,
            voiceLevel: audio.voiceLevel,
            micLevel: audio.micLevel,
            listening: recognizer.listening
        )
    }

    // MARK: - Lifetime

    /// Asks for access, starts the audio, and starts listening. Safe to call again to retry.
    func begin() async {
        guard !starting, !ended else { return }
        starting = true
        defer { starting = false }
        recognizer.clearProblem()
        startError = nil

        guard await recognizer.authorize(), !ended else { return }
        if !audio.isActive {
            do {
                try audio.start()
            } catch {
                startError = "The microphone didn't start: \(error.localizedDescription)"
                return
            }
            audio.onPlaybackLost = { [weak self] in self?.voiceLost() }
            audio.onSuspendChange = { [weak self] _ in self?.syncMicrophone() }
        }
        guard await recognizer.prepare(micFormat: audio.micFormat, router: audio.mic), !ended else { return }
        if !seenFirstList { await refresh() }
        guard !ended else { return }
        ready = true
        // If the persona is still answering when Live Voice opens, wait for it like any answer.
        if turnRunning, turn.phase == .listening {
            turn.send(lastReplyId: lastReplyId)
            turn.sent()
        }
        follow()
        startLoops()
    }

    /// Stops listening and speaking and gives the audio session back.
    func end() {
        guard !ended else { return }
        ended = true
        for task in [tickTask, pollTask, reopenTask] { task?.cancel() }
        tickTask = nil
        pollTask = nil
        reopenTask = nil
        recognizer.stop()
        stopVoice()
        audio.shutdown()
        speechSession?.invalidateAndCancel()
        speechSession = nil
        ready = false
    }

    func toggleMute() {
        micMuted.toggle()
        audio.setMicMuted(micMuted)
        syncMicrophone()
    }

    /// The persona's answer is cut short (the interrupt button, or the person talking over it).
    func interrupt() {
        guard turn.phase == .replying else { return }
        if let id = speakingMessageId ?? lastReplyId, let i = lines.lastIndex(where: { $0.id == id }) {
            lines[i].cutShort = true
        }
        reopenTask?.cancel()
        reopenTask = nil
        coolingDown = false
        stopVoice()
        turn.interrupt()
        // The utterance already open over the answer carries on: what the person said over it is
        // the start of what they're saying now.
        syncMicrophone()
    }

    /// Sends what's been said without waiting for the pause.
    func sendNow() {
        guard !recognizer.transcript.isEmpty else { return }
        endUtterance()
    }

    /// Picks up again after the system took the audio away without offering it back.
    func resumeAudio() {
        audio.resume()
        syncMicrophone()
    }

    // MARK: - Following the chat

    /// Re-reads the chat's state and latest messages. Overlapping calls coalesce into one more read.
    func refresh() async {
        guard !ended, let client = connection.apiClient else { return }
        if refreshing {
            refreshAgain = true
            return
        }
        refreshing = true
        defer { refreshing = false }
        repeat {
            refreshAgain = false
            async let chat = try? client.send(API.getChat(id: chatId))
            async let list = try? client.send(API.listChatMessages(id: chatId, limit: 20))
            let (session, messages) = await (chat, list)
            guard !ended else { return }
            if let session { turnRunning = session.state == .running }
            if let messages { observe(messages.messages) }
            if ready { follow() }
        } while refreshAgain && !ended
    }

    /// Takes in the latest messages: the first list is history; a newer reply is spoken.
    private func observe(_ messages: [API.ChatMessage]) {
        let last = messages.last { $0.role == .assistant }
        // Until Live Voice is ready, everything is history: there's no audio to speak it with yet.
        guard seenFirstList, ready else {
            seenFirstList = true
            lastReplyId = last?.id
            return
        }
        guard let last, last.id != lastReplyId else { return }
        lastReplyId = last.id
        lines.append(Line(id: last.id, speaker: .persona, text: last.bodyMd))
        speak(last)
    }

    private func follow() {
        let prevPhase = turn.phase
        turn.update(turnRunning: turnRunning, lastReplyId: lastReplyId, revealing: false, speaking: speaking)
        scheduleReopenIfNeeded(from: prevPhase)
        syncMicrophone()
    }

    private func startLoops() {
        guard !loopsStarted else { return }
        loopsStarted = true
        tickTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(50))
                self?.tick()
            }
        }
        pollTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: Self.pollInterval)
                guard let self, !Task.isCancelled else { return }
                let phase = self.turn.phase
                if self.turnRunning || phase == .sending || phase == .waiting {
                    await self.refresh()
                }
            }
        }
    }

    // MARK: - Listening

    private func tick() {
        guard ready, recognizer.listening else { return }
        let decision = lvTickDecision(
            phase: turn.phase,
            transcript: recognizer.transcript,
            lastChangeEpochSecs: recognizer.lastChange.timeIntervalSince1970,
            nowEpochSecs: Date().timeIntervalSince1970,
            settled: recognizer.settled,
            micLevel: audio.micLevel,
            peakLevel: peakLevel,
            allowBargeIn: true
        )
        peakLevel = decision.peakLevel
        switch decision.action {
        case .endUtterance:
            endUtterance()
        case .interrupt:
            interrupt()
        case .none:
            break
        }
    }

    /// Ends the utterance, waits for the transcriber's final text and sends it.
    private func endUtterance() {
        guard turn.phase == .listening, recognizer.listening else { return }
        sendError = nil
        reopenTask?.cancel()
        reopenTask = nil
        coolingDown = false
        turn.send(lastReplyId: lastReplyId)
        let settling = recognizer.finish()
        Task {
            let said = await settling.value
            guard !said.isEmpty, !ended else {
                turn.sendFailed()
                syncMicrophone()
                return
            }
            let lineId = UUID().uuidString
            lines.append(Line(id: lineId, speaker: .person, text: said))
            if let problem = await post(said) {
                lines.removeAll { $0.id == lineId }
                sendError = problem
                turn.sendFailed()
                syncMicrophone()
                return
            }
            turn.sent()
            // The chat may already have moved on while the send was in flight.
            follow()
            await refresh()
        }
    }

    /// Posts the utterance as a voice message (the server starts voicing the reply as it's
    /// stored). Returns what went wrong, or nil.
    private func post(_ text: String) async -> String? {
        guard let client = connection.apiClient else { return "Not connected to your Mac." }
        do {
            let posted = try await client.send(API.postChatMessage(id: chatId, body: API.NewChatMessage(body: text, voice: true)))
            turnRunning = posted.chat.state == .running
            return nil
        } catch {
            return (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func scheduleReopenIfNeeded(from prevPhase: LiveVoiceTurn.Phase) {
        let decision = lvReopenDecision(
            prevPhase: prevPhase,
            currentPhase: turn.phase,
            resumeCooldown: turn.resumeCooldown,
            speaking: speaking,
            revealing: false
        )
        switch decision.action {
        case .cancel:
            reopenTask?.cancel()
            reopenTask = nil
            coolingDown = false
        case .schedule:
            reopenTask?.cancel()
            coolingDown = true
            let delay = decision.delaySecs
            reopenTask = Task { [weak self] in
                try? await Task.sleep(for: .seconds(delay))
                guard !Task.isCancelled, let self, !self.ended else { return }
                self.coolingDown = false
                self.reopenTask = nil
                self.syncMicrophone()
            }
        case .keep:
            break
        }
    }

    /// The microphone is open while it's the person's turn, and also while the persona speaks so
    /// the person can cut in. When an answer ends on its own, the utterance opened over it is
    /// dropped and a fresh one opens after the echo cooldown, so the end of the answer can't leak
    /// into what the person says next.
    private func syncMicrophone() {
        let open = lvShouldMicBeOpen(input: LvMicInput(
            ready: ready,
            muted: micMuted,
            suspended: audio.suspended,
            hasProblem: recognizer.problem != nil,
            phase: turn.phase,
            coolingDown: coolingDown,
            speaking: speaking,
            revealing: false,
            allowBargeIn: true
        ))
        if open && !recognizer.listening {
            peakLevel = 0
            recognizer.start()
        } else if !open && recognizer.listening {
            recognizer.stop()
        }
    }

    // MARK: - Speaking

    private func speak(_ reply: API.ChatMessage) {
        stopVoice()
        guard !ended else { return }
        let id = reply.id
        let text = SystemVoiceText.plain(reply.bodyMd).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        // Speaking from the start, not from the first sound, so the microphone can't reopen for a
        // new turn while the voice loads.
        speaking = true
        speakingMessageId = id
        guard let client = connection.apiClient,
              let session = pinnedSpeechSession(),
              let request = try? LiveVoiceSpeechStream.request(client: client, chatId: chatId, messageId: id)
        else {
            speakWithSystemVoice(text, id: id)
            return
        }
        voiceTask = Task { [weak self] in
            await LiveVoiceSpeechStream.run(
                request,
                session: session,
                onStart: { [weak self] start in self?.voiceStarted(start, id: id, text: text) },
                onChunk: { [weak self] data in self?.voiceChunk(data, id: id) ?? false }
            )
            self?.voiceInputEnded(id: id)
        }
        voiceTimeout = Task { [weak self] in
            try? await Task.sleep(for: Self.voiceWait)
            guard !Task.isCancelled, let self, self.speakingMessageId == id, self.streamingMessageId != id else { return }
            self.voiceTask?.cancel()
            self.voiceTask = nil
            self.voiceNotice = "\(self.personaName)'s voice took too long to load."
            self.speakWithSystemVoice(text, id: id)
        }
    }

    private func voiceStarted(_ start: LiveVoiceSpeechStream.Start, id: String, text: String) {
        // A stream that answers after the wait ran out is too late: the system voice has the reply.
        guard speakingMessageId == id, voiceTask != nil else { return }
        voiceTimeout?.cancel()
        voiceTimeout = nil
        switch start {
        case let .audio(sampleRate):
            streamingMessageId = id
            audio.beginSpeech(
                sampleRate: sampleRate,
                onStarted: { [weak self] in
                    if self?.speakingMessageId == id { self?.voiceNotice = nil }
                },
                onEnd: { [weak self] in self?.voiceEnded(id: id) }
            )
        case let .limited(message), let .refused(message):
            voiceNotice = message
            speakWithSystemVoice(text, id: id)
        case .failed:
            voiceNotice = "\(personaName)'s voice didn't load."
            speakWithSystemVoice(text, id: id)
        }
    }

    private func voiceChunk(_ data: Data, id: String) -> Bool {
        guard speakingMessageId == id, streamingMessageId == id else { return false }
        return audio.appendSpeech(data)
    }

    private func voiceInputEnded(id: String) {
        guard speakingMessageId == id, streamingMessageId == id else { return }
        audio.finishSpeech()
    }

    private func speakWithSystemVoice(_ text: String, id: String) {
        guard speakingMessageId == id else { return }
        streamingMessageId = nil
        audio.speakWithSystemVoice(text, onStarted: {}, onEnd: { [weak self] in self?.voiceEnded(id: id) })
    }

    private func voiceEnded(id: String) {
        guard speakingMessageId == id else { return }
        voiceTimeout?.cancel()
        voiceTimeout = nil
        voiceTask = nil
        speakingMessageId = nil
        streamingMessageId = nil
        speaking = false
        follow()
    }

    /// The audio dropped the answer (an interruption, a headset unplugged): treat it like being
    /// cut short, so the person has the floor when audio comes back.
    private func voiceLost() {
        guard speakingMessageId != nil else { return }
        if turn.phase == .replying {
            interrupt()
        } else {
            stopVoice()
            follow()
        }
    }

    private func stopVoice() {
        voiceTask?.cancel()
        voiceTask = nil
        voiceTimeout?.cancel()
        voiceTimeout = nil
        audio.stopSpeech()
        speakingMessageId = nil
        streamingMessageId = nil
        speaking = false
    }

    /// One session for every reply's speech in this conversation, pinned to the paired Mac's
    /// certificate like the connection's own.
    private func pinnedSpeechSession() -> URLSession? {
        if let speechSession { return speechSession }
        guard let host = connection.pairedHost else { return nil }
        let session = CompanionTLSPinning.makePinnedSession(fingerprintSHA256: host.certSHA256, timeoutForRequest: 30, timeoutForResource: 600)
        speechSession = session
        return session
    }
}

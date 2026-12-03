import AppKit
import AVFoundation
import SwiftUI
import VesperCore

/// Tracks a chat's active work state and voice-synced reply reveal/playback for Live Voice and
/// spoken persona replies. One per chat, so the transcript row and Live Voice share the same state.
/// Each row reads only the properties it needs, so a reveal tick redraws just the revealing row.
@Observable
@MainActor
final class ChatCompanion {
    var work: CharacterState?
    private(set) var revealingId: String?
    private(set) var shown = ""
    /// The reply's voice is playing; it can outlast the text's reveal.
    private(set) var speaking = false
    /// Why replies are read by the Mac's own voice instead of the persona's: the voice provider's
    /// limit and when it lifts. Cleared once the persona's voice plays again.
    private(set) var voiceNotice: String?

    @ObservationIgnored private var fullText = ""
    @ObservationIgnored private var wordsPerSecond = 0.0
    @ObservationIgnored private var started = Date()
    @ObservationIgnored private var revealed: Set<String> = []
    @ObservationIgnored private var seenFirstList = false
    @ObservationIgnored private var timer: Timer?
    /// Held at the start while the reply's speech loads, so text and voice begin together.
    @ObservationIgnored private var waitingForVoice = false
    @ObservationIgnored private var streamingPlayer: StreamingPCMPlayer?
    @ObservationIgnored private var systemVoice: SystemVoicePlayer?
    @ObservationIgnored private var voiceTask: Task<Void, Never>?
    /// Message ID whose voice is loading or playing (may outlast or run without text reveal).
    @ObservationIgnored private var speakingMessageId: String?

    /// Live Voice is open; it speaks "Live Voice only" (`popout`) voices too.
    @ObservationIgnored var liveVoiceOpen = false

    /// How long a reveal waits for its speech before going ahead silently.
    static let voiceWait: Duration = .seconds(8)

    /// Talking starts with the first word on screen, not when the reply arrives: a spoken reply
    /// holds its text while the voice loads.
    var talking: Bool { revealingId != nil && !shown.isEmpty }

    /// Takes in the chat's messages: the first live list a chat shows is history and never replays;
    /// a reply that arrives later is spoken and revealed in sync when voice is active, unless it
    /// already streamed live into the transcript outside Live Voice.
    func observe(
        chatId: String?,
        messages: [API.ChatMessage],
        personas: [API.Persona],
        hostPersonaId: String?,
        messagesReady: Bool = true,
        alreadyStreamed: Bool = false
    ) {
        let replies = messages.filter { $0.role == .assistant }
        guard seenFirstList else {
            revealed.formUnion(replies.map(\.id))
            if messagesReady {
                seenFirstList = true
            }
            return
        }
        guard let last = replies.last else { return }
        revealed.formUnion(replies.dropLast().map(\.id))
        guard !revealed.contains(last.id), revealingId != last.id else { return }
        let author = personas.first { $0.id == (last.persona?.id ?? hostPersonaId) }
        let mode = author?.voice.mode.rawValue ?? "off"
        let speaks = !PersonaVoiceMute.isMuted && (mode == "always" || (mode == "popout" && liveVoiceOpen))
        if alreadyStreamed && !liveVoiceOpen {
            // The transcript already streamed this reply live via `chat.delta`; don't hide and
            // replay its text word-by-word, while still playing voice if enabled.
            revealed.insert(last.id)
            if speaks, let chatId {
                fullText = companionRevealText(last.bodyMd)
                stopVoice()
                speakingMessageId = last.id
                let messageId = last.id
                voiceTask = Task { [weak self] in await self?.playVoice(chatId: chatId, messageId: messageId) }
            }
            return
        }
        guard speaks, let chatId else {
            revealed.insert(last.id)
            return
        }
        fullText = companionRevealText(last.bodyMd)
        wordsPerSecond = 15
        started = Date()
        shown = ""
        revealingId = last.id
        stopVoice()
        // The voice sets the pace: hold the text until it plays, then reveal in time with it.
        if liveVoiceOpen { LiveVoiceLatencyLog.shared.markReplyObserved(messageId: last.id) }
        waitingForVoice = true
        speakingMessageId = last.id
        let messageId = last.id
        voiceTask = Task { [weak self] in await self?.playVoice(chatId: chatId, messageId: messageId) }
        timer?.invalidate()
        let t = Timer(timeInterval: 0.05, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tick() }
        }
        RunLoop.main.add(t, forMode: .common)
        timer = t
    }

    /// Shows the rest of the reply at once (a click on it, or the person sending).
    func finishReveal() {
        guard let id = revealingId else {
            if speaking || speakingMessageId != nil { stopVoice() }
            return
        }
        if shown != fullText { stopVoice() } // skipped: a voice that finished on its own just ends
        revealed.insert(id)
        revealingId = nil
        shown = ""
        timer?.invalidate()
        timer = nil
    }

    /// Called when leaving this chat so replies that finish while away are treated as history on
    /// return instead of replaying word-by-word.
    func leaveChat() {
        finishReveal()
        stopVoice()
        seenFirstList = false
    }

    /// Default spoken pace while streaming audio before total clip duration is known (~160 wpm).
    private static let streamingWordsPerSecond = 2.7

    /// Streams the whole reply's speech in one request (the server starts voicing a Live Voice
    /// reply as it's stored, so this usually joins audio already on its way) and reveals the text in
    /// time with it. When the voice provider is out of quota, the Mac's own voice reads it instead.
    private func playVoice(chatId: String, messageId: String) async {
        let outcome = await Self.speechStream("/api/v1/chats/\(chatId)/messages/\(messageId)/speech/stream", within: Self.voiceWait)
        guard speakingMessageId == messageId, !Task.isCancelled, !PersonaVoiceMute.isMuted else {
            if case let .stream(stream) = outcome { stream.cancel() }
            if revealingId == messageId { revealSilently() }
            return
        }
        switch outcome {
        case let .stream(stream):
            voiceNotice = nil
            await playStream(stream, messageId: messageId)
        case let .limited(message):
            voiceNotice = message
            speakWithSystemVoice(messageId: messageId)
        case .unavailable:
            if speakingMessageId == messageId { speakingMessageId = nil }
            revealSilently()
        }
    }

    /// Lets a reply's text reveal at its own pace without a voice.
    private func revealSilently() {
        waitingForVoice = false
        started = Date()
    }

    private func playStream(_ stream: AvatarImages.SpeechStream, messageId: String) async {
        let logVoice = liveVoiceOpen
        guard let player = StreamingPCMPlayer(
            sampleRate: stream.sampleRate,
            onStarted: { [weak self] in
                guard let self, self.speakingMessageId == messageId else { return }
                self.waitingForVoice = false
                self.started = Date()
                self.speaking = true
                self.wordsPerSecond = Self.streamingWordsPerSecond
                if logVoice { LiveVoiceLatencyLog.shared.markPlaybackStarted(part: "full", streaming: true) }
            },
            onEnd: { [weak self] in
                self?.streamingPlayer = nil
                self?.speaking = false
                if self?.speakingMessageId == messageId { self?.speakingMessageId = nil }
            }
        ) else {
            stream.cancel()
            if speakingMessageId == messageId { speakingMessageId = nil }
            revealSilently()
            return
        }
        streamingPlayer = player

        var sawFirst = false
        for await chunk in stream.chunks {
            if Task.isCancelled || PersonaVoiceMute.isMuted {
                stream.cancel()
                player.stop()
                if streamingPlayer === player { streamingPlayer = nil }
                if speakingMessageId == messageId { speakingMessageId = nil }
                return
            }
            if !sawFirst {
                sawFirst = true
                if logVoice { LiveVoiceLatencyLog.shared.markSpeechFirstAudio(part: "full", streaming: true) }
            }
            if !player.append(chunk) {
                stream.cancel()
                if streamingPlayer === player { streamingPlayer = nil }
                if speakingMessageId == messageId { speakingMessageId = nil }
                revealSilently()
                return
            }
        }
        player.finishInput()
        if !sawFirst || !player.hasStarted {
            if speakingMessageId == messageId { speakingMessageId = nil }
            revealSilently()
        }
    }

    /// Reads the reply with the Mac's default voice. It counts as speaking from the start, not from
    /// the synthesizer's first word, so Live Voice can't reopen the microphone in between and hear it;
    /// the text reveals at once at a spoken pace, so a slow voice can't hold the reply back.
    private func speakWithSystemVoice(messageId: String) {
        let text = SystemVoiceText.plain(fullText)
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            if speakingMessageId == messageId { speakingMessageId = nil }
            revealSilently()
            return
        }
        let voice = SystemVoicePlayer { [weak self] voice in
            guard let self, self.systemVoice === voice else { return }
            self.systemVoice = nil
            self.speaking = false
            if self.speakingMessageId == messageId { self.speakingMessageId = nil }
        }
        systemVoice = voice
        speaking = true
        wordsPerSecond = Self.streamingWordsPerSecond
        revealSilently()
        voice.speak(text)
    }

    private static func speechStream(_ path: String, within limit: Duration) async -> AvatarImages.SpeechStreamOutcome {
        await withTaskGroup(of: AvatarImages.SpeechStreamOutcome.self) { group in
            group.addTask { await AvatarImages.shared.speechStream(for: path) }
            group.addTask {
                try? await Task.sleep(for: limit)
                return .unavailable
            }
            let first = await group.next() ?? .unavailable
            group.cancelAll()
            return first
        }
    }

    /// Stops the reply being spoken (skipped, replaced or muted).
    func stopVoice() {
        voiceTask?.cancel()
        voiceTask = nil
        streamingPlayer?.stop()
        streamingPlayer = nil
        systemVoice?.stop()
        systemVoice = nil
        speaking = false
        speakingMessageId = nil
        waitingForVoice = false
    }

    private func tick() {
        if waitingForVoice { return }
        let words = Int(Date().timeIntervalSince(started) * wordsPerSecond)
        let next = LiveVoiceTurn.revealSlice(fullText, words: words)
        if next.done {
            shown = fullText // a natural end, so finishReveal lets the voice play out
            finishReveal()
        } else if next.text != shown {
            shown = next.text
        }
    }
}

/// Reads text aloud with the Mac's default voice (System Settings → Accessibility → Spoken
/// Content) when a persona's own voice can't speak.
@MainActor
final class SystemVoicePlayer: NSObject, AVSpeechSynthesizerDelegate {
    private let synthesizer = AVSpeechSynthesizer()
    private let onEnd: @MainActor (SystemVoicePlayer) -> Void

    /// `onEnd` runs once the text has been read or the reading stopped.
    init(onEnd: @escaping @MainActor (SystemVoicePlayer) -> Void) {
        self.onEnd = onEnd
        super.init()
        synthesizer.delegate = self
    }

    func speak(_ text: String) {
        synthesizer.speak(AVSpeechUtterance(string: text))
    }

    func stop() {
        synthesizer.stopSpeaking(at: .immediate)
    }

    nonisolated func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        Task { @MainActor in self.onEnd(self) }
    }

    nonisolated func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
        Task { @MainActor in self.onEnd(self) }
    }
}

/// One switch that silences every persona voice, remembered across launches.
@MainActor
enum PersonaVoiceMute {
    static let key = "vesper.companionMuted"
    static var isMuted: Bool { UserDefaults.standard.bool(forKey: key) }
    static func set(_ muted: Bool) {
        UserDefaults.standard.set(muted, forKey: key)
        if muted { ChatCompanions.stopAllVoices() }
    }
}

/// One `ChatCompanion` per chat for the life of the app.
@MainActor
enum ChatCompanions {
    static func stopAllVoices() {
        for c in byChat.values { c.stopVoice() }
    }

    private static var byChat: [String: ChatCompanion] = [:]
    static func companion(for chatId: String) -> ChatCompanion {
        if let hit = byChat[chatId] { return hit }
        let made = ChatCompanion()
        byChat[chatId] = made
        return made
    }
}

/// The part of a reply that reveals: its prose without context markers or the closing source
/// list, which the transcript shows as chips.
@MainActor
func companionRevealText(_ bodyMd: String) -> String {
    ChatTranscriptLogic.splitSourceList(ChatTranscriptLogic.stripContext(bodyMd).typedBody).body
}

/// Mutes every persona voice; stops one speaking now.
struct PersonaVoiceMuteButton: View {
    @Binding var muted: Bool

    var body: some View {
        Button {
            muted.toggle()
            PersonaVoiceMute.set(muted)
        } label: {
            Image(systemName: muted ? "speaker.slash.fill" : "speaker.wave.2.fill")
                .imageScale(.medium)
                .foregroundStyle(.secondary)
        }
        .buttonStyle(.plain)
        .help(muted ? "Unmute persona voices" : "Mute persona voices")
        .accessibilityLabel(muted ? "Unmute persona voices" : "Mute persona voices")
    }
}

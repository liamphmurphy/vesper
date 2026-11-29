import Foundation
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("ChatCompanion")
struct ChatCompanionTests {
    private func makePersona(
        id: String = "persona-judy",
        revealPace: API.PersonaRevealPace = .auto,
        voiceMode: API.PersonaVoiceMode = .off
    ) -> API.Persona {
        API.Persona(
            capabilities: API.PersonaCapabilities(code: true, images: false),
            chatCount: 1,
            color: "#ff55aa",
            createdAt: "2026-11-01T00:00:00Z",
            customInstructions: "",
            id: id,
            inChatList: true,
            isDefault: false,
            loopSeconds: 5,
            name: "Judy",
            repos: [],
            revealPace: revealPace,
            revision: 1,
            stateMedia: API.PersonaStateMediaSummary(
                generating: false,
                headUrl: nil,
                loops: ["idle": "/loops/idle.mp4", "talking": "/loops/talking.mp4"]
            ),
            stateMediaEnabled: true,
            tone: .playful,
            updatedAt: "2026-11-01T00:00:00Z",
            voice: API.PersonaVoice(mode: voiceMode, name: "", style: ""),
            work: .none
        )
    }

    private func makeMessage(
        id: String,
        role: API.ChatMessage.Role,
        body: String,
        seq: Int,
        runId: String? = "run-1",
        personaId: String? = "persona-judy"
    ) -> API.ChatMessage {
        let personaSummary: API.PersonaSummary? = role == .assistant
            ? personaId.map { API.PersonaSummary(color: "#ff55aa", id: $0, name: "Judy") }
            : nil
        return API.ChatMessage(
            bodyMd: body,
            createdAt: String(format: "2026-11-29T00:%02d:00Z", seq),
            id: id,
            persona: personaSummary,
            role: role,
            runId: runId,
            seq: seq
        )
    }

    @Test("does not replay historical reply while messages are loading or cached even when personas are ready")
    func doesNotReplayHistoryWhileMessagesNotReady() {
        let companion = ChatCompanion()
        let persona = makePersona()
        let u1 = makeMessage(id: "u1", role: .user, body: "Hey", seq: 1)
        let a1 = makeMessage(id: "a1", role: .assistant, body: "Already finished long ago.", seq: 2)
        let u2 = makeMessage(id: "u2", role: .user, body: "Follow up", seq: 3)
        let a2 = makeMessage(id: "a2", role: .assistant, body: "Finished while away.", seq: 4)

        // Initial render before messages load (empty) and with stale cached list while fetching.
        companion.observe(chatId: "chat-1", messages: [], personas: [persona], hostPersonaId: persona.id, messagesReady: false, reduceMotion: false)
        companion.observe(chatId: "chat-1", messages: [u1, a1], personas: [persona], hostPersonaId: persona.id, messagesReady: false, reduceMotion: false)
        // Live message list lands with newer reply a2.
        companion.observe(chatId: "chat-1", messages: [u1, a1, u2, a2], personas: [persona], hostPersonaId: persona.id, messagesReady: true, reduceMotion: false)

        #expect(companion.revealingId == nil, "Historical reply should not replay word-by-word on initial chat load")
        companion.finishReveal()
    }

    @Test("does not replay a reply that already streamed live into the transcript")
    func doesNotReplayAlreadyStreamedReply() {
        let companion = ChatCompanion()
        let persona = makePersona()
        let u1 = makeMessage(id: "u1", role: .user, body: "Status?", seq: 1)
        let a1 = makeMessage(id: "a1", role: .assistant, body: "Initial reply.", seq: 2)
        let u2 = makeMessage(id: "u2", role: .user, body: "Run checks.", seq: 3)
        let a2 = makeMessage(id: "a2", role: .assistant, body: "All tests pass and the diff is clean.", seq: 4)

        companion.observe(chatId: "chat-1", messages: [u1, a1], personas: [persona], hostPersonaId: persona.id, messagesReady: true, reduceMotion: false)
        companion.work = .coding
        companion.observe(
            chatId: "chat-1",
            messages: [u1, a1, u2, a2],
            personas: [persona],
            hostPersonaId: persona.id,
            messagesReady: true,
            alreadyStreamed: true,
            reduceMotion: false
        )

        #expect(companion.revealingId == nil, "Already-streamed reply must not clear and replay word-by-word")
        #expect(companion.complete, "Complete beat should still trigger after a working turn finishes")
        companion.finishReveal()
    }

    @Test("does not replay a reply that finished while the user switched away from the chat")
    func doesNotReplayReplyFinishedWhileAway() {
        let companion = ChatCompanion()
        let persona = makePersona()
        let u1 = makeMessage(id: "u1", role: .user, body: "Start work", seq: 1)
        let a1 = makeMessage(id: "a1", role: .assistant, body: "Done while you were in another chat.", seq: 2)

        // User watches the chat while running, then switches away.
        companion.observe(chatId: "chat-1", messages: [u1], personas: [persona], hostPersonaId: persona.id, messagesReady: true, reduceMotion: false)
        companion.leaveChat()

        // User switches back: stale cached list first, then live list containing a1.
        companion.observe(chatId: "chat-1", messages: [u1], personas: [persona], hostPersonaId: persona.id, messagesReady: false, reduceMotion: false)
        companion.observe(chatId: "chat-1", messages: [u1, a1], personas: [persona], hostPersonaId: persona.id, messagesReady: true, reduceMotion: false)

        #expect(companion.revealingId == nil, "Reply that completed while away should land as history, not replay")
        companion.finishReveal()
    }

    @Test("still reveals an unstreamed reply arriving while open and replies in Live Voice")
    func stillRevealsUnstreamedReplyAndLiveVoice() {
        let companion = ChatCompanion()
        let persona = makePersona()
        let u1 = makeMessage(id: "u1", role: .user, body: "Hey", seq: 1)
        let a1 = makeMessage(id: "a1", role: .assistant, body: "Opening reply.", seq: 2)
        let u2 = makeMessage(id: "u2", role: .user, body: "Next?", seq: 3)
        let a2 = makeMessage(id: "a2", role: .assistant, body: "Unstreamed reply that should reveal normally.", seq: 4)
        let u3 = makeMessage(id: "u3", role: .user, body: "Voice?", seq: 5)
        let a3 = makeMessage(id: "a3", role: .assistant, body: "Live Voice reply should always reveal in sync.", seq: 6)

        companion.observe(chatId: "chat-1", messages: [u1, a1], personas: [persona], hostPersonaId: persona.id, messagesReady: true, reduceMotion: false)
        companion.observe(
            chatId: "chat-1",
            messages: [u1, a1, u2, a2],
            personas: [persona],
            hostPersonaId: persona.id,
            messagesReady: true,
            alreadyStreamed: false,
            reduceMotion: false
        )
        #expect(companion.revealingId == "a2")
        companion.finishReveal()

        companion.liveVoiceOpen = true
        companion.observe(
            chatId: "chat-1",
            messages: [u1, a1, u2, a2, u3, a3],
            personas: [persona],
            hostPersonaId: persona.id,
            messagesReady: true,
            alreadyStreamed: true,
            reduceMotion: false
        )
        #expect(companion.revealingId == "a3")
        companion.finishReveal()
    }
}

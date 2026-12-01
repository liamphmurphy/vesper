import XCTest
@testable import VesperCore

final class CompanionChatActionsLogicTests: XCTestCase {
    private func makeMessage(_ id: String, seq: Int, role: API.ChatMessage.Role, body: String = "hi") -> API.ChatMessage {
        API.ChatMessage(bodyMd: body, createdAt: "2026-12-01T00:00:0\(seq)Z", id: id, role: role, seq: seq)
    }

    private func makeSession(
        id: String,
        repoUrl: String? = nil,
        persona: API.PersonaSummary? = API.PersonaSummary(color: "#6366f1", id: "p1", name: "Judy"),
        participants: [API.PersonaSummary]? = nil,
        speaker: API.PersonaSummary? = nil
    ) -> API.ChatSession {
        API.ChatSession(
            agent: API.AgentRef(colorIndex: 0, handle: "judy", id: "a1", name: "Judy Agent"),
            archived: false,
            createdAt: "2026-12-01T00:00:00Z",
            harness: .claudeCode,
            id: id,
            messageCount: 1,
            model: "claude-opus",
            participants: participants,
            persona: persona,
            repoUrl: repoUrl,
            revision: 1,
            speaker: speaker,
            state: .idle,
            title: "Chat \(id)",
            unread: 0,
            updatedAt: "2026-12-01T00:00:00Z"
        )
    }

    private func makeAside(id: String, anchor: String?, secondOpinion: Bool? = nil) -> API.ChatSession {
        var aside = makeSession(id: id)
        aside.anchorMessageId = anchor
        aside.secondOpinion = secondOpinion
        return aside
    }

    func testPinsRoundTripAndPartitionKeepsServerOrder() {
        let pins = CompanionChatActionsLogic.decodePins(CompanionChatActionsLogic.encodePins(["c3", "c1"]))
        XCTAssertEqual(pins, ["c1", "c3"])
        XCTAssertEqual(CompanionChatActionsLogic.decodePins(""), [])

        let chats = ["c1", "c2", "c3", "c4"].map { makeSession(id: $0) }
        let split = CompanionChatActionsLogic.partitionPinned(chats, pins: pins)
        XCTAssertEqual(split.pinned.map(\.id), ["c1", "c3"])
        XCTAssertEqual(split.others.map(\.id), ["c2", "c4"])
    }

    func testRenamedTitleRejectsBlankAndUnchanged() {
        XCTAssertNil(CompanionChatActionsLogic.renamedTitle(draft: "   ", current: "Old"))
        XCTAssertNil(CompanionChatActionsLogic.renamedTitle(draft: " Old ", current: "Old"))
        XCTAssertEqual(CompanionChatActionsLogic.renamedTitle(draft: " New title ", current: "Old"), "New title")
    }

    func testOnlyTheLastUserMessageIsEditableWhileIdle() {
        let messages = [
            makeMessage("u1", seq: 1, role: .user),
            makeMessage("a1", seq: 2, role: .assistant),
            makeMessage("u2", seq: 3, role: .user),
            makeMessage("a2", seq: 4, role: .assistant),
        ]
        XCTAssertEqual(CompanionChatActionsLogic.editableMessageId(messages: messages, isRunning: false, archived: false), "u2")
        XCTAssertNil(CompanionChatActionsLogic.editableMessageId(messages: messages, isRunning: true, archived: false))
        XCTAssertNil(CompanionChatActionsLogic.editableMessageId(messages: messages, isRunning: false, archived: true))

        XCTAssertNil(CompanionChatActionsLogic.editedBody(draft: " hi ", original: "hi"))
        XCTAssertEqual(CompanionChatActionsLogic.editedBody(draft: "hello ", original: "hi"), "hello")

        let edited = makeMessage("u2b", seq: 3, role: .user, body: "hello")
        XCTAssertEqual(CompanionChatActionsLogic.messagesAfterEdit(messages, edited: edited).map(\.id), ["u1", "a1", "u2b"])
        XCTAssertEqual(CompanionChatActionsLogic.messagesAfterSend(messages, posted: messages[0]).count, 4)
        XCTAssertEqual(CompanionChatActionsLogic.messagesAfterSend(messages, posted: edited).last?.id, "u2b")
    }

    func testForkRequestOnlyBranchesWhenTheChatHasARepo() {
        var message = makeMessage("a1", seq: 2, role: .assistant)
        message.gitBranch = "feat/x"
        let withRepo = CompanionChatActionsLogic.forkBranchOption(session: makeSession(id: "c1", repoUrl: "https://git/x"), message: message)
        XCTAssertTrue(withRepo.offered)
        XCTAssertTrue(withRepo.defaultOn)
        let noRepo = CompanionChatActionsLogic.forkBranchOption(session: makeSession(id: "c1"), message: message)
        XCTAssertFalse(noRepo.offered)

        let request = CompanionChatActionsLogic.forkRequest(message: message, title: "  ", branchOffered: false, branchRepo: true, branchName: "x")
        XCTAssertEqual(request, API.ForkChatRequest(branchName: nil, branchRepo: nil, messageId: "a1", title: nil))
        let branched = CompanionChatActionsLogic.forkRequest(message: message, title: "Alt", branchOffered: true, branchRepo: true, branchName: " feat/alt ")
        XCTAssertEqual(branched, API.ForkChatRequest(branchName: "feat/alt", branchRepo: true, messageId: "a1", title: "Alt"))
        XCTAssertEqual(CompanionChatActionsLogic.forkDefaultTitle(chatTitle: ""), "Forked chat")
        XCTAssertEqual(CompanionChatActionsLogic.forkDefaultTitle(chatTitle: "Plan"), "Fork of Plan")
    }

    func testThreadIgnoresSecondOpinionsAndPicksTheNewest() {
        let asides = [
            makeAside(id: "x1", anchor: "m1"),
            makeAside(id: "x2", anchor: "m1", secondOpinion: true),
            makeAside(id: "x3", anchor: "m1"),
            makeAside(id: "x4", anchor: nil),
            makeAside(id: "x5", anchor: "m2", secondOpinion: true),
        ]
        XCTAssertEqual(CompanionChatActionsLogic.thread(for: "m1", asides: asides)?.id, "x3")
        XCTAssertNil(CompanionChatActionsLogic.thread(for: "m2", asides: asides))
        XCTAssertEqual(CompanionChatActionsLogic.threadedMessageIds(asides), ["m1"])
    }

    func testSpeakerAndParticipantsFallBackToTheHost() {
        let host = API.PersonaSummary(color: "#111111", id: "p1", name: "Judy")
        let guest = API.PersonaSummary(color: "#222222", id: "p2", name: "Rex")
        let solo = makeSession(id: "c1", persona: host)
        XCTAssertEqual(CompanionChatActionsLogic.participants(solo).map(\.id), ["p1"])
        XCTAssertEqual(CompanionChatActionsLogic.speakerName(solo), "Judy")

        let group = makeSession(id: "c2", persona: host, participants: [host, guest], speaker: guest)
        XCTAssertEqual(CompanionChatActionsLogic.nextSpeaker(group)?.id, "p2")
        XCTAssertEqual(CompanionChatActionsLogic.speakerName(nil), "Persona")
    }

    func testOfflineQueueOnlyForPlainTextWhenTheMacIsUnreachable() {
        XCTAssertTrue(CompanionChatActionsLogic.shouldQueueOffline(hasClient: false, error: nil, hasAttachments: false, midTurn: false))
        XCTAssertTrue(CompanionChatActionsLogic.shouldQueueOffline(hasClient: true, error: .unreachable, hasAttachments: false, midTurn: false))
        XCTAssertTrue(CompanionChatActionsLogic.shouldQueueOffline(hasClient: true, error: .timeout, hasAttachments: false, midTurn: false))
        XCTAssertFalse(CompanionChatActionsLogic.shouldQueueOffline(hasClient: true, error: .unauthorized, hasAttachments: false, midTurn: false))
        XCTAssertFalse(CompanionChatActionsLogic.shouldQueueOffline(hasClient: false, error: nil, hasAttachments: true, midTurn: false))
        XCTAssertFalse(CompanionChatActionsLogic.shouldQueueOffline(hasClient: false, error: nil, hasAttachments: false, midTurn: true))
    }

    func testQueuedDraftsFilterByChat() {
        let items: [OfflineQueuedAction] = [
            .chatDraft(id: UUID(), chatId: "c1", body: "first", createdAt: Date()),
            .quickCapture(id: UUID(), text: "note", createdAt: Date()),
            .chatDraft(id: UUID(), chatId: "c2", body: "other", createdAt: Date()),
            .chatDraft(id: UUID(), chatId: "c1", body: "second", createdAt: Date()),
        ]
        XCTAssertEqual(CompanionChatActionsLogic.queuedDrafts(items, chatId: "c1").map(\.body), ["first", "second"])
    }
}

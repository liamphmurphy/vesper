import Testing
@testable import VesperCore

@Suite("SpacesInChatPolish")
struct SpacesInChatPolishTests {
    private static func makeSpace(id: String, name: String, chatCount: Int = 2) -> API.ChatSpace {
        API.ChatSpace(
            chatCount: chatCount,
            color: .blue,
            connectorIds: [],
            createdAt: "2026-12-01T00:00:00Z",
            description: "",
            id: id,
            inlineTokens: 0,
            instructions: "",
            memoryCount: 1,
            name: name,
            sourceCount: 0,
            spaceMemory: true,
            updatedAt: "2026-12-05T00:00:00Z"
        )
    }

    private static func makeSession(
        id: String,
        spaceId: String?,
        spaceName: String? = nil,
        state: API.ChatState = .idle,
        unread: Int = 0
    ) -> API.ChatSession {
        API.ChatSession(
            agent: API.AgentRef(
                colorIndex: 0,
                handle: "judy",
                id: "agent-1",
                name: "Judy"
            ),
            archived: false,
            createdAt: "2026-12-01T00:00:00Z",
            harness: .claudeCode,
            id: id,
            messageCount: 1,
            model: "opus",
            revision: 1,
            space: spaceId.map { API.ChatSpaceRef(color: .blue, hasInstructions: false, id: $0, name: spaceName ?? "Space", sourceCount: 0, spaceMemory: true) },
            state: state,
            title: "Test chat",
            unread: unread,
            updatedAt: "2026-12-05T00:00:00Z"
        )
    }

    @Test("Chat inspector adds Space tab only for Space chats")
    func spaceInspectorTab() {
        let spaceChat = Self.makeSession(id: "c1", spaceId: "sp-1", spaceName: "Vesper")
        let withSpace = ChatInspectorLogic.buildInspectorModel(ChatInspectorLogic.Input(chatId: "c1", session: spaceChat))
        #expect(withSpace.tabs.contains(where: { $0.id == ChatInspectorLogic.spaceTabId }))

        let normalChat = Self.makeSession(id: "c2", spaceId: nil)
        let withoutSpace = ChatInspectorLogic.buildInspectorModel(ChatInspectorLogic.Input(chatId: "c2", session: normalChat))
        #expect(!withoutSpace.tabs.contains(where: { $0.id == ChatInspectorLogic.spaceTabId }))
    }

    @Test("Sidebar nav surfaces running and unread status on inactive Spaces")
    func crossSpaceSidebarStatus() {
        let sp1 = Self.makeSpace(id: "sp-1", name: "Active Space")
        let sp2 = Self.makeSpace(id: "sp-2", name: "Background Space")
        let sp3 = Self.makeSpace(id: "sp-3", name: "Unread Space")
        let allChats = [
            Self.makeSession(id: "c-run", spaceId: "sp-2", spaceName: "Background Space", state: .running, unread: 0),
            Self.makeSession(id: "c-unr", spaceId: "sp-3", spaceName: "Unread Space", state: .idle, unread: 3),
        ]

        let nav = SpacesLogic.navModel(
            spaces: [sp1, sp2, sp3],
            activeSpaceId: "sp-1",
            chats: [],
            allSpaceChats: allChats,
            viewedChatId: nil
        )
        let items = nav.sections.first?.items ?? []
        let row2 = items.first(where: { $0.id == "\(SpacesLogic.spacePrefix)sp-2" })
        let row3 = items.first(where: { $0.id == "\(SpacesLogic.spacePrefix)sp-3" })

        #expect(row2?.status == .done)
        #expect(row3?.badge?.text == "3")
    }
}

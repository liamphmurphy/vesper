import Foundation
import VesperClient

/// Pure helpers and declarative inspector builder for native Spaces (`/spaces/new`, `/spaces/:id`).
/// Backed by Rust core (`shell/workspace/spaces.rs`).
public enum SpacesLogic {
    public enum ChatSort: String, CaseIterable, Sendable, Identifiable {
        case newest
        case oldest
        public var id: String { rawValue }
        public var label: String { self == .newest ? "Newest" : "Oldest" }
    }

    public static let pageChatsLimit = 5
    public static let maxInstructions = 4000

    /// Request for every chat in a space regardless of persona.
    public static func spaceChatsRequest(spaceId: String) -> APIRequest<API.ListChatsResponse> {
        API.listChats(personaId: "all", space: spaceId)
    }

    /// Request for every chat across spaces regardless of persona.
    public static let allSpaceChatsRequest: APIRequest<API.ListChatsResponse> = API.listChats(
        personaId: "all",
        space: "all"
    )

    public static func colorHex(for color: API.ChatSpaceColor) -> String {
        shWsSpacesColorHex(color: color.rawValue)
    }

    public static func colorLabel(for color: API.ChatSpaceColor) -> String {
        shWsSpacesColorLabel(color: color.rawValue)
    }

    public static func formatTokens(_ n: Int, precise: Bool = false) -> String {
        shWsSpacesFormatTokens(n: Int64(n), precise: precise)
    }

    public static func sourceKindLabel(_ kind: API.ChatSpaceSourceKind) -> String {
        shWsSpacesSourceKindLabel(kind: kind.rawValue)
    }

    public static func sourceName(_ source: API.ChatSpaceSource) -> String {
        shWsSpacesSourceName(kind: source.kind.rawValue, url: source.url, title: source.title)
    }

    public static func sourceDetail(_ source: API.ChatSpaceSource) -> String {
        shWsSpacesSourceDetail(kind: source.kind.rawValue, tokens: Int64(source.tokens), sizeBytes: Int64(source.sizeBytes))
    }

    private static func projectChatSort(_ chat: API.ChatSession) -> ShWsSpaceChatSortInput {
        ShWsSpaceChatSortInput(
            id: chat.id,
            lastMessageAt: chat.lastMessageAt,
            createdAt: chat.createdAt,
            state: chat.state.rawValue,
            unread: Int64(chat.unread)
        )
    }

    public static func sortChats(_ chats: [API.ChatSession], sort: ChatSort) -> [API.ChatSession] {
        let byId = Dictionary(chats.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        return shWsSpacesSortChatIds(chats: chats.map(projectChatSort), sort: sort.rawValue).compactMap { byId[$0] }
    }

    public static func inFlightChats(_ chats: [API.ChatSession]) -> [API.ChatSession] {
        let byId = Dictionary(chats.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        return shWsSpacesInFlightChatIds(chats: chats.map(projectChatSort)).compactMap { byId[$0] }
    }

    public static func activeBranches(_ branches: [API.ChatSpaceBranch]) -> [API.ChatSpaceBranch] {
        branches.filter(\.active)
    }

    public static func closedBranches(_ branches: [API.ChatSpaceBranch]) -> [API.ChatSpaceBranch] {
        branches.filter { !$0.active }
    }

    public static func branchStatusLabel(for branch: API.ChatSpaceBranch) -> String {
        shWsSpacesBranchStatusLabel(branch: ShWsSpaceBranchStatusInput(
            active: branch.active,
            prState: branch.prState?.rawValue,
            pushState: branch.pushState,
            hasPrUrl: branch.prUrl != nil,
            live: branch.live,
            dirty: branch.dirty
        ))
    }

    public static func sortSpacesByActivity(_ spaces: [API.ChatSpace]) -> [API.ChatSpace] {
        let byId = Dictionary(spaces.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let inputs = spaces.map {
            ShWsSpaceActivityInput(id: $0.id, name: $0.name, lastActivityAt: $0.lastActivityAt, updatedAt: $0.updatedAt)
        }
        return shWsSpacesSortByActivity(spaces: inputs).compactMap { byId[$0] }
    }

    public static func subtitle(for space: API.ChatSpace) -> String {
        shWsSpacesSubtitle(input: ShWsSpaceSubtitleInput(
            description: space.description,
            repoCount: space.repoCount.map(Int64.init),
            knowledgeCount: space.knowledgeCount.map(Int64.init),
            openTaskCount: space.openTaskCount.map(Int64.init),
            chatCount: Int64(space.chatCount),
            sourceCount: Int64(space.sourceCount)
        ))
    }

    public static func buildAboutInspectorSections(
        space: API.ChatSpace,
        sources: [API.ChatSpaceSource],
        inlineBudget: Int,
        inlineTokens: Int,
        personas: [API.Persona],
        connectorsSummary: String
    ) -> [InspectorSection] {
        var sections: [InspectorSection] = []

        // Instructions
        let trimmedInstructions = space.instructions.trimmingCharacters(in: .whitespacesAndNewlines)
        sections.append(InspectorSection(
            id: "instructions",
            title: "Instructions",
            items: [
                InspectorItem(
                    id: "instructions_text",
                    kind: .note,
                    detail: trimmedInstructions.isEmpty ? "No custom instructions yet. Open Edit space to add some." : trimmedInstructions
                ),
                InspectorItem(
                    id: "instructions_edit",
                    kind: .actions,
                    actions: [InspectorAction(id: "edit_space", label: "Edit space", icon: "gear")]
                ),
            ]
        ))

        // Sources
        var sourceItems: [InspectorItem] = []
        if !sources.isEmpty {
            sourceItems.append(InspectorItem(
                id: "source_list",
                kind: .list,
                rows: sources.prefix(5).map { s in
                    NavItem(id: s.id, title: sourceName(s), trailing: sourceKindLabel(s.kind))
                }
            ))
        }
        let fraction = inlineBudget > 0 ? min(1.0, Double(inlineTokens) / Double(inlineBudget)) : 0
        sourceItems.append(InspectorItem(
            id: "inline_budget",
            kind: .progress,
            label: "Inline context",
            detail: "\(formatTokens(inlineTokens)) of \(formatTokens(inlineBudget)) inline",
            tone: .accent,
            fraction: fraction
        ))
        sourceItems.append(InspectorItem(
            id: "source_actions",
            kind: .actions,
            actions: [
                InspectorAction(
                    id: "manage_sources",
                    label: sources.count > 5 ? "Manage all \(sources.count)" : "Manage sources",
                    icon: "artifacts"
                ),
            ]
        ))
        sections.append(InspectorSection(id: "sources", title: "Sources", aside: "\(space.sourceCount)", items: sourceItems))

        // Memory
        var memoryItems: [InspectorItem] = [
            InspectorItem(
                id: "space_memory",
                kind: .toggle,
                label: "Space memory",
                detail: space.spaceMemory
                    ? "Isolated in \(space.name); general memory still read."
                    : "Chats read and update general memory.",
                checked: space.spaceMemory
            ),
        ]
        if space.memoryCount > 0 {
            memoryItems.append(InspectorItem(
                id: "memories_link",
                kind: .fact,
                label: "Saved",
                value: "\(space.memoryCount) \(space.memoryCount == 1 ? "memory" : "memories")",
                href: "/settings?section=spaces&space=\(space.id)"
            ))
        }
        sections.append(InspectorSection(id: "memory", title: "Memory", items: memoryItems))

        // Defaults
        let personaOptions = [InspectorOption(value: "", label: "Default persona")]
            + personas.map { InspectorOption(value: $0.id, label: $0.name) }
        let defaultItems: [InspectorItem] = [
            InspectorItem(
                id: "persona_id",
                kind: .picker,
                label: "Persona",
                value: space.personaId ?? "",
                options: personaOptions
            ),
            InspectorItem(
                id: "connectors",
                kind: .fact,
                label: "Connectors",
                value: connectorsSummary
            ),
        ]
        sections.append(InspectorSection(id: "defaults", title: "Defaults", items: defaultItems))

        return sections
    }

    // MARK: - Sidebar NavModel

    public static let navId = "spaces"
    public static let newSpaceAction = "new-space"
    public static let spacePrefix = "space:"
    public static let chatPrefix = "chat:"
    public static let newChatPrefix = "new-chat:"
    public static let openNewTabMenu = "open-new-tab"

    public static func navModel(
        spaces: [API.ChatSpace],
        activeSpaceId: String?,
        chats: [API.ChatSession] = [],
        allSpaceChats: [API.ChatSession] = [],
        viewedChatId: String? = nil,
        personas: [API.Persona] = [],
        origin: URL? = nil,
        activeGoalChatIds: Set<String> = [],
        showingAllSpaces: Bool = false
    ) -> NavModel {
        let personaById = Dictionary(personas.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        let navSpaces = spaces.map { sp -> ShWsSpacesNavSpace in
            let assigned = sp.personaId.flatMap { personaById[$0] }
            let personaAvatar = assigned.flatMap { persona -> ShNavNodeAvatar? in
                guard !persona.isDefault else { return nil }
                let avatar = ChatNav.avatar(name: persona.name, color: persona.color, imageUrl: persona.avatarUrl, origin: origin)
                return ShNavNodeAvatar(initials: avatar.initials, color: avatar.color, imageUrl: avatar.imageUrl)
            }
            return ShWsSpacesNavSpace(
                id: sp.id,
                name: sp.name,
                color: sp.color.rawValue,
                chatCount: Int64(sp.chatCount),
                personaAvatar: personaAvatar
            )
        }
        let built = shWsSpacesNav(
            spaces: navSpaces,
            activeSpaceId: activeSpaceId,
            chats: chats.map { projectNavChat($0, activeGoalChatIds: activeGoalChatIds) },
            allSpaceChats: allSpaceChats.map { projectNavChat($0, activeGoalChatIds: activeGoalChatIds) },
            viewedChatId: viewedChatId
        )
        var sections = [
            NavSection(
                id: "spaces",
                title: "Spaces",
                items: built.items.map(NavItem.init(node:)),
                badge: built.items.isEmpty ? nil : NavBadge(text: "\(built.items.count)"),
                emptyText: "No spaces yet."
            ),
        ]
        if activeSpaceId == nil {
            let known = Set(spaces.map(\.id))
            let recent = sortChats(allSpaceChats.filter { known.contains($0.space?.id ?? "") }, sort: .newest)
            let rows = recent.prefix(pageChatsLimit).map { chat in
                NavItem(
                    id: chatPrefix + chat.id,
                    title: chat.title.isEmpty ? "New chat" : chat.title,
                    subtitle: chat.space?.name,
                    icon: "msg",
                    badge: chat.unread > 0 ? NavBadge(text: "\(chat.unread)", tone: .human) : nil,
                    status: chat.state == .running ? .done : nil,
                    href: "/chat/\(chat.id)"
                )
            }
            if !rows.isEmpty { sections.append(NavSection(id: "recent", title: "Recent chats", items: rows)) }
        }
        return NavModel(
            id: navId,
            title: "Spaces",
            actions: [
                NavAction(id: newSpaceAction, label: "New space", icon: "plus", accent: true),
            ],
            sections: sections,
            selectedId: showingAllSpaces ? "all" : built.selectedId
        )
    }

    private static func projectNavChat(_ chat: API.ChatSession, activeGoalChatIds: Set<String>) -> ShWsSpacesNavChat {
        let persistent = chat.scheduledTask?.isPersistentThread == true ? chat.scheduledTask : nil
        return ShWsSpacesNavChat(
            sort: projectChatSort(chat),
            title: chat.title,
            spaceId: chat.space?.id,
            persistentCadence: persistent.map { ScheduledLogic.compactCadence($0) },
            hasActiveGoal: activeGoalChatIds.contains(chat.id)
        )
    }

    public typealias NavActionResult = ShWsSpacesNavAction

    public static func navAction(for command: NativeCommand) -> NavActionResult? {
        switch command {
        case .navAction(let nId, let actionId, let itemId, _):
            shWsSpacesNavAction(commandKind: "navAction", navigatorId: nId, actionOrItemId: actionId, itemId: itemId, newTab: false)
        case .navActivate(let nId, let itemId, let newTab):
            shWsSpacesNavAction(commandKind: "navActivate", navigatorId: nId, actionOrItemId: itemId, itemId: nil, newTab: newTab)
        default:
            nil
        }
    }

    // MARK: - Knowledge Link Autocomplete

    public struct KnowledgeLinkSuggestion: Sendable, Equatable, Hashable, Identifiable {
        public var id: String { "\(kind.rawValue):\(path)" }
        public var kind: API.ChatSpaceKnowledgeLinkKind
        public var path: String
        public var title: String
        public var subtitle: String?
        public var pageCount: Int?

        public init(
            kind: API.ChatSpaceKnowledgeLinkKind,
            path: String,
            title: String,
            subtitle: String? = nil,
            pageCount: Int? = nil
        ) {
            self.kind = kind
            self.path = path
            self.title = title
            self.subtitle = subtitle
            self.pageCount = pageCount
        }
    }

    /// Filters and ranks Knowledge folder or page suggestions for the Space Knowledge-link input.
    public static func knowledgeLinkSuggestions(
        query: String,
        kind: API.ChatSpaceKnowledgeLinkKind,
        pages: [KnowledgePageRow],
        existingLinks: [API.ChatSpaceKnowledgeLink] = [],
        limit: Int = 8
    ) -> [KnowledgeLinkSuggestion] {
        let pageInputs = pages.map {
            ShWsKnowledgePageInput(path: $0.path, title: $0.title, updatedAt: $0.updatedAt)
        }
        let existingInputs = existingLinks.map {
            ShWsKnowledgeExistingLinkInput(kind: $0.kind.rawValue, path: $0.path)
        }
        return shWsSpacesKnowledgeLinkSuggestions(
            query: query,
            kind: kind.rawValue,
            pages: pageInputs,
            existingLinks: existingInputs,
            limit: Int64(limit)
        ).map { item in
            KnowledgeLinkSuggestion(
                kind: API.ChatSpaceKnowledgeLinkKind(rawValue: item.kind),
                path: item.path,
                title: item.title,
                subtitle: item.subtitle,
                pageCount: item.pageCount.map(Int.init)
            )
        }
    }

    // MARK: - Connectors & Memory helpers

    /// Formats a space's saved memory count, or nil when zero.
    public static func memoryCountLabel(_ count: Int) -> String? {
        shWsSpacesMemoryCountLabel(count: Int64(count))
    }
}

public extension API.ChatSpaceBranch {
    var spaceBranchKey: String { "\(chatId)|\(repoUrl)|\(branch)" }
}

extension NavItem {
    /// Builds the Swift row from the record a Rust navigator builder returns.
    public init(node: ShNavNode) {
        self.init(
            id: node.id,
            title: node.title,
            subtitle: node.subtitle,
            icon: node.icon,
            avatar: node.avatar.map { Avatar(initials: $0.initials, color: $0.color, imageUrl: $0.imageUrl) },
            badge: node.badgeText.map { NavBadge(text: $0, tone: node.badgeTone.flatMap(Tone.init(rawValue:))) },
            status: node.statusTone.flatMap(Tone.init(rawValue:)),
            trailing: node.trailing,
            href: node.href,
            children: node.children?.map(NavItem.init(node:)),
            expanded: node.expanded,
            disabled: node.disabled,
            contextMenu: node.openInNewTab
                ? [MenuItem(id: SpacesLogic.openNewTabMenu, label: "Open in New Tab", icon: "external")]
                : nil
        )
    }
}

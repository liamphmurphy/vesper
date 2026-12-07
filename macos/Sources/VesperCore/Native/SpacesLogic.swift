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

    public static func initial(for name: String) -> String {
        shWsSpacesInitial(name: name)
    }

    public static func formatTokens(_ n: Int, precise: Bool = false) -> String {
        shWsSpacesFormatTokens(n: Int64(n), precise: precise)
    }

    public static func bareURL(_ raw: String) -> String {
        shWsSpacesBareUrl(raw: raw)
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

    public static func sortChats(_ chats: [API.ChatSession], sort: ChatSort) -> [API.ChatSession] {
        let byId = Dictionary(chats.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let inputs = chats.map {
            ShWsSpaceChatSortInput(
                id: $0.id,
                lastMessageAt: $0.lastMessageAt,
                createdAt: $0.createdAt,
                state: $0.state.rawValue,
                unread: Int64($0.unread)
            )
        }
        return shWsSpacesSortChatIds(chats: inputs, sort: sort.rawValue).compactMap { byId[$0] }
    }

    public static func inFlightChats(_ chats: [API.ChatSession]) -> [API.ChatSession] {
        let byId = Dictionary(chats.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let inputs = chats.map {
            ShWsSpaceChatSortInput(
                id: $0.id,
                lastMessageAt: $0.lastMessageAt,
                createdAt: $0.createdAt,
                state: $0.state.rawValue,
                unread: Int64($0.unread)
            )
        }
        return shWsSpacesInFlightChatIds(chats: inputs).compactMap { byId[$0] }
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
        origin: URL? = nil
    ) -> NavModel {
        let personaById = Dictionary(personas.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        let sortedChats = sortChats(chats, sort: .newest)
        var runningSpaceIds = Set<String>()
        var unreadBySpaceId: [String: Int] = [:]
        for chat in allSpaceChats {
            guard let sid = chat.space?.id else { continue }
            if chat.state == .running {
                runningSpaceIds.insert(sid)
            }
            if chat.unread > 0 && chat.id != viewedChatId {
                unreadBySpaceId[sid, default: 0] += chat.unread
            }
        }
        if let activeSpaceId {
            if sortedChats.contains(where: { $0.state == .running }) {
                runningSpaceIds.insert(activeSpaceId)
            }
            if unreadBySpaceId[activeSpaceId] == nil {
                let activeUnread = sortedChats
                    .filter { $0.unread > 0 && $0.id != viewedChatId }
                    .reduce(0) { $0 + $1.unread }
                if activeUnread > 0 {
                    unreadBySpaceId[activeSpaceId] = activeUnread
                }
            }
        }

        let spaceItems = spaces.map { sp -> NavItem in
            let isActive = sp.id == activeSpaceId
            let assignedPersona = sp.personaId.flatMap { personaById[$0] }
            let rowAvatar: Avatar
            if let assigned = assignedPersona, !assigned.isDefault {
                rowAvatar = ChatNav.avatar(
                    name: assigned.name,
                    color: assigned.color,
                    imageUrl: assigned.avatarUrl,
                    origin: origin
                )
            } else {
                rowAvatar = Avatar(initials: initial(for: sp.name), color: colorHex(for: sp.color))
            }

            var children: [NavItem]?
            if isActive {
                var rows = sortedChats.prefix(5).map { chat in
                    let isRunning = chat.state == .running
                    let sched = chat.scheduledTask?.isPersistentThread == true ? chat.scheduledTask : nil
                    return NavItem(
                        id: "\(chatPrefix)\(chat.id)",
                        title: chat.title.isEmpty ? "New chat" : chat.title,
                        subtitle: sched.map { ScheduledLogic.compactCadence($0) },
                        icon: (!isRunning && sched != nil) ? "clock" : nil,
                        badge: chat.unread > 0 && chat.id != viewedChatId
                            ? NavBadge(text: "\(chat.unread)", tone: .human)
                            : nil,
                        status: isRunning ? .done : nil,
                        href: "/chat/\(chat.id)",
                        contextMenu: [MenuItem(id: openNewTabMenu, label: "Open in New Tab", icon: "external")]
                    )
                }
                rows.append(NavItem(
                    id: "\(newChatPrefix)\(sp.id)",
                    title: "New chat",
                    icon: "plus",
                    href: "/spaces/\(sp.id)"
                ))
                children = rows
            }

            let hasRunning = runningSpaceIds.contains(sp.id)
            let unreadTotal = unreadBySpaceId[sp.id] ?? 0
            return NavItem(
                id: "\(spacePrefix)\(sp.id)",
                title: sp.name,
                avatar: rowAvatar,
                badge: unreadTotal > 0 ? NavBadge(text: "\(unreadTotal)", tone: .human) : nil,
                status: hasRunning ? .done : nil,
                trailing: unreadTotal == 0 && sp.chatCount > 0 ? "\(sp.chatCount)" : nil,
                href: "/spaces/\(sp.id)",
                children: children,
                expanded: isActive ? true : nil,
                contextMenu: [MenuItem(id: openNewTabMenu, label: "Open in New Tab", icon: "external")]
            )
        }

        let sections: [NavSection] = [
            NavSection(
                id: "spaces",
                title: "Spaces",
                items: spaceItems,
                badge: spaceItems.isEmpty ? nil : NavBadge(text: "\(spaceItems.count)"),
                emptyText: "No spaces yet."
            ),
        ]

        let selectedId: String? = if let viewedChatId {
            "\(chatPrefix)\(viewedChatId)"
        } else if let activeSpaceId {
            "\(spacePrefix)\(activeSpaceId)"
        } else {
            nil
        }

        return NavModel(
            id: navId,
            title: "Spaces",
            actions: [
                NavAction(id: newSpaceAction, label: "New space", icon: "plus", accent: true),
            ],
            sections: sections,
            selectedId: selectedId
        )
    }

    public enum NavActionResult: Sendable, Equatable {
        case newSpace
        case openSpace(String, newTab: Bool)
        case openChat(String, newTab: Bool)
    }

    public static func navAction(for command: NativeCommand) -> NavActionResult? {
        let raw: ShWsSpacesNavAction?
        switch command {
        case .navAction(let nId, let actionId, let itemId, _):
            raw = shWsSpacesNavAction(commandKind: "navAction", navigatorId: nId, actionOrItemId: actionId, itemId: itemId, newTab: false)
        case .navActivate(let nId, let itemId, let newTab):
            raw = shWsSpacesNavAction(commandKind: "navActivate", navigatorId: nId, actionOrItemId: itemId, itemId: nil, newTab: newTab)
        default:
            return nil
        }
        switch raw {
        case .newSpace: return .newSpace
        case .openSpace(let spaceId, let newTab): return .openSpace(spaceId, newTab: newTab)
        case .openChat(let chatId, let newTab): return .openChat(chatId, newTab: newTab)
        case nil: return nil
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

    /// Toggles `connectorId` in a space's connector list, preserving order and avoiding duplicates.
    public static func toggledConnectorIds(_ current: [String], toggling connectorId: String) -> [String] {
        shWsSpacesToggledConnectorIds(current: current, connectorId: connectorId)
    }

    /// Formats a space's saved memory count, or nil when zero.
    public static func memoryCountLabel(_ count: Int) -> String? {
        shWsSpacesMemoryCountLabel(count: Int64(count))
    }
}

public extension API.ChatSpaceBranch {
    var spaceBranchKey: String { "\(chatId)|\(repoUrl)|\(branch)" }
}

import Foundation
import VesperClient

private typealias ShellTone = Tone

/// What the Inbox needs of an item; `API.InboxItem` conforms.
public protocol InboxListItem {
    var id: String { get }
    var kindName: String { get }
    var createdAt: String { get }
    var resolved: Bool { get }
    var read: Bool { get }
}

extension API.InboxItem: InboxListItem {
    public var kindName: String { kind.rawValue }
}

/// The Inbox's grouping, ordering and focus rules. Backed by Rust core (`shell/workspace/inbox.rs`).
public enum InboxLogic {
    public enum View: String, Sendable, CaseIterable { case open, done }
    public enum Sort: String, Sendable, CaseIterable { case oldest, newest }
    public enum Tone: Sendable, Equatable { case human, blocked, info }

    public struct Group<Item>: Identifiable {
        public let key: String
        public let label: String
        public var items: [Item]
        public var id: String { key }
    }

    /// Groups in urgency order. Failed and stalled runs share one group.
    public static let groups: [(key: String, label: String, kinds: [String])] = [
        ("approval", "Approvals", ["approval", "connector_approval", "secret_approval", "vm_dep_approval"]),
        ("secrets", "Secrets", ["secret_expiring"]),
        ("scheduled", "Scheduled tasks", ["scheduled"]),
        ("question", "Questions", ["question"]),
        ("runs", "Failed & stalled runs", ["blocked", "stalled"]),
        ("pr_feedback", "PR feedback", ["pr_ci_failed", "pr_review_comments"]),
        ("mockup", "Mockups", ["mockup"]),
        ("planning", "Proposals", ["planning"]),
        ("budget_paused", "Budget paused", ["budget_paused"]),
        ("space_memory_proposal", "Space memory", ["space_memory_proposal"]),
        ("skill_proposal", "Learned skills", ["skill_proposal"]),
        ("review", "Reviews", ["review"]),
        ("dispatch", "Dispatch", ["dispatch"]),
        ("mention", "Mentions", ["mention"]),
        ("suggestion", "Wiki edits", ["suggestion"]),
        ("merged", "Merged PRs", ["merged"]),
        ("pr_approved", "Approved PRs", ["pr_approved"]),
    ]

    /// Row pill label and tone: "blocked" means something broke, the rest need a person.
    public static let kinds: [String: (label: String, tone: Tone)] = [
        "approval": ("Approval", .human), "question": ("Question", .human), "blocked": ("Failed", .blocked),
        "stalled": ("Stalled", .blocked), "pr_ci_failed": ("CI failed", .blocked),
        "pr_review_comments": ("Review comments", .human), "mockup": ("Mockup", .human),
        "planning": ("Proposal", .human), "review": ("Review", .info), "dispatch": ("Dispatch", .info),
        "mention": ("Mention", .info), "suggestion": ("Wiki edit", .info), "workflow_gate": ("Workflow", .human),
        "scheduled": ("Scheduled", .info), "connector_approval": ("Connector", .human),
        "secret_approval": ("Secret", .human), "vm_dep_approval": ("VM Deps", .human), "secret_expiring": ("Expiring", .human),
        "budget_paused": ("Budget paused", .human), "space_memory_proposal": ("Space memory", .human),
        "skill_proposal": ("Learned skill", .human),
        "merged": ("Merged", .info), "pr_approved": ("Approved", .info),
    ]

    public static func kind(_ name: String) -> (label: String, tone: Tone) {
        let meta = shWsInboxKindMeta(name: name)
        let tone: Tone = switch meta.tone {
        case "human": .human
        case "blocked": .blocked
        default: .info
        }
        return (meta.label, tone)
    }

    /// A kind's urgency: its group's place in the Inbox, unknown kinds last (web `kindRank`).
    public static func kindRank(_ kind: String) -> Int {
        Int(shWsInboxKindRank(kind: kind))
    }

    /// Open: still waiting and not marked done since it last changed.
    public static func isOpen(_ item: some InboxListItem) -> Bool {
        shWsInboxIsOpen(resolved: item.resolved, read: item.read)
    }

    /// Visible groups (empty ones dropped), each sorted by wait time, ties by id.
    public static func group<Item: InboxListItem>(_ items: [Item], view: View, sort: Sort) -> [Group<Item>] {
        let byId = Dictionary(items.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let inputs = items.map {
            ShWsInboxItemInput(
                id: $0.id,
                kindName: $0.kindName,
                createdAt: $0.createdAt,
                resolved: $0.resolved,
                read: $0.read
            )
        }
        return shWsInboxGroup(items: inputs, view: view.rawValue, sort: sort.rawValue).map { g in
            Group(key: g.key, label: g.label, items: g.itemIds.compactMap { byId[$0] })
        }
    }

    /// Which item to select after the list changes: the selection while it's listed, else the same slot.
    public static func nextSelection(_ ids: [String], selected: String?, lastIndex: Int) -> String? {
        shWsInboxNextSelection(ids: ids, selected: selected, lastIndex: Int64(lastIndex))
    }

    /// Move by one with wrap-around, for J/K.
    public static func step(_ ids: [String], selected: String?, by: Int) -> String? {
        shWsInboxStep(ids: ids, selected: selected, by: Int64(by))
    }

    /// A pull request's GitHub URL is external; app routes are not.
    public static func isExternalHref(_ href: String) -> Bool {
        shWsInboxIsExternalHref(href: href)
    }

    /// The approval's id from its inbox id ("approval:<uuid>"), for /approvals/{id}/{decision}.
    public static func approvalId(_ itemId: String) -> String? {
        shWsInboxApprovalId(itemId: itemId)
    }

    /// The connector approval's id from its inbox id ("connector_approval:<uuid>").
    public static func connectorApprovalId(_ itemId: String) -> String? {
        shWsInboxPrefixedNonEmptyId(itemId: itemId, prefix: "connector_approval:")
    }

    /// The API secret approval's id from its inbox id ("secret_approval:<uuid>").
    public static func secretApprovalId(_ itemId: String) -> String? {
        shWsInboxPrefixedNonEmptyId(itemId: itemId, prefix: "secret_approval:")
    }

    /// The VM dependency/capability approval's id from its inbox id ("vm_dep_approval:<uuid>").
    public static func vmDepApprovalId(_ itemId: String) -> String? {
        shWsInboxPrefixedNonEmptyId(itemId: itemId, prefix: "vm_dep_approval:")
    }

    /// Extracts the chat session id from a chat inbox href ("/chat/<id>" with optional query/fragment).
    public static func chatId(fromHref href: String) -> String? {
        shWsInboxChatIdFromHref(href: href)
    }

    /// The push request id of a PR feedback item raised on a chat's push ("pr_ci_failed:push:<id>").
    public static func pushRequestId(_ itemId: String) -> String? {
        shWsInboxPushRequestId(itemId: itemId)
    }

    /// The detail pane's headline (detail-pane.tsx HEADLINE), or nil to use the item's title.
    public static func headline(kind: String, agent: String) -> String? {
        shWsInboxHeadline(kind: kind, agent: agent)
    }

    /// The info pane's link label (detail-pane.tsx OPEN_LABEL).
    public static func openLabel(kind: String) -> String {
        shWsInboxOpenLabel(kind: kind)
    }

    /// Prefixes `@handle ` unless the text already mentions that handle (web lib/run-question.ts `withMention`).
    public static func withMention(_ body: String, handle: String) -> String {
        shWsInboxWithMention(body: body, handle: handle)
    }

    // MARK: - Sidebar NavModel

    public static let navId = "inbox"
    public static let viewPickerId = "inbox-view"
    public static let sortFilterId = "inbox-sort"
    public static let itemPrefix = "item:"

    public static func itemNavId(_ id: String) -> String { "\(itemPrefix)\(id)" }

    private static func navTone(for tone: Tone) -> ShellTone {
        switch tone {
        case .human: .human
        case .blocked: .blocked
        case .info: .accent
        }
    }

    public static func navModel(
        items: [API.InboxItem],
        view: View,
        sort: Sort,
        selectedItemId: String?,
        now: Date = Date()
    ) -> NavModel {
        let openCount = items.filter(isOpen).count
        let doneCount = items.count - openCount

        let filters: [NavFilterMenu] = [
            NavFilterMenu(
                id: sortFilterId,
                label: "Sort",
                icon: "sliders",
                options: [
                    NavFilterOption(value: Sort.oldest.rawValue, label: "Longest wait", checked: sort == .oldest),
                    NavFilterOption(value: Sort.newest.rawValue, label: "Newest first", checked: sort == .newest),
                ]
            ),
        ]

        let grouped = group(items, view: view, sort: sort)
        let sections: [NavSection]
        if grouped.isEmpty {
            sections = [NavSection(
                id: "empty",
                items: [],
                emptyText: view == .open ? "All clear \u{2014} nothing waiting on you." : "Nothing done yet."
            )]
        } else {
            sections = grouped.map { g in
                NavSection(
                    id: "group:\(g.key)",
                    title: g.label,
                    items: g.items.map { item in
                        let k = kind(item.kind.rawValue)
                        return NavItem(
                            id: itemNavId(item.id),
                            title: item.title,
                            subtitle: item.agent?.name,
                            status: navTone(for: k.tone),
                            trailing: APIDate.waited(item.createdAt, now: now)
                        )
                    },
                    badge: NavBadge(text: "\(g.items.count)")
                )
            }
        }

        return NavModel(
            id: navId,
            title: "Inbox",
            picker: NavPicker(
                id: viewPickerId,
                value: view.rawValue,
                options: [
                    NavPickerOption(value: View.open.rawValue, label: openCount > 0 ? "Open \(openCount)" : "Open"),
                    NavPickerOption(value: View.done.rawValue, label: doneCount > 0 ? "Done \(doneCount)" : "Done"),
                ]
            ),
            filters: filters,
            sections: sections,
            selectedId: selectedItemId.map(itemNavId)
        )
    }

    public enum NavActionResult: Sendable, Equatable {
        case selectView(View)
        case selectSort(Sort)
        case selectItem(String)
    }

    public static func navAction(for command: NativeCommand) -> NavActionResult? {
        let raw: ShWsInboxNavAction?
        switch command {
        case .navPicker(let nId, let pickerId, let value):
            raw = shWsInboxNavAction(commandKind: "navPicker", navigatorId: nId, controlId: pickerId, value: value)
        case .navFilter(let nId, let filterId, let value, _):
            raw = shWsInboxNavAction(commandKind: "navFilter", navigatorId: nId, controlId: filterId, value: value)
        case .navActivate(let nId, let itemId, _):
            raw = shWsInboxNavAction(commandKind: "navActivate", navigatorId: nId, controlId: itemId, value: "")
        default:
            return nil
        }
        switch raw {
        case .selectView(let v): return View(rawValue: v).map(NavActionResult.selectView)
        case .selectSort(let s): return Sort(rawValue: s).map(NavActionResult.selectSort)
        case .selectItem(let id): return .selectItem(id)
        case nil: return nil
        }
    }
}

/// Resolves a ticket or run's agent reference to the person's persona (web lib/work-persona.ts).
public enum WorkPersona {
    /// Agent identity hues in assignment order (web components/domain/avatars.tsx AGENT_HUES).
    public static let hues = ["atlas", "quill", "sentry", "juno", "nova", "relay", "pike", "echo"]

    public static func hue(_ colorIndex: Int) -> String {
        shWsWorkPersonaHue(colorIndex: Int64(colorIndex))
    }

    /// Same UUID first, then handle, then case-insensitive name (historical records).
    public static func match(_ personas: [API.Persona], id: String?, handle: String?, name: String) -> API.Persona? {
        let inputs = personas.map { ShWsWorkPersonaInput(id: $0.id, name: $0.name) }
        guard let matchedId = shWsWorkPersonaMatchId(personas: inputs, id: id, handle: handle, name: name) else {
            return nil
        }
        return personas.first(where: { $0.id == matchedId })
    }

    /// How a persona is drawn.
    public enum Face: Equatable, Sendable {
        case photo(url: String)
        case character(svg: String)
        case initial
    }

    /// A persona's photo wins over its animated character everywhere except in a chat, where
    /// the character acts out what the persona is doing (`preferCharacter`).
    public static func face(avatarUrl: String?, characterSvg: String?, preferCharacter: Bool) -> Face {
        switch shWsWorkPersonaFace(avatarUrl: avatarUrl, characterSvg: characterSvg, preferCharacter: preferCharacter) {
        case .photo(let url): return .photo(url: url)
        case .character(let svg): return .character(svg: svg)
        case .initial: return .initial
        }
    }
}

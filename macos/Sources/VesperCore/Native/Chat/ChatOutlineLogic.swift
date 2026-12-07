import Foundation
import VesperClient

public enum ChatOutlineCategory: String, CaseIterable, Sendable, Identifiable {
    case all
    case bookmarks
    case links
    case checklists
    case code
    case files

    public var id: String { rawValue }

    fileprivate var rust: CcChatOutlineCategory {
        switch self {
        case .all: .all
        case .bookmarks: .bookmarks
        case .links: .links
        case .checklists: .checklists
        case .code: .code
        case .files: .files
        }
    }

    fileprivate init(_ rust: CcChatOutlineCategory) {
        switch rust {
        case .all: self = .all
        case .bookmarks: self = .bookmarks
        case .links: self = .links
        case .checklists: self = .checklists
        case .code: self = .code
        case .files: self = .files
        }
    }

    public var label: String {
        ccChatOutlineCategoryMeta(category: rust).label
    }

    public var systemImage: String {
        ccChatOutlineCategoryMeta(category: rust).systemImage
    }
}

public struct ChatOutlineItem: Sendable, Equatable, Identifiable {
    public var id: String
    public var category: ChatOutlineCategory
    public var messageId: String
    public var title: String
    public var subtitle: String?
    public var badge: String?
    public var href: String?

    public init(
        id: String,
        category: ChatOutlineCategory,
        messageId: String,
        title: String,
        subtitle: String? = nil,
        badge: String? = nil,
        href: String? = nil
    ) {
        self.id = id
        self.category = category
        self.messageId = messageId
        self.title = title
        self.subtitle = subtitle
        self.badge = badge
        self.href = href
    }

    fileprivate var rust: CcChatOutlineItem {
        CcChatOutlineItem(
            id: id,
            category: category.rust,
            messageId: messageId,
            title: title,
            subtitle: subtitle,
            badge: badge,
            href: href
        )
    }

    fileprivate init(_ rust: CcChatOutlineItem) {
        self.init(
            id: rust.id,
            category: ChatOutlineCategory(rust.category),
            messageId: rust.messageId,
            title: rust.title,
            subtitle: rust.subtitle,
            badge: rust.badge,
            href: rust.href
        )
    }
}

public enum ChatOutlineLogic {
    public static func build(
        messages: [API.ChatMessage],
        canvases: [API.ChatCanvasSummary] = []
    ) -> [ChatOutlineItem] {
        var items: [ChatOutlineItem] = []
        var seenLinks: Set<String> = []
        let canvasById = Dictionary(canvases.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        let extraFences = Array(ChatRichBlockKind.fenceTags)

        for m in messages where m.role != .system {
            let author = m.role == .user ? "You" : (m.persona?.name ?? "Assistant")

            if m.bookmarked == true {
                items.append(ChatOutlineItem(
                    id: "bm:\(m.id)",
                    category: .bookmarks,
                    messageId: m.id,
                    title: previewLine(m.bodyMd),
                    subtitle: author,
                    badge: "Pinned"
                ))
            }

            for att in m.attachments ?? [] {
                let ext = att.contentType.split(separator: "/").last.map { String($0).uppercased() } ?? "FILE"
                items.append(ChatOutlineItem(
                    id: "att:\(m.id):\(att.id)",
                    category: .files,
                    messageId: m.id,
                    title: att.filename,
                    subtitle: author,
                    badge: ext
                ))
            }

            for ch in m.codeChanges ?? [] {
                items.append(ChatOutlineItem(
                    id: "chg:\(m.id):\(ch.path)",
                    category: .code,
                    messageId: m.id,
                    title: ch.path,
                    subtitle: "\(author) · \(ch.status.rawValue)",
                    badge: "+\(ch.additions) -\(ch.deletions)"
                ))
            }

            let parsed = ChatTranscriptLogic.parseMessage(m.bodyMd, extractSources: m.role == .assistant)
            var segIdx = 0
            for seg in parsed.segments {
                defer { segIdx += 1 }
                switch seg {
                case .checklist(let block):
                    let done = block.items.filter { item in
                        if let persisted = m.checklistState?[String(item.index)] { return persisted }
                        return item.defaultChecked
                    }.count
                    let firstText = block.items.first?.text ?? "Checklist"
                    items.append(ChatOutlineItem(
                        id: "chk:\(m.id):\(segIdx)",
                        category: .checklists,
                        messageId: m.id,
                        title: firstText,
                        subtitle: "\(author) · \(done)/\(block.items.count) completed",
                        badge: "\(done)/\(block.items.count)"
                    ))
                case .diff(let spec):
                    items.append(ChatOutlineItem(
                        id: "diff:\(m.id):\(segIdx)",
                        category: .code,
                        messageId: m.id,
                        title: spec.title ?? "Diff",
                        subtitle: author,
                        badge: "diff"
                    ))
                case .codeGroup(let spec):
                    items.append(ChatOutlineItem(
                        id: "cg:\(m.id):\(segIdx)",
                        category: .code,
                        messageId: m.id,
                        title: spec.title ?? "Code group",
                        subtitle: author,
                        badge: "\(spec.tabs.count) files"
                    ))
                case .canvas(let cid):
                    let canvas = canvasById[cid]
                    let isDesign = canvas.map { $0.kind == .design } ?? false
                    items.append(ChatOutlineItem(
                        id: "canvas:\(m.id):\(cid):\(segIdx)",
                        category: .files,
                        messageId: m.id,
                        title: canvas?.title ?? "Canvas",
                        subtitle: author,
                        badge: isDesign ? "Design" : "Doc"
                    ))
                case .recommend(let cards):
                    for card in cards where seenLinks.insert(card.url).inserted {
                        items.append(ChatOutlineItem(
                            id: "link:\(m.id):\(card.url)",
                            category: .links,
                            messageId: m.id,
                            title: ChatMediaURL.hostLabel(card.url),
                            subtitle: card.note.isEmpty ? card.url : card.note,
                            badge: "Recommend",
                            href: card.url
                        ))
                    }
                case .gallery(let spec):
                    for entry in spec.items {
                        guard let u = entry.url ?? entry.image, seenLinks.insert(u).inserted else { continue }
                        items.append(ChatOutlineItem(
                            id: "link:\(m.id):\(u)",
                            category: .links,
                            messageId: m.id,
                            title: entry.caption ?? ChatMediaURL.hostLabel(u),
                            subtitle: entry.source ?? ChatMediaURL.hostLabel(u),
                            badge: "Image",
                            href: u
                        ))
                    }
                case .product(let spec):
                    for entry in spec.items {
                        guard let u = entry.url ?? entry.image, seenLinks.insert(u).inserted else { continue }
                        items.append(ChatOutlineItem(
                            id: "link:\(m.id):\(u)",
                            category: .links,
                            messageId: m.id,
                            title: entry.name,
                            subtitle: [entry.price, ChatMediaURL.hostLabel(u)].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · "),
                            badge: "Product",
                            href: u
                        ))
                    }
                case .markdown(let text):
                    let extracted = ccChatOutlineExtractMarkdown(
                        md: text,
                        messageId: m.id,
                        author: author,
                        extraRichFences: extraFences,
                        seenLinks: Array(seenLinks)
                    )
                    items.append(contentsOf: extracted.items.map(ChatOutlineItem.init))
                    seenLinks.formUnion(extracted.seenLinks)
                default:
                    break
                }
            }

            for source in parsed.sources where !source.url.isEmpty && seenLinks.insert(source.url).inserted {
                items.append(ChatOutlineItem(
                    id: "src:\(m.id):\(source.url)",
                    category: .links,
                    messageId: m.id,
                    title: source.title.isEmpty ? ChatMediaURL.hostLabel(source.url) : source.title,
                    subtitle: ChatMediaURL.hostLabel(source.url),
                    badge: source.number.map { "[\($0)]" },
                    href: source.url
                ))
            }
        }

        return items
    }

    public static func filter(
        _ items: [ChatOutlineItem],
        category: ChatOutlineCategory,
        query: String
    ) -> [ChatOutlineItem] {
        ccChatOutlineFilter(items: items.map(\.rust), category: category.rust, query: query)
            .map(ChatOutlineItem.init)
    }

    public static func counts(_ items: [ChatOutlineItem]) -> [ChatOutlineCategory: Int] {
        let rustCounts = ccChatOutlineCounts(items: items.map(\.rust))
        var out: [ChatOutlineCategory: Int] = [:]
        for entry in rustCounts {
            out[ChatOutlineCategory(entry.category)] = Int(entry.count)
        }
        return out
    }

    private static func previewLine(_ md: String) -> String {
        let stripped = ChatInspectorLogic.strippedPromptPreview(md, limit: 100)
        return stripped.isEmpty ? "Message" : stripped
    }
}

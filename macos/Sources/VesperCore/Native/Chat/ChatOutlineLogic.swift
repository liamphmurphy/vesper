import Foundation
import VesperClient

public typealias ChatOutlineCategory = CcChatOutlineCategory

extension CcChatOutlineCategory: Identifiable {
    public var rawValue: String {
        switch self {
        case .all: "all"
        case .bookmarks: "bookmarks"
        case .links: "links"
        case .checklists: "checklists"
        case .code: "code"
        case .files: "files"
        }
    }

    public var id: String { rawValue }

    public var label: String {
        ccChatOutlineCategoryMeta(category: self).label
    }

    public var systemImage: String {
        ccChatOutlineCategoryMeta(category: self).systemImage
    }
}

public typealias ChatOutlineItem = CcChatOutlineItem

extension CcChatOutlineItem: Identifiable {}

public enum ChatOutlineLogic {
    public static func build(
        messages: [API.ChatMessage],
        canvases: [API.ChatCanvasSummary] = []
    ) -> [ChatOutlineItem] {
        ccChatOutlineBuild(
            messages: messages.map { m in
                CcOutlineMessage(
                    id: m.id,
                    role: m.role == .user ? .user : m.role == .assistant ? .assistant : .system,
                    personaName: m.persona?.name,
                    bookmarked: m.bookmarked == true,
                    bodyMd: m.bodyMd,
                    attachments: (m.attachments ?? []).map {
                        CcOutlineAttachment(id: $0.id, filename: $0.filename, contentType: $0.contentType)
                    },
                    codeChanges: (m.codeChanges ?? []).map {
                        CcOutlineCodeChange(
                            path: $0.path,
                            status: $0.status.rawValue,
                            additions: Int64($0.additions),
                            deletions: Int64($0.deletions)
                        )
                    },
                    checklistState: m.checklistState ?? [:]
                )
            },
            canvases: canvases.map { CcOutlineCanvas(id: $0.id, title: $0.title, isDesign: $0.kind == .design) }
        )
    }

    public static func counts(_ items: [ChatOutlineItem]) -> [ChatOutlineCategory: Int] {
        let rustCounts = ccChatOutlineCounts(items: items)
        var out: [ChatOutlineCategory: Int] = [:]
        for entry in rustCounts {
            out[entry.category] = Int(entry.count)
        }
        return out
    }
}

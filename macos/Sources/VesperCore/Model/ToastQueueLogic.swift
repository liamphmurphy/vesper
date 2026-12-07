import Foundation
import VesperClient

public struct ToastItemModel: Sendable, Equatable, Identifiable {
    public let id: String
    public var title: String
    public var description: String?
    public var tone: ToastTone
    public var actionLabel: String?
    public var durationMs: Int

    public init(id: String, title: String, description: String? = nil, tone: ToastTone = .neutral,
                actionLabel: String? = nil, durationMs: Int = 4500) {
        self.id = id
        self.title = title
        self.description = description
        self.tone = tone
        self.actionLabel = actionLabel
        self.durationMs = durationMs
    }

    fileprivate var rust: ShNavToastItem {
        ShNavToastItem(
            id: id,
            title: title,
            description: description,
            tone: tone.rawValue,
            actionLabel: actionLabel,
            durationMs: Int64(durationMs)
        )
    }

    fileprivate init(_ raw: ShNavToastItem) {
        self.id = raw.id
        self.title = raw.title
        self.description = raw.description
        self.tone = ToastTone(rawValue: raw.tone) ?? .neutral
        self.actionLabel = raw.actionLabel
        self.durationMs = Int(raw.durationMs)
    }
}

/// Pure bounded queue logic for window-level native toast HUD pills.
/// Backed by the Rust core (`shell/nav/toast_queue.rs`).
public enum ToastQueueLogic: Sendable {
    public static let maxVisible = 3

    /// Inserts or updates a toast by `id`, returning the bounded visible list and any evicted oldest items.
    public static func upsert(
        _ item: ToastItemModel,
        into existing: [ToastItemModel],
        maxVisible: Int = maxVisible
    ) -> (visible: [ToastItemModel], evicted: [ToastItemModel]) {
        let res = shNavToastUpsert(
            item: item.rust,
            existing: existing.map(\.rust),
            maxVisible: Int64(maxVisible)
        )
        return (res.visible.map(ToastItemModel.init), res.evicted.map(ToastItemModel.init))
    }

    public static func remove(id: String, from existing: [ToastItemModel]) -> (visible: [ToastItemModel], removed: ToastItemModel?) {
        let res = shNavToastRemove(id: id, existing: existing.map(\.rust))
        return (res.visible.map(ToastItemModel.init), res.removed.map(ToastItemModel.init))
    }
}

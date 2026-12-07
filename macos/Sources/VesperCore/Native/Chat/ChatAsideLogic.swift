import Foundation
import VesperClient

/// What aside placement needs from a chat session; `API.ChatSession` conforms.
public protocol ChatAsideLike {
    var createdAt: String { get }
    var anchorMessageId: String? { get }
    var secondOpinion: Bool? { get }
}

extension API.ChatSession: ChatAsideLike {}

/// What an aside card needs from one of its messages; `API.ChatMessage` conforms.
public protocol ChatAsideMessageLike {
    var roleName: String { get }
    var bodyMd: String { get }
}

extension API.ChatMessage: ChatAsideMessageLike {
    public var roleName: String { role.rawValue }
}

/// The text an aside card shows: the question, and its answer, failure or progress.
public struct ChatAsideContent: Equatable, Sendable {
    public enum Status: Equatable, Sendable {
        case answered(String)
        case failed(String)
        case answering
        case stopped
    }

    public var question: String
    public var status: Status
}

/// Asides under the chat's replies (`asidesInWindow` and `asides.tsx` in web).
/// Backed by the Rust core (`store/chat_stream/aside.rs`).
public enum ChatAsideLogic {
    /// The generic asides asked between `since` and `until` (open-ended when nil). Threads and
    /// second opinions belong to their anchor or card, not the turn's aside rail.
    public static func asidesInWindow<A: ChatAsideLike>(_ asides: [A], since: String?, until: String?) -> [A] {
        guard !asides.isEmpty, since != nil else { return [] }
        let inputs = asides.map {
            CsAsideInput(
                createdAt: $0.createdAt,
                anchorMessageId: $0.anchorMessageId,
                secondOpinion: $0.secondOpinion
            )
        }
        let indices = csAsidesInWindowIndices(asides: inputs, since: since, until: until)
        return indices.compactMap { idx in
            let i = Int(idx)
            return i < asides.count ? asides[i] : nil
        }
    }

    /// Asides grouped under each finished reply. The last reply's window stays open while the
    /// next turn runs, so that turn's asides show live below its status card instead.
    public static func asidesByReply<A: ChatAsideLike>(
        _ asides: [A],
        turnWindows: [String: ChatTurnWindow],
        running: Bool,
        runningSince: String?
    ) -> [String: [A]] {
        guard !asides.isEmpty, !turnWindows.isEmpty else { return [:] }
        let inputs = asides.map {
            CsAsideInput(
                createdAt: $0.createdAt,
                anchorMessageId: $0.anchorMessageId,
                secondOpinion: $0.secondOpinion
            )
        }
        let windows = turnWindows.map { replyId, window in
            CsReplyTurnWindow(replyId: replyId, since: window.since, until: window.until)
        }
        let grouped = csAsidesByReplyIndices(
            asides: inputs,
            turnWindows: windows,
            running: running,
            runningSince: runningSince
        )
        var out: [String: [A]] = [:]
        out.reserveCapacity(grouped.count)
        for entry in grouped {
            let matched = entry.indices.compactMap { idx -> A? in
                let i = Int(idx)
                return i < asides.count ? asides[i] : nil
            }
            if !matched.isEmpty {
                out[entry.replyId] = matched
            }
        }
        return out
    }

    /// "2 asides", "1 aside".
    public static func countLabel(_ n: Int) -> String {
        csAsidesCountLabel(n: Int64(n))
    }

    /// The card's question and answer from the aside's own messages, falling back to its title
    /// ("Aside: …") before they load.
    public static func content<M: ChatAsideMessageLike>(
        messages: [M],
        title: String,
        running: Bool,
        failed: Bool,
        error: String?
    ) -> ChatAsideContent {
        let raw = csAsidesContent(
            messages: messages.map { CsAsideMessageInput(roleName: $0.roleName, bodyMd: $0.bodyMd) },
            title: title,
            running: running,
            failed: failed,
            error: error
        )
        let status: ChatAsideContent.Status
        switch raw.status {
        case .answered(let body): status = .answered(body)
        case .failed(let reason): status = .failed(reason)
        case .answering: status = .answering
        case .stopped: status = .stopped
        }
        return ChatAsideContent(question: raw.question, status: status)
    }
}

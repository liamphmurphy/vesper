import Foundation
import VesperClient

/// Decisions behind the iOS companion's chat message cards: how an attachment is previewed, which
/// generated media belongs to a message, which workflow run a card stands for, and where a live
/// entity card opens.
public enum CompanionChatCardsLogic {
    // MARK: Attachments

    /// How the phone previews a file: an inline player, PDFKit, an image, or Quick Look for the rest.
    public enum MediaKind: Sendable, Equatable {
        case image, audio, video, pdf, other
    }

    /// The kind from the content type, falling back to the file extension when the type is generic
    /// (uploads from some browsers arrive as `application/octet-stream`).
    public static func mediaKind(contentType: String, filename: String) -> MediaKind {
        switch ccCompChatCardsMediaKind(contentType: contentType, filename: filename) {
        case .image: .image
        case .audio: .audio
        case .video: .video
        case .pdf: .pdf
        case .other: .other
        }
    }

    /// SF Symbol for a file card of `kind`.
    public static func symbol(for kind: MediaKind) -> String {
        let rust: CcCompMediaKind = switch kind {
        case .image: .image
        case .audio: .audio
        case .video: .video
        case .pdf: .pdf
        case .other: .other
        }
        return ccCompChatCardsMediaSymbol(kind: rust)
    }

    /// A name safe to write in the app's cache: the server's filename can hold path separators or be
    /// empty, and AVPlayer and Quick Look pick their decoder from the extension, so one is kept or added.
    public static func localFilename(_ filename: String, fallbackStem: String, contentType: String) -> String {
        ccCompChatCardsLocalFilename(filename: filename, fallbackStem: fallbackStem, contentType: contentType)
    }

    // MARK: Generated media

    /// Whether generated audio or video is still being made, so its card keeps polling.
    public static func isMediaInProgress(_ state: String) -> Bool {
        ccCompChatCardsIsMediaInProgress(state: state)
    }

    /// The chat's audio and videos that belong under `messageId`, oldest first as the API lists them.
    public static func media(for messageId: String, audios: [API.ChatAudio], videos: [API.ChatVideo]) -> (audios: [API.ChatAudio], videos: [API.ChatVideo]) {
        (audios.filter { $0.messageId == messageId }, videos.filter { $0.messageId == messageId })
    }

    /// Whether a chat's media list should be fetched again: never fetched, older than `interval`, or
    /// something in it is still being made and `pollInterval` passed.
    public static func mediaRefreshDue(lastLoaded: Date?, now: Date, anyInProgress: Bool, interval: TimeInterval = 8, pollInterval: TimeInterval = 3) -> Bool {
        ccCompChatCardsMediaRefreshDue(
            lastLoadedEpochSecs: lastLoaded?.timeIntervalSince1970,
            nowEpochSecs: now.timeIntervalSince1970,
            anyInProgress: anyInProgress,
            intervalSecs: interval,
            pollIntervalSecs: pollInterval
        )
    }

    // MARK: Workflow run cards

    /// The run a ```workflow-run card started: the one for this message, else the latest of that
    /// workflow in the chat (matching the desktop card).
    public static func matchingWorkflowRun(_ runs: [API.WorkflowRun], workflowID: String, messageId: String) -> API.WorkflowRun? {
        guard let idx = ccCompChatCardsMatchingWorkflowRunIndex(
            runs: runs.map { CcCompWorkflowRunMatchInput(workflowId: $0.workflowId, messageId: $0.messageId) },
            workflowId: workflowID,
            messageId: messageId
        ) else {
            return nil
        }
        return runs[Int(idx)]
    }

    // MARK: Live entity cards

    /// Where tapping a resolved entity opens on the phone.
    public enum EntityDestination: Sendable, Equatable {
        case knowledgePage(id: String)
        case run(id: String)
        case chat(id: String)
    }

    /// The phone screen for a resolved link target, or nil when the phone has none for it. The href
    /// is read first because it names the page a section or note belongs to; the kind and id cover
    /// targets whose href is a path the phone doesn't route.
    public static func destination(kind: String, id: String?, href: String?) -> EntityDestination? {
        guard let dest = ccCompChatCardsEntityDestination(kind: kind, id: id, href: href) else {
            return nil
        }
        switch dest {
        case .knowledgePage(let id): return .knowledgePage(id: id)
        case .run(let id): return .run(id: id)
        case .chat(let id): return .chat(id: id)
        }
    }
}

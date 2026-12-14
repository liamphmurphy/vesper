import Foundation
import VesperClient

/// Decisions behind the iOS companion's chat message cards: how an attachment is previewed, which
/// generated media belongs to a message, which workflow run a card stands for, and where a live
/// entity card opens.
public enum CompanionChatCardsLogic {
    // MARK: Attachments

    /// How the phone previews a file: an inline player, PDFKit, an image, or Quick Look for the rest.
    public typealias MediaKind = CcCompMediaKind

    // MARK: Generated media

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
    public typealias EntityDestination = CcCompEntityDestination
}

import Foundation

/// Decisions behind the iOS companion's chat message cards: how an attachment is previewed, which
/// generated media belongs to a message, which workflow run a card stands for, and where a live
/// entity card opens.
public enum CompanionChatCardsLogic {
    // MARK: Attachments

    /// How the phone previews a file: an inline player, PDFKit, an image, or Quick Look for the rest.
    public enum MediaKind: Sendable, Equatable {
        case image, audio, video, pdf, other
    }

    private static let audioExtensions: Set<String> = ["mp3", "m4a", "aac", "wav", "aif", "aiff", "caf", "flac", "ogg", "opus"]
    private static let videoExtensions: Set<String> = ["mp4", "m4v", "mov", "webm"]

    /// The kind from the content type, falling back to the file extension when the type is generic
    /// (uploads from some browsers arrive as `application/octet-stream`).
    public static func mediaKind(contentType: String, filename: String) -> MediaKind {
        let type = contentType.lowercased().split(separator: ";").first.map { $0.trimmingCharacters(in: .whitespaces) } ?? ""
        if type.hasPrefix("image/") { return .image }
        if type.hasPrefix("audio/") { return .audio }
        if type.hasPrefix("video/") { return .video }
        if type == "application/pdf" { return .pdf }
        let ext = (filename as NSString).pathExtension.lowercased()
        if audioExtensions.contains(ext) { return .audio }
        if videoExtensions.contains(ext) { return .video }
        if ext == "pdf" { return .pdf }
        return .other
    }

    /// SF Symbol for a file card of `kind`.
    public static func symbol(for kind: MediaKind) -> String {
        switch kind {
        case .image: "photo"
        case .audio: "waveform"
        case .video: "film"
        case .pdf: "doc.richtext.fill"
        case .other: "doc.fill"
        }
    }

    /// A name safe to write in the app's cache: the server's filename can hold path separators or be
    /// empty, and AVPlayer and Quick Look pick their decoder from the extension, so one is kept or added.
    public static func localFilename(_ filename: String, fallbackStem: String, contentType: String) -> String {
        let forbidden = CharacterSet(charactersIn: "/\\:\0").union(.newlines).union(.controlCharacters)
        var cleaned = filename.components(separatedBy: forbidden).joined(separator: "_")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        while cleaned.hasPrefix(".") { cleaned.removeFirst() }
        if cleaned.isEmpty { cleaned = fallbackStem.isEmpty ? "file" : fallbackStem }
        if (cleaned as NSString).pathExtension.isEmpty, let ext = defaultExtension(contentType: contentType) {
            cleaned += ".\(ext)"
        }
        return String(cleaned.prefix(120))
    }

    private static func defaultExtension(contentType: String) -> String? {
        switch contentType.lowercased().split(separator: ";").first.map({ $0.trimmingCharacters(in: .whitespaces) }) ?? "" {
        case "application/pdf": "pdf"
        case "audio/mpeg": "mp3"
        case "audio/mp4", "audio/x-m4a", "audio/aac": "m4a"
        case "audio/wav", "audio/x-wav", "audio/wave": "wav"
        case "video/mp4": "mp4"
        case "video/quicktime": "mov"
        case "video/webm": "webm"
        case "image/png": "png"
        case "image/jpeg": "jpg"
        case "text/plain": "txt"
        case "text/markdown": "md"
        case "text/csv": "csv"
        case "application/json": "json"
        default: nil
        }
    }

    // MARK: Generated media

    /// Whether generated audio or video is still being made, so its card keeps polling.
    public static func isMediaInProgress(_ state: String) -> Bool {
        switch state.lowercased() {
        case "pending", "queued", "running": true
        default: false
        }
    }

    /// The chat's audio and videos that belong under `messageId`, oldest first as the API lists them.
    public static func media(for messageId: String, audios: [API.ChatAudio], videos: [API.ChatVideo]) -> (audios: [API.ChatAudio], videos: [API.ChatVideo]) {
        (audios.filter { $0.messageId == messageId }, videos.filter { $0.messageId == messageId })
    }

    /// Whether a chat's media list should be fetched again: never fetched, older than `interval`, or
    /// something in it is still being made and `pollInterval` passed.
    public static func mediaRefreshDue(lastLoaded: Date?, now: Date, anyInProgress: Bool, interval: TimeInterval = 8, pollInterval: TimeInterval = 3) -> Bool {
        guard let lastLoaded else { return true }
        let age = now.timeIntervalSince(lastLoaded)
        return age >= (anyInProgress ? pollInterval : interval)
    }

    // MARK: Workflow run cards

    /// The run a ```workflow-run card started: the one for this message, else the latest of that
    /// workflow in the chat (matching the desktop card).
    public static func matchingWorkflowRun(_ runs: [API.WorkflowRun], workflowID: String, messageId: String) -> API.WorkflowRun? {
        let wanted = workflowID.lowercased()
        let ofWorkflow = runs.filter { $0.workflowId?.lowercased() == wanted }
        return ofWorkflow.first { $0.messageId == messageId } ?? ofWorkflow.first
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
        if let href, let fromHref = destination(href: href) { return fromHref }
        guard let id, !id.isEmpty else { return nil }
        switch kind {
        case "artifact": return .knowledgePage(id: id)
        case "run": return .run(id: id)
        case "chat": return .chat(id: id)
        default: return nil
        }
    }

    private static func destination(href: String) -> EntityDestination? {
        let pathOnly = href.split(whereSeparator: { $0 == "?" || $0 == "#" }).first.map(String.init) ?? href
        let parts = pathOnly.split(separator: "/").map(String.init)
        guard parts.count == 2, !parts[1].isEmpty else { return nil }
        switch parts[0] {
        case "knowledge", "artifacts": return .knowledgePage(id: parts[1])
        case "runs": return .run(id: parts[1])
        case "chat": return .chat(id: parts[1])
        default: return nil
        }
    }
}

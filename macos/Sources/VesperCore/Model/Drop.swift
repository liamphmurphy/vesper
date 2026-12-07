import Foundation
import VesperClient

// Port of desktop/src/drop.ts: files dropped on the Dock icon or opened with Vesper. Mirrors the
// server's POST /api/v1/chat-attachments rules so the person hears about a file the server would
// refuse before anything uploads (the server still checks every upload).

public struct DroppedFile: Sendable, Equatable {
    public var path: String
    public var size: Int
    public var isFile: Bool
    public init(path: String, size: Int, isFile: Bool = true) {
        self.path = path
        self.size = size
        self.isFile = isFile
    }
}

public struct AcceptedFile: Sendable, Equatable {
    public var path: String
    public var name: String
    public var size: Int
    public var mime: String
}

public struct RejectedFile: Sendable, Equatable {
    public var name: String
    public var reason: String
}

public struct SendFilesInput: Sendable {
    /// "new" for a new chat (with personaId, or the default persona), or an existing chat id.
    public var target: String
    public var personaId: String?
    public var message: String?
    public var attachmentIds: [String]
    public init(target: String, personaId: String? = nil, message: String? = nil, attachmentIds: [String]) {
        self.target = target
        self.personaId = personaId
        self.message = message
        self.attachmentIds = attachmentIds
    }
}

public enum Drop {
    public static let maxAttachmentBytes = 25 * 1024 * 1024
    /// POST /chats/{id}/messages takes at most 5 attachment ids.
    public static let maxAttachmentsPerMessage = 5

    /// Extensions the server accepts, with the MIME type sent in the multipart part.
    public static let attachmentTypes: [String: String] = [
        ".pdf": "application/pdf", ".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg",
        ".gif": "image/gif", ".webp": "image/webp", ".txt": "text/plain", ".md": "text/markdown",
        ".markdown": "text/markdown", ".csv": "text/csv", ".json": "application/json", ".zip": "application/zip",
    ]

    public static func classifyDroppedFiles(_ files: [DroppedFile]) -> (accepted: [AcceptedFile], rejected: [RejectedFile]) {
        let rustFiles = files.map { ShBrDroppedFile(path: $0.path, size: Int64($0.size), isFile: $0.isFile) }
        let result = shBrDropClassifyFiles(files: rustFiles)
        return (
            result.accepted.map { AcceptedFile(path: $0.path, name: $0.name, size: Int($0.size), mime: $0.mime) },
            result.rejected.map { RejectedFile(name: $0.name, reason: $0.reason) }
        )
    }

    /// A filename safe inside a multipart Content-Disposition header.
    public static func safeMultipartFilename(_ name: String) -> String {
        shBrDropSafeMultipartFilename(name: name)
    }

    /// One file as multipart/form-data with a single `file` field.
    public static func buildMultipartBody(
        fileName: String, mime: String, data: Data, boundary: String = "----vesper\(UUID().uuidString.replacingOccurrences(of: "-", with: ""))"
    ) -> (body: Data, contentType: String) {
        let built = shBrDropBuildMultipartBody(fileName: fileName, mime: mime, data: data, boundary: boundary)
        return (built.body, built.contentType)
    }

    /// The API call that posts the uploaded files to a chat. Ids are validated; the person's text goes only in the JSON body.
    public static func buildSendFilesRequest(_ input: SendFilesInput) -> Result<APICall, CaptureError> {
        do {
            let call = try shBrDropBuildSendFilesRequest(
                target: input.target,
                personaId: input.personaId,
                message: input.message,
                attachmentIds: input.attachmentIds
            )
            let body = (try? JSONDecoder().decode(APIBody.self, from: Data(call.bodyJson.utf8))) ?? [:]
            return .success(APICall(method: call.method, path: call.path, body: body))
        } catch let ShBrError.Validation(message) {
            return .failure(CaptureError(message))
        } catch let ShBrError.Malformed(message) {
            return .failure(CaptureError(message))
        } catch {
            return .failure(CaptureError(error.localizedDescription))
        }
    }
}

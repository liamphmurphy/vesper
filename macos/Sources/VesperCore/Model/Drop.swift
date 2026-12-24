import Foundation
import VesperClient

// Port of desktop/src/drop.ts: files dropped on the Dock icon or opened with Vesper. Mirrors the
// server's POST /api/v1/chat-attachments rules so the person hears about a file the server would
// refuse before anything uploads (the server still checks every upload).

public enum Drop {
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

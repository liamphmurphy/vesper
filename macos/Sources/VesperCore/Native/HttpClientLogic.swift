import Foundation
import VesperClient

/// Pure domain logic for the native HTTP client (`VesperCore`).
public enum HttpClientLogic {
    public static let methods = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"]
    public static let maxHighlightBytes = 200_000

    // MARK: Methods & Drafts

    public static func toDraft(_ request: HttpRequest) -> HttpRequestDraft {
        HttpRequestDraft(
            folderId: request.folderId,
            name: request.name,
            method: request.method,
            url: request.url,
            params: request.params,
            headers: request.headers,
            auth: request.auth,
            bodyMode: request.bodyMode,
            body: request.body,
            bodyForm: request.bodyForm,
            timeoutMs: request.timeoutMs,
            followRedirects: request.followRedirects,
            sortOrder: request.sortOrder
        )
    }

    public static func isDirty(_ draft: HttpRequestDraft, comparedTo request: HttpRequest) -> Bool {
        draft != toDraft(request)
    }

    // MARK: Formatting & Status

    public static func formatBytes(_ bytes: Int) -> String {
        enTlHttpFormatBytes(bytes: Int64(bytes))
    }

    public static func statusTone(statusCode: Int, error: String?) -> String {
        enTlHttpStatusTone(statusCode: Int64(statusCode), error: error)
    }

    // MARK: Variable Interpolation Preview

    public typealias VariableResolution = EnTlHttpVariableResolution
}

extension EnTlHttpVariableResolution {
    public init(resolved: String) {
        self.init(resolved: resolved, unresolvedVariables: [], secretReferences: [], substitutedVariables: [:])
    }
}

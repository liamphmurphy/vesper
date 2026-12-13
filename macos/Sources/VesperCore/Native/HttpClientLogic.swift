import Foundation
import VesperClient

/// Pure domain logic for the native HTTP client (`VesperCore`).
public enum HttpClientLogic {
    public static let methods = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"]
    public static let maxHighlightBytes = 200_000
    public static let defaultTimeoutMs = 30_000
    public static let minTimeoutMs = 100
    public static let maxTimeoutMs = 120_000

    private static func rustKeyValue(_ kv: HttpKeyValue) -> EnTlHttpKeyValue {
        EnTlHttpKeyValue(key: kv.key, value: kv.value, enabled: kv.enabled)
    }

    private static func rustEnvVar(_ v: HttpEnvVar) -> EnTlHttpEnvVar {
        EnTlHttpEnvVar(key: v.key, value: v.value, secretHandle: v.secretHandle, enabled: v.enabled)
    }

    private static func rustFolder(_ f: HttpFolder) -> EnTlHttpFolderSummary {
        EnTlHttpFolderSummary(
            id: f.id,
            parentFolderId: f.parentFolderId,
            name: f.name,
            defaultAuthType: f.defaultAuth.type.rawValue,
            defaultHeaders: f.defaultHeaders.map(rustKeyValue),
            sortOrder: Int64(f.sortOrder)
        )
    }

    private static func rustRequest(_ r: HttpRequest) -> EnTlHttpRequestSummary {
        EnTlHttpRequestSummary(
            id: r.id,
            folderId: r.folderId,
            name: r.name,
            method: r.method,
            url: r.url,
            sortOrder: Int64(r.sortOrder)
        )
    }

    // MARK: Methods & Drafts

    public static func shortMethodLabel(_ method: String) -> String {
        enTlHttpMethodInfo(method: method).shortLabel
    }

    public static func methodTone(_ method: String) -> Tone {
        Tone(rawValue: enTlHttpMethodInfo(method: method).tone) ?? .neutral
    }

    public static func methodColorToken(_ method: String) -> String {
        enTlHttpMethodInfo(method: method).colorToken
    }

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

    public static func newRequestDraft(folderId: String?) -> HttpRequestDraft {
        HttpRequestDraft(
            folderId: folderId,
            name: "New Request",
            method: "GET",
            url: "{{base_url}}/",
            params: [],
            headers: [],
            auth: .inherit,
            bodyMode: .none,
            body: "",
            bodyForm: [],
            timeoutMs: defaultTimeoutMs,
            followRedirects: true,
            sortOrder: 0
        )
    }

    public static func clampTimeoutMs(_ ms: Int) -> Int {
        Int(enTlHttpClampTimeoutMs(ms: Int64(ms)))
    }

    public static func runTimeoutSeconds(timeoutMs: Int) -> TimeInterval {
        enTlHttpRunTimeoutSeconds(timeoutMs: Int64(timeoutMs))
    }

    // MARK: Auth & Header Inheritance

    public static func authLabel(_ type: HttpAuthType) -> String {
        enTlHttpAuthLabel(authType: type.rawValue)
    }

    public static func describeAuth(_ auth: HttpAuthConfig) -> String {
        authLabel(auth.type)
    }

    public struct InheritedAuthResolution: Sendable, Equatable {
        public var label: String
        public var sourceName: String
        public var fromWorkspace: Bool
        public var auth: HttpAuthConfig

        public init(label: String, sourceName: String, fromWorkspace: Bool, auth: HttpAuthConfig) {
            self.label = label
            self.sourceName = sourceName
            self.fromWorkspace = fromWorkspace
            self.auth = auth
        }
    }

    /// Walks folder parents safely (cycle-protected) up to the workspace's default auth.
    public static func resolveInheritedAuth(bundle: HttpWorkspaceBundle, folderId: String?) -> InheritedAuthResolution {
        let out = enTlHttpResolveInheritedAuth(
            workspaceName: bundle.workspace.name,
            workspaceAuthType: bundle.workspace.defaultAuth.type.rawValue,
            folders: bundle.folders.map(rustFolder),
            folderId: folderId
        )
        let folderAuth = out.folderId.flatMap { fid in
            bundle.folders.last(where: { $0.id == fid })?.defaultAuth
        }
        return InheritedAuthResolution(
            label: out.label,
            sourceName: out.sourceName,
            fromWorkspace: out.fromWorkspace,
            auth: out.fromWorkspace ? bundle.workspace.defaultAuth : (folderAuth ?? bundle.workspace.defaultAuth)
        )
    }

    /// Counts effective enabled headers inherited from the workspace and ancestor folders, matching
    /// the server's case-insensitive override rules (`rust/crates/vesper-http-comms/src/routes/customapps/httpclient.rs`).
    public static func inheritedEnabledHeaderCount(bundle: HttpWorkspaceBundle, folderId: String?) -> Int {
        Int(enTlHttpInheritedEnabledHeaderCount(
            workspaceHeaders: bundle.workspace.defaultHeaders.map(rustKeyValue),
            folders: bundle.folders.map(rustFolder),
            folderId: folderId
        ))
    }

    // MARK: Body Preview & Formatting

    public typealias HttpBodyPreview = EnTlHttpBodyPreview

    /// Pretty-prints valid JSON objects or arrays. Returns nil for invalid JSON or top-level primitives.
    public static func formatJSON(_ raw: String) -> String? {
        enTlHttpFormatJson(raw: raw)
    }

    public static func contentType(from headers: [String: [String]]) -> String? {
        enTlHttpContentType(headers: headers)
    }

    public static func formatBodyPreview(_ raw: String, contentType: String? = nil) -> HttpBodyPreview {
        enTlHttpFormatBodyPreview(raw: raw, contentType: contentType)
    }

    // MARK: Formatting & Status

    public static func formatBytes(_ bytes: Int) -> String {
        enTlHttpFormatBytes(bytes: Int64(bytes))
    }

    public static func statusTone(statusCode: Int, error: String?) -> String {
        enTlHttpStatusTone(statusCode: Int64(statusCode), error: error)
    }

    public static func statusBadgeText(statusCode: Int, statusText: String, error: String?) -> String {
        enTlHttpStatusBadgeText(statusCode: Int64(statusCode), statusText: statusText, error: error)
    }

    public static func envColorToken(_ color: HttpEnvColor) -> String {
        enTlHttpEnvColorToken(color: color.rawValue)
    }

    public static func defaultEnvColor(forName name: String) -> HttpEnvColor {
        HttpEnvColor(rawValue: enTlHttpDefaultEnvColor(name: name)) ?? .green
    }

    // MARK: Tree & Selection

    public struct HttpTreeRow: Sendable, Equatable, Identifiable {
        public enum Kind: Sendable, Equatable {
            case folder(HttpFolder, isCollapsed: Bool, childCount: Int)
            case request(HttpRequest)
        }

        public var id: String
        public var depth: Int
        public var kind: Kind

        public init(id: String, depth: Int, kind: Kind) {
            self.id = id
            self.depth = depth
            self.kind = kind
        }
    }

    public static func matchesFilter(_ request: HttpRequest, query: String) -> Bool {
        enTlHttpMatchesFilter(name: request.name, url: request.url, method: request.method, query: query)
    }

    public static func visibleTreeRows(
        bundle: HttpWorkspaceBundle,
        filter: String,
        collapsedFolders: Set<String>
    ) -> [HttpTreeRow] {
        let folderById = Dictionary(bundle.folders.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        let reqById = Dictionary(bundle.requests.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        let rows = enTlHttpVisibleTreeRows(
            folders: bundle.folders.map(rustFolder),
            requests: bundle.requests.map(rustRequest),
            filter: filter,
            collapsedFolders: Array(collapsedFolders)
        )
        return rows.compactMap { row in
            if row.kind == "folder", let folder = folderById[row.itemId] {
                return HttpTreeRow(
                    id: row.id,
                    depth: Int(row.depth),
                    kind: .folder(folder, isCollapsed: row.isCollapsed, childCount: Int(row.childCount))
                )
            }
            if row.kind == "request", let request = reqById[row.itemId] {
                return HttpTreeRow(id: row.id, depth: Int(row.depth), kind: .request(request))
            }
            return nil
        }
    }

    public static func effectiveWorkspaceId(
        workspaces: [HttpWorkspace],
        selectedId: String?,
        rememberedId: String?
    ) -> String? {
        enTlHttpEffectiveWorkspaceId(
            workspaceIds: workspaces.map(\.id),
            selectedId: selectedId,
            rememberedId: rememberedId
        )
    }

    public static func effectiveRequest(bundle: HttpWorkspaceBundle?, selectedRequestId: String?) -> HttpRequest? {
        guard let bundle,
              let id = enTlHttpEffectiveRequestId(requestIds: bundle.requests.map(\.id), selectedId: selectedRequestId)
        else { return nil }
        return bundle.requests.first(where: { $0.id == id })
    }

    // MARK: Variable Interpolation Preview

    public typealias VariableResolution = EnTlHttpVariableResolution

    public static func activeVariables(
        workspace: HttpWorkspace,
        activeEnvironment: HttpEnvironment?
    ) -> (plain: [String: String], secrets: [String: String]) {
        let out = enTlHttpActiveVariables(
            defaultVars: workspace.defaultVars.map(rustEnvVar),
            envVars: activeEnvironment?.variables.map(rustEnvVar)
        )
        return (out.plain, out.secrets)
    }

    public static func interpolatePreview(
        _ raw: String,
        workspace: HttpWorkspace,
        activeEnvironment: HttpEnvironment?
    ) -> VariableResolution {
        enTlHttpInterpolatePreview(
            raw: raw,
            defaultVars: workspace.defaultVars.map(rustEnvVar),
            envVars: activeEnvironment?.variables.map(rustEnvVar)
        )
    }
}

extension EnTlHttpVariableResolution {
    public init(resolved: String) {
        self.init(resolved: resolved, unresolvedVariables: [], secretReferences: [], substitutedVariables: [:])
    }
}

import Foundation
import VesperClient

// MARK: - Wire DTOs

fileprivate struct HttpStringReq: Encodable {
    let value: String
}

fileprivate struct HttpStringResp: Decodable {
    let value: String
}

fileprivate struct HttpOptStringResp: Decodable {
    let value: String?
}

fileprivate struct HttpIntReq: Encodable {
    let value: Int
}

fileprivate struct HttpIntResp: Decodable {
    let value: Int
}

fileprivate struct HttpFloatResp: Decodable {
    let value: Double
}

fileprivate struct HttpBoolResp: Decodable {
    let value: Bool
}

fileprivate struct HttpMethodInfoResp: Decodable {
    let shortLabel: String
    let tone: String
    let colorToken: String
}

fileprivate struct HttpFolderSummaryWire: Encodable {
    let id: String
    let parentFolderId: String?
    let name: String
    let defaultAuthType: String
    let defaultHeaders: [HttpKeyValue]
    let sortOrder: Int

    enum CodingKeys: String, CodingKey {
        case id, name
        case parentFolderId = "parent_folder_id"
        case defaultAuthType = "default_auth_type"
        case defaultHeaders = "default_headers"
        case sortOrder = "sort_order"
    }

    init(_ f: HttpFolder) {
        self.id = f.id
        self.parentFolderId = f.parentFolderId
        self.name = f.name
        self.defaultAuthType = f.defaultAuth.type.rawValue
        self.defaultHeaders = f.defaultHeaders
        self.sortOrder = f.sortOrder
    }
}

fileprivate struct HttpRequestSummaryWire: Encodable {
    let id: String
    let folderId: String?
    let name: String
    let method: String
    let url: String
    let sortOrder: Int

    enum CodingKeys: String, CodingKey {
        case id, name, method, url
        case folderId = "folder_id"
        case sortOrder = "sort_order"
    }

    init(_ r: HttpRequest) {
        self.id = r.id
        self.folderId = r.folderId
        self.name = r.name
        self.method = r.method
        self.url = r.url
        self.sortOrder = r.sortOrder
    }
}

fileprivate struct HttpInheritedAuthReq: Encodable {
    let workspaceName: String
    let workspaceAuthType: String
    let folders: [HttpFolderSummaryWire]
    let folderId: String?
}

fileprivate struct HttpInheritedAuthResp: Decodable {
    let label: String
    let sourceName: String
    let fromWorkspace: Bool
    let folderId: String?
}

fileprivate struct HttpInheritedHeadersReq: Encodable {
    let workspaceHeaders: [HttpKeyValue]
    let folders: [HttpFolderSummaryWire]
    let folderId: String?
}

fileprivate struct HttpContentTypeReq: Encodable {
    let headers: [String: [String]]
}

fileprivate struct HttpBodyPreviewReq: Encodable {
    let raw: String
    let contentType: String?
}

fileprivate struct HttpBodyPreviewWire: Decodable {
    let formatted: String
    let detectedKind: String
    let shikiLanguage: String?
    let isPrettyFormatted: Bool
}

fileprivate struct HttpStatusToneReq: Encodable {
    let statusCode: Int
    let error: String?
}

fileprivate struct HttpStatusBadgeReq: Encodable {
    let statusCode: Int
    let statusText: String
    let error: String?
}

fileprivate struct HttpMatchesFilterReq: Encodable {
    let name: String
    let url: String
    let method: String
    let query: String
}

fileprivate struct HttpTreeRowsReq: Encodable {
    let folders: [HttpFolderSummaryWire]
    let requests: [HttpRequestSummaryWire]
    let filter: String
    let collapsedFolders: [String]
}

fileprivate struct HttpTreeRowWire: Decodable {
    let id: String
    let depth: Int
    let kind: String
    let itemId: String
    let isCollapsed: Bool
    let childCount: Int
}

fileprivate struct HttpTreeRowsResp: Decodable {
    let rows: [HttpTreeRowWire]
}

fileprivate struct HttpEffectiveWsReq: Encodable {
    let workspaceIds: [String]
    let selectedId: String?
    let rememberedId: String?
}

fileprivate struct HttpEffectiveReqReq: Encodable {
    let requestIds: [String]
    let selectedId: String?
}

fileprivate struct HttpActiveVarsReq: Encodable {
    let defaultVars: [HttpEnvVar]
    let envVars: [HttpEnvVar]?
}

fileprivate struct HttpActiveVarsResp: Decodable {
    let plain: [String: String]
    let secrets: [String: String]
}

fileprivate struct HttpInterpolateReq: Encodable {
    let raw: String
    let defaultVars: [HttpEnvVar]
    let envVars: [HttpEnvVar]?
}

fileprivate struct HttpVarResolutionWire: Decodable {
    let resolved: String
    let unresolvedVariables: [String]
    let secretReferences: [String]
    let substitutedVariables: [String: String]
}

/// Pure domain logic for the native HTTP client (`VesperCore`).
public enum HttpClientLogic {
    public static let methods = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"]
    public static let maxHighlightBytes = 200_000
    public static let defaultTimeoutMs = 30_000
    public static let minTimeoutMs = 100
    public static let maxTimeoutMs = 120_000

    // MARK: Methods & Drafts

    private static func methodInfo(_ method: String) -> HttpMethodInfoResp {
        let json = enToolsCall(
            op: "http.method_info",
            inputJson: RustBridge.encode(HttpStringReq(value: method))
        )
        return RustBridge.decode(
            HttpMethodInfoResp.self,
            from: json,
            fallback: HttpMethodInfoResp(shortLabel: method.uppercased(), tone: "neutral", colorToken: "text-secondary")
        )
    }

    public static func shortMethodLabel(_ method: String) -> String {
        methodInfo(method).shortLabel
    }

    public static func methodTone(_ method: String) -> Tone {
        Tone(rawValue: methodInfo(method).tone) ?? .neutral
    }

    public static func methodColorToken(_ method: String) -> String {
        methodInfo(method).colorToken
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
        let json = enToolsCall(
            op: "http.clamp_timeout_ms",
            inputJson: RustBridge.encode(HttpIntReq(value: ms))
        )
        return RustBridge.decode(HttpIntResp.self, from: json)?.value ?? defaultTimeoutMs
    }

    public static func runTimeoutSeconds(timeoutMs: Int) -> TimeInterval {
        let json = enToolsCall(
            op: "http.run_timeout_seconds",
            inputJson: RustBridge.encode(HttpIntReq(value: timeoutMs))
        )
        return RustBridge.decode(HttpFloatResp.self, from: json)?.value ?? 45.0
    }

    // MARK: Auth & Header Inheritance

    public static func authLabel(_ type: HttpAuthType) -> String {
        let json = enToolsCall(
            op: "http.auth_label",
            inputJson: RustBridge.encode(HttpStringReq(value: type.rawValue))
        )
        return RustBridge.decode(HttpStringResp.self, from: json)?.value ?? "No auth"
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
        let req = HttpInheritedAuthReq(
            workspaceName: bundle.workspace.name,
            workspaceAuthType: bundle.workspace.defaultAuth.type.rawValue,
            folders: bundle.folders.map(HttpFolderSummaryWire.init),
            folderId: folderId
        )
        let json = enToolsCall(op: "http.resolve_inherited_auth", inputJson: RustBridge.encode(req))
        if let resp = RustBridge.decode(HttpInheritedAuthResp.self, from: json) {
            let folderAuth = resp.folderId.flatMap { fid in
                bundle.folders.last(where: { $0.id == fid })?.defaultAuth
            }
            return InheritedAuthResolution(
                label: resp.label,
                sourceName: resp.sourceName,
                fromWorkspace: resp.fromWorkspace,
                auth: resp.fromWorkspace ? bundle.workspace.defaultAuth : (folderAuth ?? bundle.workspace.defaultAuth)
            )
        }
        return InheritedAuthResolution(
            label: "Workspace \"\(bundle.workspace.name)\" (\(describeAuth(bundle.workspace.defaultAuth)))",
            sourceName: bundle.workspace.name,
            fromWorkspace: true,
            auth: bundle.workspace.defaultAuth
        )
    }

    /// Counts effective enabled headers inherited from the workspace and ancestor folders, matching
    /// the server's case-insensitive override rules (`ResolveInheritance` in runner.go).
    public static func inheritedEnabledHeaderCount(bundle: HttpWorkspaceBundle, folderId: String?) -> Int {
        let req = HttpInheritedHeadersReq(
            workspaceHeaders: bundle.workspace.defaultHeaders,
            folders: bundle.folders.map(HttpFolderSummaryWire.init),
            folderId: folderId
        )
        let json = enToolsCall(op: "http.inherited_enabled_header_count", inputJson: RustBridge.encode(req))
        return RustBridge.decode(HttpIntResp.self, from: json)?.value ?? 0
    }

    // MARK: Body Preview & Formatting

    public struct HttpBodyPreview: Sendable, Equatable {
        public var formatted: String
        public var detectedKind: String
        public var shikiLanguage: String?
        public var isPrettyFormatted: Bool

        public init(formatted: String, detectedKind: String, shikiLanguage: String?, isPrettyFormatted: Bool) {
            self.formatted = formatted
            self.detectedKind = detectedKind
            self.shikiLanguage = shikiLanguage
            self.isPrettyFormatted = isPrettyFormatted
        }
    }

    /// Pretty-prints valid JSON objects or arrays. Returns nil for invalid JSON or top-level primitives.
    public static func formatJSON(_ raw: String) -> String? {
        let json = enToolsCall(
            op: "http.format_json",
            inputJson: RustBridge.encode(HttpStringReq(value: raw))
        )
        return RustBridge.decode(HttpOptStringResp.self, from: json)?.value
    }

    public static func contentType(from headers: [String: [String]]) -> String? {
        let json = enToolsCall(
            op: "http.content_type",
            inputJson: RustBridge.encode(HttpContentTypeReq(headers: headers))
        )
        return RustBridge.decode(HttpOptStringResp.self, from: json)?.value
    }

    public static func formatBodyPreview(_ raw: String, contentType: String? = nil) -> HttpBodyPreview {
        let json = enToolsCall(
            op: "http.format_body_preview",
            inputJson: RustBridge.encode(HttpBodyPreviewReq(raw: raw, contentType: contentType))
        )
        if let wire = RustBridge.decode(HttpBodyPreviewWire.self, from: json) {
            return HttpBodyPreview(
                formatted: wire.formatted,
                detectedKind: wire.detectedKind,
                shikiLanguage: wire.shikiLanguage,
                isPrettyFormatted: wire.isPrettyFormatted
            )
        }
        return HttpBodyPreview(formatted: raw, detectedKind: "text", shikiLanguage: nil, isPrettyFormatted: false)
    }

    // MARK: Formatting & Status

    public static func formatBytes(_ bytes: Int) -> String {
        let json = enToolsCall(
            op: "http.format_bytes",
            inputJson: RustBridge.encode(HttpIntReq(value: bytes))
        )
        return RustBridge.decode(HttpStringResp.self, from: json)?.value ?? "0 B"
    }

    public static func statusTone(statusCode: Int, error: String?) -> String {
        let json = enToolsCall(
            op: "http.status_tone",
            inputJson: RustBridge.encode(HttpStatusToneReq(statusCode: statusCode, error: error))
        )
        return RustBridge.decode(HttpStringResp.self, from: json)?.value ?? "neutral"
    }

    public static func statusBadgeText(statusCode: Int, statusText: String, error: String?) -> String {
        let json = enToolsCall(
            op: "http.status_badge_text",
            inputJson: RustBridge.encode(HttpStatusBadgeReq(statusCode: statusCode, statusText: statusText, error: error))
        )
        return RustBridge.decode(HttpStringResp.self, from: json)?.value ?? "—"
    }

    public static func envColorToken(_ color: HttpEnvColor) -> String {
        let json = enToolsCall(
            op: "http.env_color_token",
            inputJson: RustBridge.encode(HttpStringReq(value: color.rawValue))
        )
        return RustBridge.decode(HttpStringResp.self, from: json)?.value ?? "text-tertiary"
    }

    public static func defaultEnvColor(forName name: String) -> HttpEnvColor {
        let json = enToolsCall(
            op: "http.default_env_color",
            inputJson: RustBridge.encode(HttpStringReq(value: name))
        )
        let raw = RustBridge.decode(HttpStringResp.self, from: json)?.value ?? "green"
        return HttpEnvColor(rawValue: raw) ?? .green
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
        let req = HttpMatchesFilterReq(name: request.name, url: request.url, method: request.method, query: query)
        let json = enToolsCall(op: "http.matches_filter", inputJson: RustBridge.encode(req))
        return RustBridge.decode(HttpBoolResp.self, from: json)?.value ?? true
    }

    public static func visibleTreeRows(
        bundle: HttpWorkspaceBundle,
        filter: String,
        collapsedFolders: Set<String>
    ) -> [HttpTreeRow] {
        let folderById = Dictionary(bundle.folders.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        let reqById = Dictionary(bundle.requests.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        let req = HttpTreeRowsReq(
            folders: bundle.folders.map(HttpFolderSummaryWire.init),
            requests: bundle.requests.map(HttpRequestSummaryWire.init),
            filter: filter,
            collapsedFolders: Array(collapsedFolders)
        )
        let json = enToolsCall(op: "http.visible_tree_rows", inputJson: RustBridge.encode(req))
        guard let resp = RustBridge.decode(HttpTreeRowsResp.self, from: json) else { return [] }
        return resp.rows.compactMap { row in
            if row.kind == "folder", let folder = folderById[row.itemId] {
                return HttpTreeRow(
                    id: row.id,
                    depth: row.depth,
                    kind: .folder(folder, isCollapsed: row.isCollapsed, childCount: row.childCount)
                )
            }
            if row.kind == "request", let request = reqById[row.itemId] {
                return HttpTreeRow(id: row.id, depth: row.depth, kind: .request(request))
            }
            return nil
        }
    }

    public static func effectiveWorkspaceId(
        workspaces: [HttpWorkspace],
        selectedId: String?,
        rememberedId: String?
    ) -> String? {
        let req = HttpEffectiveWsReq(
            workspaceIds: workspaces.map(\.id),
            selectedId: selectedId,
            rememberedId: rememberedId
        )
        let json = enToolsCall(op: "http.effective_workspace_id", inputJson: RustBridge.encode(req))
        return RustBridge.decode(HttpOptStringResp.self, from: json)?.value
    }

    public static func effectiveRequest(bundle: HttpWorkspaceBundle?, selectedRequestId: String?) -> HttpRequest? {
        guard let bundle else { return nil }
        let req = HttpEffectiveReqReq(
            requestIds: bundle.requests.map(\.id),
            selectedId: selectedRequestId
        )
        let json = enToolsCall(op: "http.effective_request_id", inputJson: RustBridge.encode(req))
        guard let id = RustBridge.decode(HttpOptStringResp.self, from: json)?.value else { return nil }
        return bundle.requests.first(where: { $0.id == id })
    }

    // MARK: Variable Interpolation Preview

    public struct VariableResolution: Sendable, Equatable {
        public var resolved: String
        public var unresolvedVariables: [String]
        public var secretReferences: [String]
        public var substitutedVariables: [String: String]

        public init(
            resolved: String,
            unresolvedVariables: [String] = [],
            secretReferences: [String] = [],
            substitutedVariables: [String: String] = [:]
        ) {
            self.resolved = resolved
            self.unresolvedVariables = unresolvedVariables
            self.secretReferences = secretReferences
            self.substitutedVariables = substitutedVariables
        }
    }

    public static func activeVariables(
        workspace: HttpWorkspace,
        activeEnvironment: HttpEnvironment?
    ) -> (plain: [String: String], secrets: [String: String]) {
        let req = HttpActiveVarsReq(
            defaultVars: workspace.defaultVars,
            envVars: activeEnvironment?.variables
        )
        let json = enToolsCall(op: "http.active_variables", inputJson: RustBridge.encode(req))
        if let resp = RustBridge.decode(HttpActiveVarsResp.self, from: json) {
            return (resp.plain, resp.secrets)
        }
        return ([:], [:])
    }

    public static func interpolatePreview(
        _ raw: String,
        workspace: HttpWorkspace,
        activeEnvironment: HttpEnvironment?
    ) -> VariableResolution {
        let req = HttpInterpolateReq(
            raw: raw,
            defaultVars: workspace.defaultVars,
            envVars: activeEnvironment?.variables
        )
        let json = enToolsCall(op: "http.interpolate_preview", inputJson: RustBridge.encode(req))
        if let wire = RustBridge.decode(HttpVarResolutionWire.self, from: json) {
            return VariableResolution(
                resolved: wire.resolved,
                unresolvedVariables: wire.unresolvedVariables,
                secretReferences: wire.secretReferences,
                substitutedVariables: wire.substitutedVariables
            )
        }
        return VariableResolution(resolved: raw)
    }
}

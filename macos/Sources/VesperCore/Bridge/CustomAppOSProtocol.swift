import Foundation
import VesperClient

/// Constants and strict bounds for the narrow Custom App macOS OS capability bridge.
public enum CustomAppOSLimits {
    public static let protocolVersion = 1
    public static let handlerName = "vesperCustomAppOS"
    public static let eventName = "vesper-custom-app-os"

    public static let maxRequestIdChars = 128
    public static let maxNotifyTitleChars = 120
    public static let maxNotifySubtitleChars = 120
    public static let maxNotifyBodyChars = 500
    public static let maxClipboardBytes = 1_000_000
    public static let maxPickerTitleChars = 120
    public static let maxPickerExtensions = 20
    public static let maxPickedFiles = 5
    public static let maxPickedFileBytes = 2 * 1024 * 1024
    public static let maxPickedTotalBytes = 5 * 1024 * 1024
    public static let maxInlineTextBytes = 512 * 1024
}

public enum CustomAppOSCapability: String, Codable, Sendable, Hashable, CaseIterable {
    case notifications = "os.notifications"
    case clipboard = "os.clipboard"
    case filePicker = "os.file_picker"

    fileprivate var rust: ShBrCustomAppOsCapability {
        switch self {
        case .notifications: .notifications
        case .clipboard: .clipboard
        case .filePicker: .filePicker
        }
    }

    fileprivate init(rust: ShBrCustomAppOsCapability) {
        switch rust {
        case .notifications: self = .notifications
        case .clipboard: self = .clipboard
        case .filePicker: self = .filePicker
        }
    }

    public var label: String {
        shBrCustomAppOsCapabilityLabel(capability: rust)
    }

    public var hint: String {
        shBrCustomAppOsCapabilityHint(capability: rust)
    }
}

public enum CustomAppOSAction: String, Codable, Sendable, Hashable {
    case notify = "notify"
    case clipboardRead = "clipboard.read"
    case clipboardWrite = "clipboard.write"
    case filePicker = "filePicker"

    fileprivate var rust: ShBrCustomAppOsAction {
        switch self {
        case .notify: .notify
        case .clipboardRead: .clipboardRead
        case .clipboardWrite: .clipboardWrite
        case .filePicker: .filePicker
        }
    }

    fileprivate init(rust: ShBrCustomAppOsAction) {
        switch rust {
        case .notify: self = .notify
        case .clipboardRead: self = .clipboardRead
        case .clipboardWrite: self = .clipboardWrite
        case .filePicker: self = .filePicker
        }
    }

    public var capability: CustomAppOSCapability {
        CustomAppOSCapability(rust: shBrCustomAppOsActionCapability(action: rust))
    }
}

public enum CustomAppOSRequestError: Error, Sendable, Equatable {
    case malformed(String)
}

/// Decoded and sanitized request from the trusted Vesper Custom App host page to the native OS bridge.
public struct CustomAppOSRequest: Sendable, Equatable {
    public var requestId: String
    public var slug: String
    public var action: CustomAppOSAction
    public var approved: Bool
    public var title: String?
    public var subtitle: String?
    public var body: String?
    public var silent: Bool
    public var text: String?
    public var multiple: Bool
    public var extensions: [String]

    public init(
        requestId: String,
        slug: String,
        action: CustomAppOSAction,
        approved: Bool = false,
        title: String? = nil,
        subtitle: String? = nil,
        body: String? = nil,
        silent: Bool = false,
        text: String? = nil,
        multiple: Bool = false,
        extensions: [String] = []
    ) {
        self.requestId = requestId
        self.slug = slug
        self.action = action
        self.approved = approved
        self.title = title
        self.subtitle = subtitle
        self.body = body
        self.silent = silent
        self.text = text
        self.multiple = multiple
        self.extensions = extensions
    }

    fileprivate var rust: ShBrCustomAppOsRequest {
        ShBrCustomAppOsRequest(
            requestId: requestId,
            slug: slug,
            action: action.rust,
            approved: approved,
            title: title,
            subtitle: subtitle,
            body: body,
            silent: silent,
            text: text,
            multiple: multiple,
            extensions: extensions
        )
    }

    fileprivate init(rust: ShBrCustomAppOsRequest) {
        self.requestId = rust.requestId
        self.slug = rust.slug
        self.action = CustomAppOSAction(rust: rust.action)
        self.approved = rust.approved
        self.title = rust.title
        self.subtitle = rust.subtitle
        self.body = rust.body
        self.silent = rust.silent
        self.text = rust.text
        self.multiple = rust.multiple
        self.extensions = rust.extensions
    }

    public static func decode(fromJSONObject object: Any) throws -> CustomAppOSRequest {
        guard JSONSerialization.isValidJSONObject(object) else {
            throw CustomAppOSRequestError.malformed("not a JSON object")
        }
        let data = try JSONSerialization.data(withJSONObject: object)
        let json = String(decoding: data, as: UTF8.self)
        do {
            return CustomAppOSRequest(rust: try shBrCustomAppOsDecodeRequest(json: json))
        } catch let ShBrError.Malformed(message) {
            throw CustomAppOSRequestError.malformed(message)
        } catch let ShBrError.Validation(message) {
            throw CustomAppOSRequestError.malformed(message)
        } catch {
            throw CustomAppOSRequestError.malformed(error.localizedDescription)
        }
    }
}

public struct CustomAppOSResponse: Codable, Sendable, Equatable {
    public var v: Int
    public var requestId: String
    public var ok: Bool
    public var data: JSONValue?
    public var error: String?
    public var approvalRequired: Bool?
    public var capability: String?
    public var summary: String?

    public init(
        v: Int = CustomAppOSLimits.protocolVersion,
        requestId: String,
        ok: Bool,
        data: JSONValue? = nil,
        error: String? = nil,
        approvalRequired: Bool? = nil,
        capability: String? = nil,
        summary: String? = nil
    ) {
        self.v = v
        self.requestId = requestId
        self.ok = ok
        self.data = data
        self.error = error
        self.approvalRequired = approvalRequired
        self.capability = capability
        self.summary = summary
    }

    public static func success(requestId: String, data: JSONValue) -> CustomAppOSResponse {
        CustomAppOSResponse(requestId: requestId, ok: true, data: data)
    }

    public static func failure(requestId: String, error: String) -> CustomAppOSResponse {
        CustomAppOSResponse(requestId: requestId, ok: false, error: error)
    }

    public static func approvalRequired(requestId: String, capability: CustomAppOSCapability, summary: String) -> CustomAppOSResponse {
        CustomAppOSResponse(
            requestId: requestId,
            ok: false,
            error: "capability \(capability.rawValue) requires approval",
            approvalRequired: true,
            capability: capability.rawValue,
            summary: summary
        )
    }

    public func toJSONObject() throws -> Any {
        let encoded = try JSONEncoder().encode(self)
        return try JSONSerialization.jsonObject(with: encoded)
    }
}

public enum CustomAppOSDecision: Sendable, Equatable {
    case allow
    case requireApproval(capability: CustomAppOSCapability, summary: String)
    case deny(message: String)
}

/// Pure permission and boundary enforcement for native macOS Custom App capabilities.
public enum CustomAppOSPolicy {
    /// Extracts the custom app slug from an `/apps/<slug>` URL path, rejecting reserved slugs or nested paths.
    public static func customAppSlug(from url: URL?) -> String? {
        guard let url else { return nil }
        return shBrCustomAppOsSlugFromPath(path: url.path)
    }

    /// Confirms that the requesting web view's current URL is actually `/apps/<slug>`.
    public static func urlMatchesSlug(_ url: URL?, slug: String) -> Bool {
        shBrCustomAppOsUrlMatchesSlug(path: url?.path, slug: slug)
    }

    /// Effective mode for an OS capability; defaults closed to `.denied`.
    public static func effectiveMode(
        capabilities: API.CustomAppCapabilities,
        capability: CustomAppOSCapability
    ) -> API.CustomAppCapabilityMode {
        capabilities[capability.rawValue] ?? .denied
    }

    /// Server-authoritative capability check. `.denied` (and unknown modes) always fail closed, even when `approved == true`.
    public static func evaluate(
        slug: String,
        capabilities: API.CustomAppCapabilities,
        request: CustomAppOSRequest
    ) -> CustomAppOSDecision {
        let rawCaps = capabilities.mapValues(\.rawValue)
        switch shBrCustomAppOsEvaluate(slug: slug, capabilities: rawCaps, request: request.rust) {
        case .allow:
            return .allow
        case .requireApproval(let capability, let summary):
            return .requireApproval(capability: CustomAppOSCapability(rust: capability), summary: summary)
        case .deny(let message):
            return .deny(message: message)
        }
    }

    public static func approvalSummary(for request: CustomAppOSRequest) -> String {
        shBrCustomAppOsApprovalSummary(request: request.rust)
    }

    public static func sanitizeExtensions(_ raw: [String]) -> [String] {
        shBrCustomAppOsSanitizeExtensions(raw: raw)
    }

    /// Serializes one picked file with bounded inline UTF-8 text (never exposing host filesystem paths).
    public static func encodePickedFile(name: String, data: Data, contentType: String) -> JSONValue {
        let json = shBrCustomAppOsEncodePickedFile(name: name, data: data, contentType: contentType)
        if let decoded = try? JSONDecoder().decode(JSONValue.self, from: Data(json.utf8)) {
            return decoded
        }
        return .object([:])
    }
}

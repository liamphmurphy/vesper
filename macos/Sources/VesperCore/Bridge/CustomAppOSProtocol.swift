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

public typealias CustomAppOSCapability = ShBrCustomAppOsCapability

extension ShBrCustomAppOsCapability: RawRepresentable, Codable, CaseIterable {
    public static let allCases: [ShBrCustomAppOsCapability] = [.notifications, .clipboard, .filePicker]

    public var rawValue: String {
        switch self {
        case .notifications: "os.notifications"
        case .clipboard: "os.clipboard"
        case .filePicker: "os.file_picker"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "os.notifications": self = .notifications
        case "os.clipboard": self = .clipboard
        case "os.file_picker": self = .filePicker
        default: return nil
        }
    }

    public var label: String {
        shBrCustomAppOsCapabilityLabel(capability: self)
    }

    public var hint: String {
        shBrCustomAppOsCapabilityHint(capability: self)
    }
}

public typealias CustomAppOSAction = ShBrCustomAppOsAction

extension ShBrCustomAppOsAction: RawRepresentable, Codable {
    public var rawValue: String {
        switch self {
        case .notify: "notify"
        case .clipboardRead: "clipboard.read"
        case .clipboardWrite: "clipboard.write"
        case .filePicker: "filePicker"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "notify": self = .notify
        case "clipboard.read": self = .clipboardRead
        case "clipboard.write": self = .clipboardWrite
        case "filePicker": self = .filePicker
        default: return nil
        }
    }

    public var capability: CustomAppOSCapability {
        shBrCustomAppOsActionCapability(action: self)
    }
}

public enum CustomAppOSRequestError: Error, Sendable, Equatable {
    case malformed(String)
}

/// Decoded and sanitized request from the trusted Vesper Custom App host page to the native OS bridge.
public typealias CustomAppOSRequest = ShBrCustomAppOsRequest

extension ShBrCustomAppOsRequest {
    public static func decode(fromJSONObject object: Any) throws -> CustomAppOSRequest {
        guard JSONSerialization.isValidJSONObject(object) else {
            throw CustomAppOSRequestError.malformed("not a JSON object")
        }
        let data = try JSONSerialization.data(withJSONObject: object)
        let json = String(decoding: data, as: UTF8.self)
        do {
            return try shBrCustomAppOsDecodeRequest(json: json)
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

public typealias CustomAppOSDecision = ShBrCustomAppOsDecision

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
        shBrCustomAppOsEvaluate(slug: slug, capabilities: capabilities.mapValues(\.rawValue), request: request)
    }

    public static func approvalSummary(for request: CustomAppOSRequest) -> String {
        shBrCustomAppOsApprovalSummary(request: request)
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

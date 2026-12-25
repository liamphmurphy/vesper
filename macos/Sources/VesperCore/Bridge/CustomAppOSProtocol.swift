import Foundation
import VesperClient

public typealias CustomAppOSCapability = ShBrCustomAppOsCapability

extension ShBrCustomAppOsCapability: RawRepresentable, Codable {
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

extension CustomAppOSResponse {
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
}


import Foundation
import VesperClient

/// Errors raised while decoding a pairing QR URI or pairing with a Mac.
public enum CompanionPairingError: Error, Equatable, Sendable {
    case invalidURI
    case unsupportedVersion(Int)
    case missingData
    case invalidFingerprint
    case noEndpoints
    case pairingFailed(String)

    public var userMessage: String {
        ccCompPairingErrorMessage(error: rustError)
    }

    private var rustError: CcCompPairingError {
        switch self {
        case .invalidURI: .InvalidUri
        case .unsupportedVersion(let v): .UnsupportedVersion(version: Int64(v))
        case .missingData: .MissingData
        case .invalidFingerprint: .InvalidFingerprint
        case .noEndpoints: .NoEndpoints
        case .pairingFailed(let msg): .PairingFailed(message: msg)
        }
    }

    fileprivate init(_ rust: CcCompPairingError) {
        switch rust {
        case .InvalidUri: self = .invalidURI
        case .UnsupportedVersion(let version): self = .unsupportedVersion(Int(version))
        case .MissingData: self = .missingData
        case .InvalidFingerprint: self = .invalidFingerprint
        case .NoEndpoints: self = .noEndpoints
        case .PairingFailed(let message): self = .pairingFailed(message)
        }
    }
}

/// JSON payload encoded inside `vesper-pair://v1?data=<base64url-json>`.
extension CompanionPairingPayload {
    public static func decode(uri: String) throws -> CompanionPairingPayload {
        do {
            let decoded = try ccCompDecodePairingUri(uri: uri)
            return CompanionPairingPayload(
                v: Int(decoded.v),
                name: decoded.name,
                port: Int(decoded.port),
                certSHA256: decoded.certSha256,
                code: decoded.code,
                lanHosts: decoded.lanHosts,
                tailscaleHosts: decoded.tailscaleHosts,
                bonjourService: decoded.bonjourService
            )
        } catch let err as CcCompPairingError {
            throw CompanionPairingError(err)
        }
    }
    public func encodeURI() throws -> String {
        do {
            return try ccCompEncodePairingUri(payload: CcCompPairingPayload(
                v: Int64(v),
                name: name,
                port: Int64(port),
                certSha256: certSHA256,
                code: code,
                lanHosts: lanHosts,
                tailscaleHosts: tailscaleHosts,
                bonjourService: bonjourService
            ))
        } catch let err as CcCompPairingError {
            throw CompanionPairingError(err)
        }
    }
}

/// Persisted metadata for a paired Mac (the bearer token itself lives in Keychain).

public typealias CompanionTransportKind = CcCompTransportKind

extension CcCompTransportKind: RawRepresentable, Codable {
    public var rawValue: String {
        switch self {
        case .lan: "lan"
        case .tailscale: "tailscale"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "lan": self = .lan
        case "tailscale": self = .tailscale
        default: return nil
        }
    }

    public var displayName: String {
        ccCompTransportDisplayName(kind: self)
    }
}

extension CcCompApiCall {
    var apiCall: APICall {
        let body = (try? JSONDecoder().decode(APIBody.self, from: Data(bodyJson.utf8))) ?? [:]
        return APICall(method: method, path: path, body: body)
    }
}

public enum CompanionConnectionState: Sendable, Equatable {
    case unpaired
    case connecting
    case connected(CompanionTransportKind, URL)
    case unreachable(String)

    public var isConnected: Bool {
        if case .connected = self { return true }
        return false
    }
}

// MARK: - Server API DTOs



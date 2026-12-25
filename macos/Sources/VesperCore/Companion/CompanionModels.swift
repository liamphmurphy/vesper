import Foundation
import VesperClient

/// Errors raised while decoding a pairing QR URI, or pairing or signing in to a server.
public enum CompanionPairingError: Error, Equatable, Sendable {
    case invalidURI
    case unsupportedVersion(Int)
    case missingData
    case invalidFingerprint
    case noEndpoints
    case invalidServerURL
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
        case .invalidServerURL: .InvalidServerUrl
        case .pairingFailed(let msg): .PairingFailed(message: msg)
        }
    }

    init(_ rust: CcCompPairingError) {
        switch rust {
        case .InvalidUri: self = .invalidURI
        case .UnsupportedVersion(let version): self = .unsupportedVersion(Int(version))
        case .MissingData: self = .missingData
        case .InvalidFingerprint: self = .invalidFingerprint
        case .NoEndpoints: self = .noEndpoints
        case .InvalidServerUrl: self = .invalidServerURL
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
                bonjourService: decoded.bonjourService,
                serverURL: decoded.serverUrl.isEmpty ? nil : decoded.serverUrl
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
                bonjourService: bonjourService,
                serverUrl: serverURL ?? ""
            ))
        } catch let err as CcCompPairingError {
            throw CompanionPairingError(err)
        }
    }
}

/// Normalizes a typed server address to the HTTPS origin the app connects to.
public enum CompanionServerAddress {
    public static func normalize(_ raw: String) throws -> URL {
        do {
            let normalized = try ccCompNormalizeServerUrl(raw: raw)
            guard let url = URL(string: normalized) else { throw CompanionPairingError.invalidServerURL }
            return url
        } catch let err as CcCompPairingError {
            throw CompanionPairingError(err)
        }
    }
}

/// Persisted metadata for a paired server (the bearer token itself lives in Keychain).

public typealias CompanionTransportKind = CcCompTransportKind

extension CcCompTransportKind: RawRepresentable, Codable {
    public var rawValue: String {
        switch self {
        case .lan: "lan"
        case .tailscale: "tailscale"
        case .server: "server"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "lan": self = .lan
        case "tailscale": self = .tailscale
        case "server": self = .server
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



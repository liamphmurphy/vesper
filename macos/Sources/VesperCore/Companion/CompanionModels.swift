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
public struct CompanionPairingPayload: Codable, Sendable, Equatable {
    public var v: Int
    public var name: String
    public var port: Int
    public var certSHA256: String
    public var code: String
    public var lanHosts: [String]
    public var tailscaleHosts: [String]
    public var bonjourService: String

    enum CodingKeys: String, CodingKey {
        case v, name, port, code
        case certSHA256 = "cert_sha256"
        case lanHosts = "lan_hosts"
        case tailscaleHosts = "tailscale_hosts"
        case bonjourService = "bonjour_service"
    }

    public init(
        v: Int = 1,
        name: String,
        port: Int,
        certSHA256: String,
        code: String,
        lanHosts: [String],
        tailscaleHosts: [String],
        bonjourService: String = "_vesper._tcp"
    ) {
        self.v = v
        self.name = name
        self.port = port
        self.certSHA256 = certSHA256
        self.code = code
        self.lanHosts = lanHosts
        self.tailscaleHosts = tailscaleHosts
        self.bonjourService = bonjourService
    }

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

    static func base64URLEncode(_ data: Data) -> String {
        data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    static func base64URLDecode(_ string: String) -> Data? {
        var b64 = string
            .replacingOccurrences(of: "-", with: "+")
            .replacingOccurrences(of: "_", with: "/")
        let pad = (4 - b64.count % 4) % 4
        if pad > 0 { b64 += String(repeating: "=", count: pad) }
        return Data(base64Encoded: b64)
    }
}

/// Persisted metadata for a paired Mac (the bearer token itself lives in Keychain).
public struct CompanionPairedHost: Codable, Sendable, Equatable {
    public var deviceId: String
    public var deviceName: String
    public var hostName: String
    public var port: Int
    public var certSHA256: String
    public var lanHosts: [String]
    public var tailscaleHosts: [String]
    public var bonjourService: String

    public init(
        deviceId: String,
        deviceName: String,
        hostName: String,
        port: Int,
        certSHA256: String,
        lanHosts: [String],
        tailscaleHosts: [String],
        bonjourService: String = "_vesper._tcp"
    ) {
        self.deviceId = deviceId
        self.deviceName = deviceName
        self.hostName = hostName
        self.port = port
        self.certSHA256 = certSHA256
        self.lanHosts = lanHosts
        self.tailscaleHosts = tailscaleHosts
        self.bonjourService = bonjourService
    }
}

public enum CompanionTransportKind: String, Sendable, Equatable, Codable {
    case lan
    case tailscale

    public var displayName: String {
        ccCompTransportDisplayName(kind: self == .lan ? .lan : .tailscale)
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

public struct CompanionDeviceInfo: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var name: String
    public var platform: String
    public var createdAt: String
    public var lastUsedAt: String

    enum CodingKeys: String, CodingKey {
        case id, name, platform
        case createdAt = "created_at"
        case lastUsedAt = "last_used_at"
    }
}

public struct CompanionStatusResponse: Codable, Sendable, Equatable {
    public var enabled: Bool
    public var port: Int
    public var hostName: String
    public var bonjourService: String
    public var certFingerprint: String
    public var lanAddresses: [String]
    public var tailscaleAddresses: [String]
    public var tailscaleDNS: String?
    public var devices: [CompanionDeviceInfo]

    enum CodingKeys: String, CodingKey {
        case enabled, port, devices
        case hostName = "host_name"
        case bonjourService = "bonjour_service"
        case certFingerprint = "cert_fingerprint"
        case lanAddresses = "lan_addresses"
        case tailscaleAddresses = "tailscale_addresses"
        case tailscaleDNS = "tailscale_dns"
    }
}

public struct CompanionPairingCodeResponse: Codable, Sendable, Equatable {
    public var code: String
    public var expiresAt: String
    public var payloadURI: String
    public var payload: CompanionPairingPayload

    enum CodingKeys: String, CodingKey {
        case code, payload
        case expiresAt = "expires_at"
        case payloadURI = "payload_uri"
    }
}

public struct CompanionPairResponse: Codable, Sendable, Equatable {
    public var deviceId: String
    public var deviceName: String
    public var deviceToken: String
    public var hostName: String

    enum CodingKeys: String, CodingKey {
        case deviceId = "device_id"
        case deviceName = "device_name"
        case deviceToken = "device_token"
        case hostName = "host_name"
    }
}

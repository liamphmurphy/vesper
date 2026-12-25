import Foundation
import Security
import VesperClient

/// How a companion connection authenticates the server it talks to.
public enum CompanionServerTrust: Sendable, Equatable {
    /// The desktop app's self-signed listener: only the leaf certificate whose
    /// SHA-256 came from the pairing QR is accepted.
    case pinned(fingerprintSHA256: String)
    /// A standalone server reached by its HTTPS address, verified by the
    /// system trust store like any website. Its certificate renews, so no pin.
    case system
}

extension CompanionPairedHost {
    /// The standalone server's HTTPS origin, when this pairing is to one.
    public var serverBaseURL: URL? {
        guard let serverURL, !serverURL.isEmpty else { return nil }
        return URL(string: serverURL)
    }

    /// A server URL pairing is trusted by the system; every other pairing stays
    /// pinned, and an empty pin still fails closed.
    public var trust: CompanionServerTrust {
        serverBaseURL == nil ? .pinned(fingerprintSHA256: certSHA256) : .system
    }
}

/// SHA-256 certificate pinning helpers for the desktop app's self-signed TLS listener.
public enum CompanionTLSPinning {
    /// Builds an ephemeral `URLSession` pinned to the given leaf certificate SHA-256 fingerprint.
    public static func makePinnedSession(
        fingerprintSHA256: String,
        timeoutForRequest: TimeInterval = 15,
        timeoutForResource: TimeInterval = 60
    ) -> URLSession {
        makeSession(
            trust: .pinned(fingerprintSHA256: fingerprintSHA256),
            timeoutForRequest: timeoutForRequest,
            timeoutForResource: timeoutForResource
        )
    }

    /// Builds an ephemeral, cookie-less `URLSession` that authenticates the server per `trust`.
    public static func makeSession(
        trust: CompanionServerTrust,
        timeoutForRequest: TimeInterval = 15,
        timeoutForResource: TimeInterval = 60
    ) -> URLSession {
        let config = URLSessionConfiguration.ephemeral
        config.httpShouldSetCookies = false
        config.httpCookieStorage = nil
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        config.waitsForConnectivity = false
        config.timeoutIntervalForRequest = timeoutForRequest
        config.timeoutIntervalForResource = timeoutForResource
        switch trust {
        case .pinned(let fingerprintSHA256):
            let delegate = PinnedTLSSessionDelegate(expectedFingerprintSHA256: fingerprintSHA256)
            return URLSession(configuration: config, delegate: delegate, delegateQueue: nil)
        case .system:
            return URLSession(configuration: config)
        }
    }
}

/// `URLSessionDelegate` + `URLSessionTaskDelegate` that trusts a server certificate iff its leaf
/// DER SHA-256 matches the fingerprint exchanged during QR pairing. Fails closed for everything else.
public final class PinnedTLSSessionDelegate: NSObject, URLSessionDelegate, URLSessionTaskDelegate, @unchecked Sendable {
    public let expectedFingerprintSHA256: String

    public init(expectedFingerprintSHA256: String) {
        self.expectedFingerprintSHA256 = expectedFingerprintSHA256.lowercased().trimmingCharacters(in: .whitespacesAndNewlines)
        super.init()
    }

    public func urlSession(
        _ session: URLSession,
        didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        evaluate(challenge: challenge, completionHandler: completionHandler)
    }

    public func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        evaluate(challenge: challenge, completionHandler: completionHandler)
    }

    private func evaluate(
        challenge: URLAuthenticationChallenge,
        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              let trust = challenge.protectionSpace.serverTrust,
              let chain = SecTrustCopyCertificateChain(trust) as? [SecCertificate],
              let leaf = chain.first
        else {
            completionHandler(.cancelAuthenticationChallenge, nil)
            return
        }
        let der = SecCertificateCopyData(leaf) as Data
        if apiTlsPinMatches(derBytes: der, expectedHex: expectedFingerprintSHA256) {
            completionHandler(.useCredential, URLCredential(trust: trust))
        } else {
            completionHandler(.cancelAuthenticationChallenge, nil)
        }
    }
}

import Foundation
import Security
import VesperClient

/// SHA-256 certificate pinning helpers for the Mac companion's self-signed TLS listener.
public enum CompanionTLSPinning {
    /// Builds an ephemeral `URLSession` pinned to the given leaf certificate SHA-256 fingerprint.
    public static func makePinnedSession(
        fingerprintSHA256: String,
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
        let delegate = PinnedTLSSessionDelegate(expectedFingerprintSHA256: fingerprintSHA256)
        return URLSession(configuration: config, delegate: delegate, delegateQueue: nil)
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

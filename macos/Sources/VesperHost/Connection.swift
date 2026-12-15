import AppKit
import Observation
import VesperCore

/// A signed-in connection to the Vesper server the windows load pages from.
struct Connection: Sendable, Equatable {
    var baseURL: URL
    var auth: APIAuth
    var profileId: String?

    var sessionToken: String { auth.rawToken }

    init(baseURL: URL, auth: APIAuth, profileId: String? = nil) {
        self.baseURL = baseURL
        self.auth = auth
        self.profileId = profileId
    }

    init(baseURL: URL, sessionToken: String, profileId: String? = nil) {
        self.baseURL = baseURL
        self.auth = Self.resolveAuth(for: sessionToken)
        self.profileId = profileId
    }

    static func resolveAuth(for sessionToken: String) -> APIAuth {
        if sessionToken.hasPrefix("vcd_") || sessionToken.hasPrefix("vcmp_") {
            return .bearer(sessionToken)
        }
        return .cookie(sessionToken)
    }
}

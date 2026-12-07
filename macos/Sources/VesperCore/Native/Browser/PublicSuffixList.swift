import Foundation
import VesperClient

/// Offline Public Suffix List (PSL) matcher covering both ICANN multi-label TLDs
/// (including wildcard and exception rules) and private multi-tenant hosting, cloud,
/// SaaS, and dynamic-DNS suffixes. Backed by Mozilla's PSL in `vesper-client`.
public enum PublicSuffixList {
    public static func normalizeHost(_ raw: String) -> String? {
        brPslNormalizeHost(raw: raw)
    }

    public static func isIPAddress(_ host: String) -> Bool {
        brPslIsIpAddress(host: host)
    }

    public static func publicSuffix(for rawHost: String) -> String? {
        brPslPublicSuffix(rawHost: rawHost)
    }

    public static func isPublicSuffix(_ rawHost: String) -> Bool {
        brPslIsPublicSuffix(rawHost: rawHost)
    }

    public static func registrableDomain(for rawHost: String) -> String? {
        brPslRegistrableDomain(rawHost: rawHost)
    }

    public static func domainGroup(for rawHost: String) -> String {
        brPslDomainGroup(rawHost: rawHost)
    }
}

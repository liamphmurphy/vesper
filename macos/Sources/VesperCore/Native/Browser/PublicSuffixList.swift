import Foundation
import VesperClient

/// Offline Public Suffix List (PSL) matcher covering both ICANN multi-label TLDs
/// (including wildcard and exception rules) and private multi-tenant hosting, cloud,
/// SaaS, and dynamic-DNS suffixes. Backed by Mozilla's PSL in `vesper-client`.
public enum PublicSuffixList {
    private struct HostReq: Encodable {
        let host: String
    }

    private struct OptStrResp: Decodable {
        let value: String?
    }

    private struct BoolResp: Decodable {
        let value: Bool
    }

    private struct StrResp: Decodable {
        let value: String
    }

    // MARK: - Host Normalization & Classification

    /// Normalizes a raw host or URL string into a lowercase hostname without scheme,
    /// port, trailing dots, or IPv6 brackets. Returns `nil` for empty or malformed inputs.
    public static func normalizeHost(_ raw: String) -> String? {
        let json = brAdblockCall(
            op: "psl.normalize_host",
            inputJson: RustBridge.encode(HostReq(host: raw))
        )
        return RustBridge.decode(OptStrResp.self, from: json)?.value
    }

    /// Returns `true` if the normalized host is an IPv4 or IPv6 address literal.
    public static func isIPAddress(_ host: String) -> Bool {
        let json = brAdblockCall(
            op: "psl.is_ip_address",
            inputJson: RustBridge.encode(HostReq(host: host))
        )
        return RustBridge.decode(BoolResp.self, from: json, fallback: BoolResp(value: false)).value
    }

    // MARK: - Public Suffix & Registrable Domain Resolution

    /// Returns the public suffix (eTLD) for `rawHost`, or `nil` if `rawHost` is invalid or an IP literal.
    public static func publicSuffix(for rawHost: String) -> String? {
        let json = brAdblockCall(
            op: "psl.public_suffix",
            inputJson: RustBridge.encode(HostReq(host: rawHost))
        )
        return RustBridge.decode(OptStrResp.self, from: json)?.value
    }

    /// Returns `true` if `rawHost` is itself a public suffix (e.g. `github.io`, `co.uk`, `com`, `localhost`).
    public static func isPublicSuffix(_ rawHost: String) -> Bool {
        let json = brAdblockCall(
            op: "psl.is_public_suffix",
            inputJson: RustBridge.encode(HostReq(host: rawHost))
        )
        return RustBridge.decode(BoolResp.self, from: json, fallback: BoolResp(value: false)).value
    }

    /// Returns the registrable domain (eTLD+1) for `rawHost`, or `nil` if `rawHost` is an IP literal,
    /// single-label host, invalid host, or itself a public suffix (such as `github.io` or `co.uk`).
    public static func registrableDomain(for rawHost: String) -> String? {
        let json = brAdblockCall(
            op: "psl.registrable_domain",
            inputJson: RustBridge.encode(HostReq(host: rawHost))
        )
        return RustBridge.decode(OptStrResp.self, from: json)?.value
    }

    /// Returns the credential domain group for `rawHost`:
    /// - The registrable domain (eTLD+1) when one exists (e.g. `sub.alice.github.io` -> `alice.github.io`).
    /// - The full normalized host for IP addresses, single-label hosts (`localhost`), or bare public
    ///   suffixes (`github.io`, `co.uk`) so bare suffixes never group with subdomains.
    public static func domainGroup(for rawHost: String) -> String {
        let json = brAdblockCall(
            op: "psl.domain_group",
            inputJson: RustBridge.encode(HostReq(host: rawHost))
        )
        return RustBridge.decode(
            StrResp.self,
            from: json,
            fallback: StrResp(value: rawHost.trimmingCharacters(in: .whitespacesAndNewlines).lowercased())
        ).value
    }
}

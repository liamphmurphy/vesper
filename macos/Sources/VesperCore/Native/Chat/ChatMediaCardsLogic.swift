import Foundation
import VesperClient

// MARK: - Gallery & Product Cards (Web & Article Images)

public typealias ChatGalleryItem = RbGalleryItem
public typealias ChatGallerySpec = RbGallerySpec

extension RbGallerySpec {
    public static func isGalleryFence(_ info: String?) -> Bool {
        guard let first = info?.trimmingCharacters(in: .whitespacesAndNewlines).split(whereSeparator: \.isWhitespace).first else {
            return false
        }
        return first.lowercased() == "gallery"
    }

    /// Parsed by the Rust core (`rich_blocks/cards/media.rs`).
    public static func parse(_ code: String) -> ChatGallerySpec? {
        parseRbGallery(source: code)
    }
}

public typealias ChatProductItem = RbProductItem
public typealias ChatProductSpec = RbProductSpec

extension RbProductSpec {
    public static func isProductFence(_ info: String?) -> Bool {
        guard let first = info?.trimmingCharacters(in: .whitespacesAndNewlines).split(whereSeparator: \.isWhitespace).first else {
            return false
        }
        return first.lowercased() == "product"
    }

    /// Parsed by the Rust core (`rich_blocks/cards/media.rs`).
    public static func parse(_ code: String) -> ChatProductSpec? {
        parseRbProduct(source: code)
    }
}

public enum ChatMediaURL {
    public static func safeHTTP(_ raw: String?) -> String? {
        guard let trimmed = raw?.trimmingCharacters(in: .whitespacesAndNewlines),
              !trimmed.isEmpty,
              let u = URL(string: trimmed),
              let scheme = u.scheme?.lowercased(),
              scheme == "https" || scheme == "http",
              let host = u.host, !host.isEmpty,
              u.user == nil, u.password == nil else {
            return nil
        }
        return trimmed
    }

    public static func cleanText(_ raw: String?, maxLength: Int) -> String? {
        guard let raw else { return nil }
        let collapsed = raw
            .components(separatedBy: .whitespacesAndNewlines)
            .filter { !$0.isEmpty }
            .joined(separator: " ")
        guard !collapsed.isEmpty else { return nil }
        if collapsed.count <= maxLength { return collapsed }
        return String(collapsed.prefix(maxLength - 1)).trimmingCharacters(in: .whitespaces) + "\u{2026}"
    }

    public static func hostLabel(_ raw: String?) -> String {
        guard let raw, let host = URL(string: raw)?.host else { return "" }
        return host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
    }
}

// MARK: - Composer Quote Formatting

public enum ChatQuoteLogic {
    public static let maxLength = 1500

    /// Formats a message excerpt as a blockquote for the composer, optionally addressed to a persona.
    public static func quoteForComposer(_ body: String, mention: String? = nil) -> String {
        let trimmed = body.trimmingCharacters(in: .whitespacesAndNewlines)
        let clipped = trimmed.count > maxLength ? String(trimmed.prefix(maxLength)) : trimmed
        let quoted = clipped
            .replacingOccurrences(of: "\r\n", with: "\n")
            .split(separator: "\n", omittingEmptySubsequences: false)
            .map { "> \($0)" }
            .joined(separator: "\n")
        if let mention = mention?.trimmingCharacters(in: .whitespacesAndNewlines), !mention.isEmpty {
            return "@\(mention) \n\n\(quoted)\n\n"
        }
        return "\(quoted)\n\n"
    }

    /// Derives a concise default ticket title from a chat reply body.
    public static func defaultTicketTitle(from body: String, fallback: String) -> String {
        let lines = body.replacingOccurrences(of: "\r\n", with: "\n").split(separator: "\n")
        for line in lines {
            var s = String(line).trimmingCharacters(in: .whitespaces)
            if s.isEmpty || s.hasPrefix("```") || s.hasPrefix("<!--") { continue }
            while s.hasPrefix("#") || s.hasPrefix(">") || s.hasPrefix("-") || s.hasPrefix("*") {
                s = String(s.dropFirst()).trimmingCharacters(in: .whitespaces)
            }
            if !s.isEmpty {
                return s.count > 80 ? String(s.prefix(79)).trimmingCharacters(in: .whitespaces) + "\u{2026}" : s
            }
        }
        return fallback.isEmpty ? "Follow-up from chat" : fallback
    }
}

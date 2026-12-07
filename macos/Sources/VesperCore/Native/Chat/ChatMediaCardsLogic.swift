import Foundation
import VesperClient

// MARK: - Gallery & Product Cards (Web & Article Images)

public struct ChatGalleryItem: Sendable, Equatable, Hashable {
    public var image: String?
    public var url: String?
    public var caption: String?
    public var source: String?

    public init(image: String? = nil, url: String? = nil, caption: String? = nil, source: String? = nil) {
        self.image = image
        self.url = url
        self.caption = caption
        self.source = source
    }
}

public struct ChatGallerySpec: Sendable, Equatable {
    public var title: String?
    public var items: [ChatGalleryItem]

    public init(title: String? = nil, items: [ChatGalleryItem]) {
        self.title = title
        self.items = items
    }

    public static func isGalleryFence(_ info: String?) -> Bool {
        guard let first = info?.trimmingCharacters(in: .whitespacesAndNewlines).split(whereSeparator: \.isWhitespace).first else {
            return false
        }
        return first.lowercased() == "gallery"
    }

    /// Parsed by the Rust core (`rich_blocks/cards/media.rs`).
    public static func parse(_ code: String) -> ChatGallerySpec? {
        guard let spec = parseRbGallery(source: code) else { return nil }
        return ChatGallerySpec(
            title: spec.title,
            items: spec.items.map {
                ChatGalleryItem(image: $0.image, url: $0.url, caption: $0.caption, source: $0.source)
            }
        )
    }
}

public struct ChatProductItem: Sendable, Equatable, Hashable {
    public var name: String
    public var url: String?
    public var image: String?
    public var price: String?
    public var rating: String?
    public var badge: String?
    public var description: String?
    public var specs: [String]

    public init(
        name: String,
        url: String? = nil,
        image: String? = nil,
        price: String? = nil,
        rating: String? = nil,
        badge: String? = nil,
        description: String? = nil,
        specs: [String] = []
    ) {
        self.name = name
        self.url = url
        self.image = image
        self.price = price
        self.rating = rating
        self.badge = badge
        self.description = description
        self.specs = specs
    }
}

public struct ChatProductSpec: Sendable, Equatable {
    public var title: String?
    public var items: [ChatProductItem]

    public init(title: String? = nil, items: [ChatProductItem]) {
        self.title = title
        self.items = items
    }

    public static func isProductFence(_ info: String?) -> Bool {
        guard let first = info?.trimmingCharacters(in: .whitespacesAndNewlines).split(whereSeparator: \.isWhitespace).first else {
            return false
        }
        return first.lowercased() == "product"
    }

    /// Parsed by the Rust core (`rich_blocks/cards/media.rs`).
    public static func parse(_ code: String) -> ChatProductSpec? {
        guard let spec = parseRbProduct(source: code) else { return nil }
        return ChatProductSpec(
            title: spec.title,
            items: spec.items.map {
                ChatProductItem(
                    name: $0.name,
                    url: $0.url,
                    image: $0.image,
                    price: $0.price,
                    rating: $0.rating,
                    badge: $0.badge,
                    description: $0.description,
                    specs: $0.specs
                )
            }
        )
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

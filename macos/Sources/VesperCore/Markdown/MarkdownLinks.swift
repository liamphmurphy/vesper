import Foundation
import VesperClient

/// What a link in rendered markdown does when clicked, decoded from the URL the renderer put on it.
/// Backed by the Rust client core (`domains/knowledge/editor/markdown_links.rs`).
public enum MarkdownLinkTarget: Sendable, Equatable {
    /// An in-app path ("/tickets/PAY-1"), including resolved wiki links.
    case path(String)
    /// An http(s) or mailto link.
    case external(URL)
    /// "#section": a heading in the same document.
    case anchor(String)
    /// A wiki link that resolves to nothing yet; clicking creates the page (the web's ghost link).
    case ghost(target: String)
    /// A citation marker; the screen showing the reply brings that source into view.
    case citation(Int)
    /// A footnote reference, or the ↩ back from footnote n to its first reference.
    case footnote(Int)
    case footnoteReference(Int)
    /// A chat code block's Copy and Show more/less.
    case copyCode(Int)
    case toggleCode(Int)

    /// The scheme of the renderer's own controls (copy, expand, footnotes).
    static let actionScheme = "vesper-markdown"

    public init?(url: URL) {
        guard let target = keMarkdownLinksDecodeLinkTarget(urlString: url.absoluteString, scheme: url.scheme) else {
            return nil
        }
        switch target {
        case .path(let path): self = .path(path)
        case .external: self = .external(url)
        case .anchor(let anchor): self = .anchor(anchor)
        case .ghost(let target): self = .ghost(target: target)
        case .citation(let index): self = .citation(Int(index))
        case .footnote(let index): self = .footnote(Int(index))
        case .footnoteReference(let index): self = .footnoteReference(Int(index))
        case .copyCode(let index): self = .copyCode(Int(index))
        case .toggleCode(let index): self = .toggleCode(Int(index))
        }
    }

    static func action(_ name: String, _ n: Int) -> URL {
        URL(string: "\(actionScheme):\(name)/\(n)")!
    }
}

/// What a `[[link]]` resolved to (GET /knowledge/resolve), as the web's WikiLink renders it.
public typealias MarkdownLinkState = KeLinkState

extension KeLinkState {
    /// The state for a resolved target, as `WikiLink` picks between a link and a ghost.
    public init(_ target: API.LinkTarget) {
        self = keMarkdownLinksResolveLinkState(
            kind: target.kind.rawValue,
            artifactType: target.artifactType?.rawValue,
            href: target.href,
            displayId: target.displayId,
            title: target.title
        )
    }

    /// wikilink.tsx `kindLabel`.
    static func kindLabel(_ t: API.LinkTarget) -> String {
        switch t.kind {
        case .artifact, .section: return t.artifactType?.rawValue == "note" ? "Page" : (t.artifactType?.rawValue ?? "").uppercased()
        case .ticket: return "Ticket"
        case .agent: return "Agent"
        case .epic: return "Epic"
        default: return ""
        }
    }
}

/// Heading ids as web/lib/slug.ts makes them (and server/internal/artifacts/outline.go), so
/// "#section" links find their heading.
public enum MarkdownAnchors {
    public static func slug(_ s: String) -> String {
        keMarkdownLinksSlug(text: s)
    }

    /// Dedupes anchors in document order: notes, notes-2, notes-3.
    public struct Anchorer {
        private var seen: [String: Int] = [:]

        public init() {}

        public mutating func next(_ text: String) -> String {
            let base = slug(text)
            let n = seen[base] ?? 0
            seen[base] = n + 1
            return n == 0 ? base : "\(base)-\(n + 1)"
        }
    }
}

/// Where the find bar's query occurs in rendered text, matched as `NativeFindModel.matches` does.
public enum MarkdownFind {
    public static func ranges(of query: String, in text: String, caseSensitive: Bool) -> [NSRange] {
        guard FindLogic.shouldSearch(query: query) else { return [] }
        return keMarkdownLinksFindRanges(query: query, text: text, caseSensitive: caseSensitive)
            .map { NSRange(location: Int($0.location), length: Int($0.length)) }
    }
}

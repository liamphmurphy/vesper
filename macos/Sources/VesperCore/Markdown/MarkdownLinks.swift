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

    private struct DecodeReq: Encodable {
        let url_string: String
        let scheme: String?
    }

    private struct DecodeDTO: Decodable {
        let type: String
        let path: String?
        let url: String?
        let anchor: String?
        let target: String?
        let index: Int?
    }

    public init?(url: URL) {
        let json = knEditorCall(
            op: "markdown_links.decode_link_target",
            inputJson: RustBridge.encode(DecodeReq(url_string: url.absoluteString, scheme: url.scheme))
        )
        guard let dto = RustBridge.decode(DecodeDTO?.self, from: json, fallback: nil) else {
            return nil
        }
        switch dto.type {
        case "path":
            guard let path = dto.path else { return nil }
            self = .path(path)
        case "external":
            self = .external(url)
        case "anchor":
            guard let anchor = dto.anchor else { return nil }
            self = .anchor(anchor)
        case "ghost":
            guard let target = dto.target else { return nil }
            self = .ghost(target: target)
        case "citation":
            guard let n = dto.index else { return nil }
            self = .citation(n)
        case "footnote":
            guard let n = dto.index else { return nil }
            self = .footnote(n)
        case "footnoteReference":
            guard let n = dto.index else { return nil }
            self = .footnoteReference(n)
        case "copyCode":
            guard let n = dto.index else { return nil }
            self = .copyCode(n)
        case "toggleCode":
            guard let n = dto.index else { return nil }
            self = .toggleCode(n)
        default:
            return nil
        }
    }

    static func action(_ name: String, _ n: Int) -> URL {
        URL(string: "\(actionScheme):\(name)/\(n)")!
    }
}

/// What a `[[link]]` resolved to (GET /knowledge/resolve), as the web's WikiLink renders it.
public enum MarkdownLinkState: Sendable, Equatable {
    /// A page, ticket, epic…: links to `href`; `title` is the tooltip ("Ticket · PAY-1 · Title").
    case resolved(href: String, title: String)
    /// Nothing by that name: a ghost link that creates the page.
    case unresolved
}

extension MarkdownLinkState {
    private struct StateReq: Encodable {
        let kind: String
        let artifact_type: String?
        let href: String?
        let display_id: String?
        let title: String
    }

    private struct StateDTO: Decodable {
        let type: String
        let href: String?
        let title: String?
    }

    /// The state for a resolved target, as `WikiLink` picks between a link and a ghost.
    public init(_ target: API.LinkTarget) {
        let json = knEditorCall(
            op: "markdown_links.resolve_link_state",
            inputJson: RustBridge.encode(StateReq(
                kind: target.kind.rawValue,
                artifact_type: target.artifactType?.rawValue,
                href: target.href,
                display_id: target.displayId,
                title: target.title
            ))
        )
        if let dto = RustBridge.decode(StateDTO.self, from: json),
           dto.type == "resolved",
           let href = dto.href,
           let title = dto.title {
            self = .resolved(href: href, title: title)
        } else {
            self = .unresolved
        }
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
        struct Req: Encodable { let text: String }
        let json = knEditorCall(op: "markdown_links.slug", inputJson: RustBridge.encode(Req(text: s)))
        return RustBridge.decode(String.self, from: json, fallback: "section")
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
    private struct FindReq: Encodable {
        let query: String
        let text: String
        let case_sensitive: Bool
    }

    private struct RangeDTO: Decodable {
        let location: Int
        let length: Int
    }

    public static func ranges(of query: String, in text: String, caseSensitive: Bool) -> [NSRange] {
        guard FindLogic.shouldSearch(query: query) else { return [] }
        let json = knEditorCall(
            op: "markdown_links.find_ranges",
            inputJson: RustBridge.encode(FindReq(query: query, text: text, case_sensitive: caseSensitive))
        )
        let dtos = RustBridge.decode([RangeDTO].self, from: json, fallback: [])
        return dtos.map { NSRange(location: $0.location, length: $0.length) }
    }
}

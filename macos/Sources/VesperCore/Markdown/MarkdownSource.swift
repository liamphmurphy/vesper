import Foundation
import VesperClient

/// Helpers for markdown links and fences that match the web's (web/lib/wikilinks.ts,
/// lib/code-diff.ts). Backed by the Rust client core (`domains/knowledge/editor/markdown_source.rs`).
public enum MarkdownSource {
    public static let wikiLinkScheme = "wikilink:"
    public static let citeScheme = "cite:"

    // MARK: Wiki links (web/lib/wikilinks.ts)

    /// One `[[target#anchor|display]]`, as `parseWikiLinks` returns it.
    public struct WikiRef: Sendable, Equatable {
        /// Inside the brackets, as sent to GET /knowledge/resolve.
        public var ref: String
        public var target: String
        public var anchor: String
        public var display: String
        public var embed: Bool

        public init(ref: String, target: String, anchor: String, display: String, embed: Bool) {
            self.ref = ref
            self.target = target
            self.anchor = anchor
            self.display = display
            self.embed = embed
        }
    }

    private struct WikiRefDTO: Decodable {
        let ref: String
        let target: String
        let anchor: String
        let display: String
        let embed: Bool
    }

    /// Every `[[link]]` outside code, in order.
    public static func wikiRefs(_ md: String) -> [WikiRef] {
        struct Req: Encodable { let md: String }
        let json = knEditorCall(op: "markdown_source.wiki_refs", inputJson: RustBridge.encode(Req(md: md)))
        let dtos = RustBridge.decode([WikiRefDTO].self, from: json, fallback: [])
        return dtos.map { WikiRef(ref: $0.ref, target: $0.target, anchor: $0.anchor, display: $0.display, embed: $0.embed) }
    }

    /// Text shown for a link with no "|display" (`defaultLabel`).
    public static func defaultLabel(target: String, anchor: String, display: String) -> String {
        struct Req: Encodable { let target: String; let anchor: String; let display: String }
        let json = knEditorCall(
            op: "markdown_source.default_label",
            inputJson: RustBridge.encode(Req(target: target, anchor: anchor, display: display))
        )
        return RustBridge.decode(String.self, from: json, fallback: display.isEmpty ? target : display)
    }

    /// JavaScript's encodeURIComponent: everything but A–Z a–z 0–9 - _ . ! ~ * ' ( ) as UTF-8 %XX.
    public static func encodeURIComponent(_ s: String) -> String {
        struct Req: Encodable { let text: String }
        let json = knEditorCall(op: "markdown_source.encode_uri_component", inputJson: RustBridge.encode(Req(text: s)))
        return RustBridge.decode(String.self, from: json, fallback: s)
    }

    // MARK: Code fences (web/lib/code-diff.ts)

    /// Shiki's language for a fence's info string ("```ts"), or nil (plain text): `langFromFence`.
    public static func language(fromFence info: String) -> String? {
        struct Req: Encodable { let info: String }
        let json = knEditorCall(op: "markdown_source.language_from_fence", inputJson: RustBridge.encode(Req(info: info)))
        return RustBridge.decode(String?.self, from: json, fallback: nil)
    }

    /// The label a chat code block's header shows: the info's first word, or "text".
    public static func fenceLabel(_ info: String) -> String {
        struct Req: Encodable { let info: String }
        let json = knEditorCall(op: "markdown_source.fence_label", inputJson: RustBridge.encode(Req(info: info)))
        return RustBridge.decode(String.self, from: json, fallback: "text")
    }
}

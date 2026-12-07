import Foundation
import VesperClient

/// Helpers for markdown links and fences that match the web's (web/lib/wikilinks.ts,
/// lib/code-diff.ts). Backed by the Rust client core (`domains/knowledge/editor/markdown_source.rs`).
public enum MarkdownSource {
    public static let wikiLinkScheme = "wikilink:"
    public static let citeScheme = "cite:"

    // MARK: Wiki links (web/lib/wikilinks.ts)

    /// One `[[target#anchor|display]]`, as `parseWikiLinks` returns it.
    public typealias WikiRef = KeWikiRef

    /// Every `[[link]]` outside code, in order.
    public static func wikiRefs(_ md: String) -> [WikiRef] {
        keMarkdownSourceWikiRefs(md: md)
    }

    /// Text shown for a link with no "|display" (`defaultLabel`).
    public static func defaultLabel(target: String, anchor: String, display: String) -> String {
        keMarkdownSourceDefaultLabel(target: target, anchor: anchor, display: display)
    }

    /// JavaScript's encodeURIComponent: everything but A–Z a–z 0–9 - _ . ! ~ * ' ( ) as UTF-8 %XX.
    public static func encodeURIComponent(_ s: String) -> String {
        keMarkdownSourceEncodeUriComponent(text: s)
    }

    // MARK: Code fences (web/lib/code-diff.ts)

    /// Shiki's language for a fence's info string ("```ts"), or nil (plain text): `langFromFence`.
    public static func language(fromFence info: String) -> String? {
        keMarkdownSourceLanguageFromFence(info: info)
    }

    /// The label a chat code block's header shows: the info's first word, or "text".
    public static func fenceLabel(_ info: String) -> String {
        keMarkdownSourceFenceLabel(info: info)
    }
}

import Foundation
import VesperClient

/// Helpers for markdown links and fences that match the web's. Backed by the Rust client core (`domains/knowledge/editor/markdown_source.rs`).
public enum MarkdownSource {
    public static let wikiLinkScheme = "wikilink:"
    public static let citeScheme = "cite:"

    // MARK: Wiki links

    /// One `[[target#anchor|display]]`, as `parseWikiLinks` returns it.
    public typealias WikiRef = KeWikiRef
}

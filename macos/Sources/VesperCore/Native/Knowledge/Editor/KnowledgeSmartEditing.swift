import Foundation
import VesperClient

/// Pure smart-editing engine for the Knowledge markdown editor:
/// - Enter continues `- [ ] `, `- `, `* `, `+ `, and `1. ` lists (and exits empty items)
/// - Tab / Shift+Tab indents and outdents list items and multi-line selections
/// - Auto-closes `[[`, `` ` ``, and `**`, wraps selections, skips over closing delimiters,
///   and deletes matched empty pairs on Backspace.
/// Backed by the Rust client core (`domains/knowledge/editor/smart_editing.rs`).
public enum KnowledgeSmartEditing: Sendable {
    public typealias EditResult = KnowledgeMarkdownFormatting.EditResult

    private static func toKeRange(_ r: NSRange) -> KeUtf16Range {
        KeUtf16Range(location: Int64(r.location), length: Int64(r.length))
    }
}

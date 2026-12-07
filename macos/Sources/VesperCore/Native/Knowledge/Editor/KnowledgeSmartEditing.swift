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

    // MARK: - Smart Newline (List / Checklist Continuation)

    /// Computes a smart list/checklist continuation or empty-item exit for Return/Enter.
    /// Returns `nil` when the caret is not on a list line or is inside a fenced code block/frontmatter.
    public static func handleNewline(in text: String, selection: NSRange) -> EditResult? {
        guard selection.location >= 0, selection.length >= 0 else { return nil }
        return keSmartEditingHandleNewline(text: text, selection: toKeRange(selection))
            .map(EditResult.init)
    }

    // MARK: - Smart Tab / Shift+Tab Indent & Outdent

    /// Indents (`outdent == false`) or outdents (`outdent == true`) list items or multi-line selections.
    /// Returns `nil` for collapsed non-list lines on Tab (so standard Tab behavior applies) or when nothing changes.
    public static func handleTab(
        in text: String,
        selection: NSRange,
        outdent: Bool,
        indentUnit: String = "  "
    ) -> EditResult? {
        guard selection.location >= 0, selection.length >= 0 else { return nil }
        return keSmartEditingHandleTab(
            text: text,
            selection: toKeRange(selection),
            outdent: outdent,
            indentUnit: indentUnit
        ).map(EditResult.init)
    }

    // MARK: - Auto-Pair (`[[`, `` ` ``, `**`), Skip-Over & Selection Wrapping

    /// Intercepts single-character typing for `[[`, `` ` ``, `**` auto-closing, selection wrapping,
    /// and closing-delimiter skip-over. Returns `nil` to fall through to default insertion.
    public static func handleTypedText(
        _ inserted: String,
        in text: String,
        selection: NSRange
    ) -> EditResult? {
        guard selection.location >= 0, selection.length >= 0 else { return nil }
        return keSmartEditingHandleTypedText(
            inserted: inserted,
            text: text,
            selection: toKeRange(selection)
        ).map(EditResult.init)
    }

    // MARK: - Paired Backspace

    /// Deletes matching auto-closed empty delimiters on Backspace (`[[|]]` -> `[|`, `` `|` `` -> `|`, `**|**` -> `*|`).
    public static func handleBackspace(in text: String, selection: NSRange) -> EditResult? {
        guard selection.location >= 0, selection.length == 0 else { return nil }
        return keSmartEditingHandleBackspace(text: text, selection: toKeRange(selection))
            .map(EditResult.init)
    }
}

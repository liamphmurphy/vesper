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

    private struct RangeDTO: Codable {
        let location: Int
        let length: Int

        init(_ r: NSRange) {
            self.location = r.location
            self.length = r.length
        }

        var nsRange: NSRange { NSRange(location: location, length: length) }
    }

    private struct EditResultDTO: Decodable {
        let text: String
        let selection: RangeDTO
    }

    // MARK: - Smart Newline (List / Checklist Continuation)

    /// Computes a smart list/checklist continuation or empty-item exit for Return/Enter.
    /// Returns `nil` when the caret is not on a list line or is inside a fenced code block/frontmatter.
    public static func handleNewline(in text: String, selection: NSRange) -> EditResult? {
        guard selection.location >= 0, selection.length >= 0 else { return nil }
        struct Req: Encodable {
            let text: String
            let selection: RangeDTO
        }
        let json = knEditorCall(
            op: "smart_editing.handle_newline",
            inputJson: RustBridge.encode(Req(text: text, selection: RangeDTO(selection)))
        )
        guard let dto = RustBridge.decode(EditResultDTO?.self, from: json, fallback: nil) else {
            return nil
        }
        return EditResult(text: dto.text, selection: dto.selection.nsRange)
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
        struct Req: Encodable {
            let text: String
            let selection: RangeDTO
            let outdent: Bool
            let indent_unit: String
        }
        let json = knEditorCall(
            op: "smart_editing.handle_tab",
            inputJson: RustBridge.encode(Req(text: text, selection: RangeDTO(selection), outdent: outdent, indent_unit: indentUnit))
        )
        guard let dto = RustBridge.decode(EditResultDTO?.self, from: json, fallback: nil) else {
            return nil
        }
        return EditResult(text: dto.text, selection: dto.selection.nsRange)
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
        struct Req: Encodable {
            let inserted: String
            let text: String
            let selection: RangeDTO
        }
        let json = knEditorCall(
            op: "smart_editing.handle_typed_text",
            inputJson: RustBridge.encode(Req(inserted: inserted, text: text, selection: RangeDTO(selection)))
        )
        guard let dto = RustBridge.decode(EditResultDTO?.self, from: json, fallback: nil) else {
            return nil
        }
        return EditResult(text: dto.text, selection: dto.selection.nsRange)
    }

    // MARK: - Paired Backspace

    /// Deletes matching auto-closed empty delimiters on Backspace (`[[|]]` -> `[|`, `` `|` `` -> `|`, `**|**` -> `*|`).
    public static func handleBackspace(in text: String, selection: NSRange) -> EditResult? {
        guard selection.location >= 0, selection.length == 0 else { return nil }
        struct Req: Encodable {
            let text: String
            let selection: RangeDTO
        }
        let json = knEditorCall(
            op: "smart_editing.handle_backspace",
            inputJson: RustBridge.encode(Req(text: text, selection: RangeDTO(selection)))
        )
        guard let dto = RustBridge.decode(EditResultDTO?.self, from: json, fallback: nil) else {
            return nil
        }
        return EditResult(text: dto.text, selection: dto.selection.nsRange)
    }
}

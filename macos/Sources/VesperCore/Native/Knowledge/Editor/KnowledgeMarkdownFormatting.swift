import Foundation
import VesperClient

/// Pure Markdown formatting transformations for the Knowledge editor toolbar
/// and keyboard shortcuts (`⌘B`, `⌘I`, `⌘E`, `⌘K`, `⌘⇧X`, headings, lists, blocks).
/// Backed by the Rust client core (`domains/knowledge/editor/formatting.rs`).
public enum KnowledgeMarkdownFormatting {
    public struct EditResult: Equatable, Sendable {
        public let text: String
        public let selection: NSRange

        public init(text: String, selection: NSRange) {
            self.text = text
            self.selection = selection
        }
    }

    private struct RangeDTO: Codable {
        let location: Int
        let length: Int

        init(_ r: NSRange) {
            self.location = max(0, r.location)
            self.length = max(0, r.length)
        }

        var nsRange: NSRange { NSRange(location: location, length: length) }
    }

    private struct EditResultDTO: Decodable {
        let text: String
        let selection: RangeDTO
    }

    /// Wraps `selection` in `prefix`/`suffix`, or unwraps it if it is already
    /// wrapped (either inside the selection or immediately surrounding it).
    public static func wrapOrToggle(
        text: String,
        selection: NSRange,
        prefix: String,
        suffix: String
    ) -> EditResult {
        struct Req: Encodable {
            let text: String
            let selection: RangeDTO
            let prefix: String
            let suffix: String
        }
        let json = knEditorCall(
            op: "formatting.wrap_or_toggle",
            inputJson: RustBridge.encode(Req(text: text, selection: RangeDTO(selection), prefix: prefix, suffix: suffix))
        )
        if let dto = RustBridge.decode(EditResultDTO.self, from: json) {
            return EditResult(text: dto.text, selection: dto.selection.nsRange)
        }
        return EditResult(text: text, selection: selection)
    }

    /// Toggles a Markdown line prefix (`# `, `## `, `### `, `- `, `1. `, `- [ ] `, `> `)
    /// on the line containing `selection.location`.
    ///
    /// When applying a heading prefix (`# `, `## `, `### `) to a line that already
    /// has a different heading level, the existing heading prefix is replaced rather
    /// than stacked.
    public static func toggleLinePrefix(
        text: String,
        selection: NSRange,
        prefix: String
    ) -> EditResult {
        struct Req: Encodable {
            let text: String
            let selection: RangeDTO
            let prefix: String
        }
        let json = knEditorCall(
            op: "formatting.toggle_line_prefix",
            inputJson: RustBridge.encode(Req(text: text, selection: RangeDTO(selection), prefix: prefix))
        )
        if let dto = RustBridge.decode(EditResultDTO.self, from: json) {
            return EditResult(text: dto.text, selection: dto.selection.nsRange)
        }
        return EditResult(text: text, selection: selection)
    }

    /// Inserts a multi-line Markdown block (code fence, table, divider) after `selection`.
    public static func insertBlock(
        text: String,
        selection: NSRange,
        block: String
    ) -> EditResult {
        struct Req: Encodable {
            let text: String
            let selection: RangeDTO
            let block: String
        }
        let json = knEditorCall(
            op: "formatting.insert_block",
            inputJson: RustBridge.encode(Req(text: text, selection: RangeDTO(selection), block: block))
        )
        if let dto = RustBridge.decode(EditResultDTO.self, from: json) {
            return EditResult(text: dto.text, selection: dto.selection.nsRange)
        }
        return EditResult(text: text, selection: selection)
    }

    /// Wraps `selection` as `[selection](url)`, or inserts `[url](url)` when collapsed.
    public static func applyLink(
        text: String,
        selection: NSRange,
        url: String
    ) -> EditResult {
        struct Req: Encodable {
            let text: String
            let selection: RangeDTO
            let url: String
        }
        let json = knEditorCall(
            op: "formatting.apply_link",
            inputJson: RustBridge.encode(Req(text: text, selection: RangeDTO(selection), url: url))
        )
        if let dto = RustBridge.decode(EditResultDTO.self, from: json) {
            return EditResult(text: dto.text, selection: dto.selection.nsRange)
        }
        return EditResult(text: text, selection: selection)
    }

    /// Returns a normalized single-line URL string if `raw` looks like a link suitable
    /// for wrapping selected text on Cmd+V paste (e.g. `https://...`, `http://...`, `mailto:...`).
    public static func pastableURL(from raw: String) -> String? {
        struct Req: Encodable { let raw: String }
        let json = knEditorCall(op: "formatting.pastable_url", inputJson: RustBridge.encode(Req(raw: raw)))
        return RustBridge.decode(String?.self, from: json, fallback: nil)
    }

    /// When text is selected and the pasted string is a valid URL, wraps the selection as
    /// `[selected](url)` with the caret placed immediately after the closing `)`.
    /// Returns `nil` when selection is collapsed, empty/whitespace, already a URL, inside code/frontmatter,
    /// or when `pastedString` is not a URL.
    public static func pasteURLOverSelection(
        text: String,
        selection: NSRange,
        pastedString: String
    ) -> EditResult? {
        guard selection.location >= 0, selection.length > 0 else { return nil }
        struct Req: Encodable {
            let text: String
            let selection: RangeDTO
            let pasted_string: String
        }
        let json = knEditorCall(
            op: "formatting.paste_url_over_selection",
            inputJson: RustBridge.encode(Req(text: text, selection: RangeDTO(selection), pasted_string: pastedString))
        )
        guard let dto = RustBridge.decode(EditResultDTO?.self, from: json, fallback: nil) else {
            return nil
        }
        return EditResult(text: dto.text, selection: dto.selection.nsRange)
    }

    /// When a Vesper Library URL is pasted at a collapsed caret outside code/frontmatter,
    /// rewrites it into a `![[library:...]]` embed.
    public static func pasteLibraryEmbed(
        text: String,
        selection: NSRange,
        pastedString: String,
        title: String? = nil
    ) -> EditResult? {
        guard selection.location >= 0, selection.length == 0,
              let id = LibraryLogic.libraryItemID(fromURL: pastedString) else {
            return nil
        }
        let replacement = LibraryLogic.embedMarkdown(id: id, title: title)
        struct Req: Encodable {
            let text: String
            let selection: RangeDTO
            let replacement: String
        }
        let json = knEditorCall(
            op: "formatting.paste_library_embed",
            inputJson: RustBridge.encode(Req(text: text, selection: RangeDTO(selection), replacement: replacement))
        )
        guard let dto = RustBridge.decode(EditResultDTO?.self, from: json, fallback: nil) else {
            return nil
        }
        return EditResult(text: dto.text, selection: dto.selection.nsRange)
    }

    /// Generates a deterministic, filesystem-safe screenshot filename (e.g. `Screenshot-2026-11-26-062500.png`).
    public static func screenshotFilename(
        date: Date = Date(),
        extension ext: String = "png",
        calendar: Calendar = .current
    ) -> String {
        let comps = calendar.dateComponents([.year, .month, .day, .hour, .minute, .second], from: date)
        struct Req: Encodable {
            let year: Int
            let month: Int
            let day: Int
            let hour: Int
            let minute: Int
            let second: Int
            let ext: String
        }
        let json = knEditorCall(
            op: "formatting.screenshot_filename",
            inputJson: RustBridge.encode(Req(
                year: comps.year ?? 2026,
                month: comps.month ?? 1,
                day: comps.day ?? 1,
                hour: comps.hour ?? 0,
                minute: comps.minute ?? 0,
                second: comps.second ?? 0,
                ext: ext
            ))
        )
        return RustBridge.decode(String.self, from: json, fallback: "Screenshot.png")
    }
}

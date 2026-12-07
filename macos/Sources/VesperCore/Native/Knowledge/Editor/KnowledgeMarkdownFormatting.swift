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

        init(_ r: KeEditResult) {
            self.text = r.text
            self.selection = NSRange(location: Int(r.selection.location), length: Int(r.selection.length))
        }
    }

    private static func toKeRange(_ r: NSRange) -> KeUtf16Range {
        KeUtf16Range(location: Int64(max(0, r.location)), length: Int64(max(0, r.length)))
    }

    /// Wraps `selection` in `prefix`/`suffix`, or unwraps it if it is already
    /// wrapped (either inside the selection or immediately surrounding it).
    public static func wrapOrToggle(
        text: String,
        selection: NSRange,
        prefix: String,
        suffix: String
    ) -> EditResult {
        EditResult(keFormattingWrapOrToggle(text: text, selection: toKeRange(selection), prefix: prefix, suffix: suffix))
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
        EditResult(keFormattingToggleLinePrefix(text: text, selection: toKeRange(selection), prefix: prefix))
    }

    /// Inserts a multi-line Markdown block (code fence, table, divider) after `selection`.
    public static func insertBlock(
        text: String,
        selection: NSRange,
        block: String
    ) -> EditResult {
        EditResult(keFormattingInsertBlock(text: text, selection: toKeRange(selection), block: block))
    }

    /// Wraps `selection` as `[selection](url)`, or inserts `[url](url)` when collapsed.
    public static func applyLink(
        text: String,
        selection: NSRange,
        url: String
    ) -> EditResult {
        EditResult(keFormattingApplyLink(text: text, selection: toKeRange(selection), url: url))
    }

    /// Returns a normalized single-line URL string if `raw` looks like a link suitable
    /// for wrapping selected text on Cmd+V paste (e.g. `https://...`, `http://...`, `mailto:...`).
    public static func pastableURL(from raw: String) -> String? {
        keFormattingPastableUrl(raw: raw)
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
        return keFormattingPasteUrlOverSelection(
            text: text,
            selection: toKeRange(selection),
            pastedString: pastedString
        ).map(EditResult.init)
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
        return keFormattingPasteLibraryEmbed(
            text: text,
            selection: toKeRange(selection),
            replacement: replacement
        ).map(EditResult.init)
    }

    /// Generates a deterministic, filesystem-safe screenshot filename (e.g. `Screenshot-2026-11-26-062500.png`).
    public static func screenshotFilename(
        date: Date = Date(),
        extension ext: String = "png",
        calendar: Calendar = .current
    ) -> String {
        let comps = calendar.dateComponents([.year, .month, .day, .hour, .minute, .second], from: date)
        return keFormattingScreenshotFilename(
            year: Int32(comps.year ?? 2026),
            month: Int32(comps.month ?? 1),
            day: Int32(comps.day ?? 1),
            hour: Int32(comps.hour ?? 0),
            minute: Int32(comps.minute ?? 0),
            second: Int32(comps.second ?? 0),
            ext: ext
        )
    }
}

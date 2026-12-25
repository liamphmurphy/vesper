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
}

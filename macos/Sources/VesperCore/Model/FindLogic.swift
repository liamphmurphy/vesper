import Foundation
import VesperClient

/// Pure logic for the native WKWebView find bar, unit-tested in VesperCoreTests.
/// Backed by the Rust core (`shell/nav/find.rs`).
public enum FindLogic: Sendable {
    /// Extracts the first non-empty trimmed line from a web selection, capped to a practical query length.
    public static func normalizeSelection(_ raw: String?) -> String? {
        shNavFindNormalizeSelection(raw: raw)
    }

    /// Extracts the first non-empty trimmed line from a UTF-16 range inside `fullText` (such as an
    /// `NSTextView.selectedRange()` on a native screen), returning nil if the range is empty or invalid.
    public static func extractSelectedText(from fullText: String, utf16Range: NSRange) -> String? {
        guard utf16Range.location != NSNotFound, utf16Range.length > 0 else { return nil }
        return shNavFindExtractSelectedText(
            fullText: fullText,
            utf16Location: Int64(utf16Range.location),
            utf16Length: Int64(utf16Range.length)
        )
    }

    public static func shouldSearch(query: String) -> Bool {
        shNavFindShouldSearch(query: query)
    }

    public static func statusText(query: String, hasResult: Bool, matchFound: Bool) -> String? {
        shNavFindStatusText(query: query, hasResult: hasResult, matchFound: matchFound)
    }

    /// Which of a native screen's searchable texts to show next for `query`: the first match after
    /// `current` (before it when `backwards`), wrapping around. Nil when nothing matches.
    public static func nextMatch(
        in texts: [String], query: String, caseSensitive: Bool, after current: Int?, backwards: Bool
    ) -> Int? {
        shNavFindNextMatch(
            texts: texts,
            query: query,
            caseSensitive: caseSensitive,
            current: current.map(Int64.init),
            backwards: backwards
        ).map(Int.init)
    }
}

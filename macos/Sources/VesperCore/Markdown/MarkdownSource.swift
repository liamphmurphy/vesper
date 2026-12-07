import Foundation

/// Helpers for markdown links and fences that match the web's (web/lib/wikilinks.ts,
/// lib/code-diff.ts). The rewrites the web runs before parsing (wiki links, chat ticket keys and
/// citations, `$$` math) live with the parser in the Rust client core (`MarkdownParser`).
public enum MarkdownSource {
    public static let wikiLinkScheme = "wikilink:"
    public static let citeScheme = "cite:"

    // MARK: Lines outside code

    private static let fence = regex("^ {0,3}(```|~~~)")
    private static let codeSpan = regex("`+[^`\\n]*`+")

    /// Maps each line outside fenced code; fence lines and the code between them stay as written.
    private static func mapLinesOutsideFences(_ md: String, _ transform: (String) -> String) -> String {
        var open = ""
        return md.components(separatedBy: "\n").map { line -> String in
            let ns = line as NSString
            if let f = fence.firstMatch(in: line, range: NSRange(location: 0, length: ns.length)) {
                let marker = ns.substring(with: f.range(at: 1))
                if open.isEmpty { open = marker } else if open == marker { open = "" }
                return line
            }
            return open.isEmpty ? transform(line) : line
        }.joined(separator: "\n")
    }

    /// lib/wikilinks.ts `eachLine`: `scan` is the line with code spans blanked, so matches in it are
    /// at the same UTF-16 offsets as in `line`.
    private static func eachLine(_ md: String, _ transform: (_ line: NSString, _ scan: NSString) -> String?) -> String {
        mapLinesOutsideFences(md) { line in
            let ns = line as NSString
            let scan = NSMutableString(string: line)
            for m in codeSpan.matches(in: line, range: NSRange(location: 0, length: ns.length)).reversed() {
                scan.replaceCharacters(in: m.range, with: String(repeating: " ", count: m.range.length))
            }
            return transform(ns, scan) ?? line
        }
    }

    // MARK: Wiki links (web/lib/wikilinks.ts)

    /// One `[[target#anchor|display]]`, as `parseWikiLinks` returns it.
    public struct WikiRef: Sendable, Equatable {
        /// Inside the brackets, as sent to GET /knowledge/resolve.
        public var ref: String
        public var target: String
        public var anchor: String
        public var display: String
        public var embed: Bool
    }

    private static let wikiLink = regex("(!?)\\[\\[([^\\[\\]\\n]+?)\\]\\]")

    private static func split(_ inner: String) -> (target: String, anchor: String, display: String) {
        var inner = inner.replacingOccurrences(of: "\\|", with: "|")
        var display = ""
        var anchor = ""
        if let bar = inner.firstIndex(of: "|") {
            display = String(inner[inner.index(after: bar)...]).trimmingCharacters(in: .whitespacesAndNewlines)
            inner = String(inner[..<bar])
        }
        if let hash = inner.firstIndex(of: "#") {
            anchor = String(inner[inner.index(after: hash)...]).trimmingCharacters(in: .whitespacesAndNewlines)
            inner = String(inner[..<hash])
        }
        return (inner.trimmingCharacters(in: .whitespacesAndNewlines), anchor, display)
    }

    /// Every `[[link]]` outside code, in order.
    public static func wikiRefs(_ md: String) -> [WikiRef] {
        var out: [WikiRef] = []
        _ = eachLine(md) { line, scan in
            for m in wikiLink.matches(in: scan as String, range: NSRange(location: 0, length: scan.length)) {
                let raw = line.substring(with: m.range) as NSString
                let bang = m.range(at: 1).length
                let inner = raw.substring(with: NSRange(location: bang + 2, length: raw.length - bang - 4))
                let s = split(inner)
                if s.target.isEmpty && s.anchor.isEmpty { continue }
                out.append(WikiRef(ref: inner.replacingOccurrences(of: "\\|", with: "|"), target: s.target, anchor: s.anchor, display: s.display, embed: bang > 0))
            }
            return nil
        }
        return out
    }

    /// Text shown for a link with no "|display" (`defaultLabel`).
    public static func defaultLabel(target: String, anchor: String, display: String) -> String {
        if !display.isEmpty { return display }
        if target.isEmpty { return anchor }
        let title = target.components(separatedBy: "/").last ?? target
        return anchor.isEmpty ? title : "\(title) › \(anchor)"
    }

    /// JavaScript's encodeURIComponent: everything but A–Z a–z 0–9 - _ . ! ~ * ' ( ) as UTF-8 %XX.
    public static func encodeURIComponent(_ s: String) -> String {
        s.addingPercentEncoding(withAllowedCharacters: uriComponentAllowed) ?? s
    }

    private static let uriComponentAllowed = CharacterSet(charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.!~*'()")

    // MARK: Code fences (web/lib/code-diff.ts)

    private static let languageByFence: [String: String] = [
        "ts": "typescript", "typescript": "typescript", "tsx": "tsx", "js": "javascript", "javascript": "javascript", "jsx": "jsx", "json": "json",
        "go": "go", "golang": "go", "py": "python", "python": "python", "rb": "ruby", "ruby": "ruby", "rs": "rust", "rust": "rust", "java": "java",
        "kt": "kotlin", "kotlin": "kotlin", "swift": "swift", "c": "c", "cpp": "cpp", "c++": "cpp", "cs": "csharp", "csharp": "csharp", "php": "php",
        "sh": "shellscript", "bash": "shellscript", "shell": "shellscript", "zsh": "shellscript", "yaml": "yaml", "yml": "yaml", "toml": "toml",
        "md": "markdown", "markdown": "markdown", "html": "html", "css": "css", "scss": "scss", "sql": "sql", "dockerfile": "docker", "make": "make", "makefile": "make",
    ]

    /// Shiki's language for a fence's info string ("```ts"), or nil (plain text): `langFromFence`.
    public static func language(fromFence info: String) -> String? {
        let word = info.trimmingCharacters(in: .whitespacesAndNewlines).split(whereSeparator: \.isWhitespace).first.map { $0.lowercased() } ?? ""
        return languageByFence[word]
    }

    /// The label a chat code block's header shows: the info's first word, or "text".
    public static func fenceLabel(_ info: String) -> String {
        info.trimmingCharacters(in: .whitespacesAndNewlines).split(whereSeparator: \.isWhitespace).first.map(String.init) ?? "text"
    }

    private static func regex(_ pattern: String) -> NSRegularExpression {
        // The patterns are literals above; a typo is a programming error caught by the tests.
        try! NSRegularExpression(pattern: pattern)
    }
}

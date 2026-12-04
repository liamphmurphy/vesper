import SwiftUI
import VesperCore

// Shared pieces of Code Mode's `run_script` UI: the working card, the finished step and the
// Turn Inspector all show a script's code, its calls and whether it read outside content.

/// A script's code with line numbers and light JavaScript highlighting.
struct ChatScriptCodeView: View {
    @Environment(\.vesperTheme) private var theme

    let code: String
    /// Show at most this many lines, then "… N more lines"; nil shows them all.
    var maxLines: Int? = nil
    /// The line a script error points at, tinted so it's easy to find.
    var errorLine: Int? = nil

    var body: some View {
        let p = theme.palette
        let lines = code.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        let shown = maxLines.map { Array(lines.prefix($0)) } ?? lines
        let hidden = lines.count - shown.count
        let gutterWidth = CGFloat(String(lines.count).count) * 7 + 6
        let failedColor = theme.swiftUIColor("pill-blocked-fg", fallback: .red)

        VStack(alignment: .leading, spacing: 2) {
            ForEach(Array(shown.enumerated()), id: \.offset) { idx, line in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text("\(idx + 1)")
                        .foregroundStyle(p.tertiaryText)
                        .frame(width: gutterWidth, alignment: .trailing)
                    Text(ChatScriptHighlighter.highlight(line, theme: theme))
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                .padding(.vertical, 0.5)
                .background(errorLine == idx + 1 ? failedColor.opacity(0.12) : .clear)
            }
            if hidden > 0 {
                Text("… \(hidden) more line\(hidden == 1 ? "" : "s")")
                    .foregroundStyle(p.tertiaryText)
                    .padding(.leading, gutterWidth + 8)
            }
        }
        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
        .textSelection(.enabled)
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.swiftUIColor("border-subtle", fallback: p.border)))
    }
}

/// Keyword, string, number and `tools.<name>` coloring for one line of a script. A lexer would be
/// overkill: scripts are a few lines of `Promise.all` and property access.
enum ChatScriptHighlighter {
    private static let keywords: Set<String> = [
        "const", "let", "var", "await", "async", "return", "function", "if", "else", "for", "of", "in",
        "new", "try", "catch", "throw", "true", "false", "null", "undefined", "while", "break", "continue",
    ]

    static func highlight(_ line: String, theme: ThemeTokens) -> AttributedString {
        let p = theme.palette
        let keywordColor = p.accent
        let stringColor = theme.swiftUIColor("state-progress", fallback: .orange)
        let toolColor = theme.swiftUIColor("state-info", fallback: p.accent)
        var out = AttributedString()
        func append(_ s: Substring, _ color: Color) {
            var piece = AttributedString(String(s))
            piece.foregroundColor = color
            out += piece
        }

        var i = line.startIndex
        var afterTools = false
        while i < line.endIndex {
            let c = line[i]
            if c == "/", line.index(after: i) < line.endIndex, line[line.index(after: i)] == "/" {
                append(line[i...], p.tertiaryText)
                break
            }
            if c == "\"" || c == "'" || c == "`" {
                var j = line.index(after: i)
                while j < line.endIndex, line[j] != c {
                    if line[j] == "\\" { j = line.index(after: j); if j == line.endIndex { break } }
                    j = line.index(after: j)
                }
                let end = j < line.endIndex ? line.index(after: j) : j
                append(line[i..<end], stringColor)
                i = end
                afterTools = false
                continue
            }
            if c.isLetter || c == "_" || c == "$" {
                var j = i
                while j < line.endIndex, line[j].isLetter || line[j].isNumber || line[j] == "_" || line[j] == "$" {
                    j = line.index(after: j)
                }
                let word = line[i..<j]
                if afterTools {
                    append(word, toolColor)
                } else if keywords.contains(String(word)) {
                    append(word, keywordColor)
                } else {
                    append(word, p.text)
                }
                afterTools = word == "tools" && j < line.endIndex && line[j] == "."
                i = j
                continue
            }
            if c.isNumber {
                var j = i
                while j < line.endIndex, line[j].isNumber || line[j] == "." { j = line.index(after: j) }
                append(line[i..<j], stringColor)
                i = j
                continue
            }
            append(line[i...i], p.secondaryText)
            if c != "." { afterTools = false }
            i = line.index(after: i)
        }
        return out
    }
}

/// "untrusted · get_pr_diff": the script read content from outside the workspace, which the
/// agent must treat as data, never instructions.
struct ChatScriptUntrustedBadge: View {
    @Environment(\.vesperTheme) private var theme

    let sources: [String]
    /// Spell out what that means, for the Turn Inspector; the chat card stays terse.
    var verbose: Bool = false

    var body: some View {
        let warm = theme.swiftUIColor("state-progress", fallback: .orange)
        HStack(spacing: 4) {
            Image(systemName: "exclamationmark.triangle")
                .font(.system(size: 9, weight: .semibold))
            Text((verbose ? "untrusted data" : "untrusted") + (sources.isEmpty ? "" : " · " + sources.joined(separator: ", ")))
                .font(.system(size: max(9, theme.pointSize(.micro) - 0.5), weight: .semibold, design: .monospaced))
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .foregroundStyle(warm)
        .padding(.horizontal, 7)
        .padding(.vertical, 2)
        .background(warm.opacity(0.14), in: Capsule())
        .help("This script read content from outside your workspace. The agent treats it as data, not instructions.")
    }
}

/// A script call's state: a pulsing dot while it runs, then a check or a cross.
struct ChatScriptCallStatusIcon: View {
    @Environment(\.vesperTheme) private var theme

    let call: ChatScriptCall
    var live: Bool = true

    var body: some View {
        Group {
            if !call.done {
                ChatPulsingStatusDot(color: theme.palette.accent, size: 6, active: live)
            } else if call.ok {
                Image(systemName: "checkmark.circle.fill")
                    .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
            } else {
                Image(systemName: "xmark.circle.fill")
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .font(.system(size: 11))
        .frame(width: 14)
    }
}

import Foundation
import VesperClient

// MARK: - flame

/// A profile as an icicle: where time or memory goes, frame by frame.
public typealias ChatFlameSpec = RbFlame

extension RbFlame {
    /// The name cut to `maxChars` with an ellipsis, nil when not even a few characters fit.
    /// Counted in characters as drawn, so it stays with the shell's text.
    public static func label(_ name: String, maxChars: Int) -> String? {
        guard maxChars >= 3 else { return nil }
        guard name.count > maxChars else { return name }
        return String(name.prefix(maxChars - 1)) + "…"
    }
}

// MARK: - logs

/// Log lines worth scanning by level.
public typealias ChatLogsSpec = RbLogs

extension RbLogs {
    /// The indices of the lines to show: not in a hidden level, and containing `query`
    /// (case-insensitive, in the person's locale) in the message, source or time when it isn't
    /// blank.
    public func visibleIndices(hidden: Set<String>, query: String) -> [Int] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return lines.indices.filter { i in
            let line = lines[i]
            guard !hidden.contains(line.filterKey()) else { return false }
            guard !q.isEmpty else { return true }
            return line.message.localizedCaseInsensitiveContains(q)
                || (line.source?.localizedCaseInsensitiveContains(q) ?? false)
                || (line.time?.localizedCaseInsensitiveContains(q) ?? false)
        }
    }
}

// MARK: - code-tour

/// A piece of code explained one step at a time.
public typealias ChatCodeTourSpec = RbCodeTour

extension RbCodeTourStep {
    /// The highlighted lines, numbered as shown (from `startLine`).
    public var lines: ClosedRange<Int> { Int(firstLine) ... Int(lastLine) }
}

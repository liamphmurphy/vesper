import Foundation
import VesperClient

// MARK: - stacktrace

/// An error and the frames that led to it.
public struct ChatStacktraceSpec: ChatRichBlockSpec {
    public struct Frame: Sendable, Equatable, Hashable {
        public var function: String?
        public var file: String?
        public var line: Int?
        public var column: Int?
        public var inApp: Bool
        /// The source line, when the trace printed it (Python does).
        public var code: String?
        /// A "Caused by: …" heading that starts a new section of the trace at this frame.
        public var cause: String?

        public init(
            function: String? = nil,
            file: String? = nil,
            line: Int? = nil,
            column: Int? = nil,
            inApp: Bool = true,
            code: String? = nil,
            cause: String? = nil
        ) {
            self.function = function
            self.file = file
            self.line = line
            self.column = column
            self.inApp = inApp
            self.code = code
            self.cause = cause
        }

        /// `path:line`, or the path alone.
        public var location: String? {
            guard let file else { return nil }
            guard let line else { return file }
            return "\(file):\(line)"
        }

        /// The function, or the file's name when the trace didn't name one.
        public var displayName: String {
            if let function { return function }
            if let file { return (file as NSString).lastPathComponent }
            return "?"
        }
    }

    /// One row of the card's frame list.
    public enum Row: Sendable, Equatable, Hashable {
        case frame(Int)
        /// Library frames `start ..< start + count`, folded into one disclosure row.
        case folded(start: Int, count: Int)
    }

    public var title: String?
    public var error: String?
    /// go, swift, python, javascript or java when read from raw text; whatever the block said otherwise.
    public var language: String?
    public var frames: [Frame]

    public init(title: String? = nil, error: String? = nil, language: String? = nil, frames: [Frame]) {
        self.title = title
        self.error = error
        self.language = language
        self.frames = frames
    }

    /// The frame to call out as the first in the person's code. Python prints the innermost
    /// call last, so there it's the last in-app frame.
    public var highlightedFrameIndex: Int? {
        if language?.lowercased() == "python" { return frames.lastIndex(where: \.inApp) }
        return frames.firstIndex(where: \.inApp)
    }

    /// The frame list with each run of two or more consecutive library frames folded into one
    /// row, unless `showAll` or the run (keyed by its first index) is in `expanded`. A trace with
    /// no in-app frame folds nothing: hiding everything would leave nothing to read.
    public func rows(showAll: Bool, expanded: Set<Int> = []) -> [Row] {
        guard !showAll, frames.contains(where: \.inApp) else { return frames.indices.map(Row.frame) }
        var rows: [Row] = []
        var i = 0
        while i < frames.count {
            guard !frames[i].inApp else { rows.append(.frame(i)); i += 1; continue }
            var end = i + 1
            while end < frames.count, !frames[end].inApp, frames[end].cause == nil { end += 1 }
            let count = end - i
            if count >= 2, !expanded.contains(i) {
                rows.append(.folded(start: i, count: count))
            } else {
                rows.append(contentsOf: (i ..< end).map(Row.frame))
            }
            i = end
        }
        return rows
    }

    /// The trace as plain text, for Copy trace.
    public var plainText: String {
        var out: [String] = []
        if let error { out.append(error) }
        for frame in frames {
            if let cause = frame.cause { out.append(cause) }
            var line = "    at \(frame.displayName)"
            if let location = frame.location { line += " (\(location)\(frame.column.map { ":\($0)" } ?? ""))" }
            out.append(line)
        }
        return out.joined(separator: "\n")
    }

    // MARK: Parsing

    public static func parse(_ code: String) -> Result<ChatStacktraceSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbStacktrace(source: code) }) { (r: RbStacktrace) in
            ChatStacktraceSpec(title: r.title, error: r.error, language: r.language, frames: r.frames.map { f in
                Frame(
                    function: f.function,
                    file: f.file,
                    line: f.line.map { Int($0) },
                    column: f.column.map { Int($0) },
                    inApp: f.inApp,
                    code: f.code,
                    cause: f.cause
                )
            })
        }
    }

    // MARK: Fallback

    public var markdownFallback: String {
        var out: [String] = []
        if let title { out.append("**\(title)**") }
        if let error { out.append(EngText.fenced(error, info: "text")) }
        let highlighted = highlightedFrameIndex
        var list: [String] = []
        for (i, frame) in frames.enumerated() {
            if let cause = frame.cause { list.append("\n*\(cause)*\n") }
            var line = "\(i + 1). `\(frame.displayName)`"
            if let location = frame.location { line += " · `\(location)`" }
            if i == highlighted { line += " ← first frame in your code" } else if !frame.inApp { line += " (library)" }
            list.append(line)
        }
        out.append(list.joined(separator: "\n"))
        return out.joined(separator: "\n\n")
    }
}

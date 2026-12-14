import Foundation
import VesperClient

// MARK: - stacktrace

/// An error and the frames that led to it.
public typealias ChatStacktraceSpec = RbStacktrace

extension RbStackFrame {
    /// `path:line`, or the path alone.
    public var location: String? { rbStackFrameDisplay(frame: self).location }

    /// The function, or the file's name when the trace didn't name one.
    public var displayName: String { rbStackFrameDisplay(frame: self).displayName }
}

extension RbStacktrace: ChatRichBlockSpec {
    public typealias Frame = RbStackFrame
    /// One row of the card's frame list: a frame, or a run of library frames folded into one.
    public typealias Row = RbStackRow

    /// The frame to call out as the first in the person's code (the last in-app one for Python).
    public var highlightedFrameIndex: Int? {
        rbStacktraceHighlightedFrame(spec: self).map(Int.init)
    }

    /// The frame list with each run of two or more consecutive library frames folded into one
    /// row, unless `showAll` or the run (keyed by its first index) is in `expanded`.
    public func rows(showAll: Bool, expanded: Set<Int> = []) -> [Row] {
        rbStacktraceRows(spec: self, showAll: showAll, expanded: expanded.map(Int64.init))
    }

    /// The trace as plain text, for Copy trace.
    public var plainText: String { rbStacktracePlainText(spec: self) }

    public static func parse(_ code: String) -> Result<ChatStacktraceSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbStacktrace(source: code) }
    }

    public var markdownFallback: String { rbStacktraceMarkdownFallback(spec: self) }
}

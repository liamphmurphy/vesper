import Foundation
import VesperClient

/// Thin Swift adapter over Rust `scenes/embeds/mermaid/gantt.rs`.
typealias MermaidGantt = EmGanttChart

extension MermaidGantt {
    typealias Task = EmGanttTask

    static func parse(_ doc: MermaidSource) throws(NativeMermaidError) -> MermaidGantt {
        do {
            return try emMermaidParseGantt(doc: doc)
        } catch let e as EmMermaidError {
            throw NativeMermaidError(e)
        } catch {
            throw .syntax(line: Int(doc.headerLine), message: "failed to parse gantt chart")
        }
    }
}

struct GanttDateFormat {
    let pattern: String

    init(_ pattern: String) {
        self.pattern = pattern
    }

    func parse(_ input: String) -> Int64? {
        emGanttParseDate(pattern: pattern, input: input)
    }
}


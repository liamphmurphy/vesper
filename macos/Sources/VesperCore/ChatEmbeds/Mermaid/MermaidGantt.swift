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

enum GanttTime {
    static let minute: Int64 = 60_000
    static let hour: Int64 = 3_600_000
    static let day: Int64 = 86_400_000

    typealias Step = EmGanttStep

    static func dayNumber(_ ms: Int64) -> Int64 {
        emGanttDayNumber(ms: ms)
    }

    static func weekday(_ dayNumber: Int64) -> Int {
        Int(emGanttWeekday(dayNumber: dayNumber))
    }

    static func ticks(from lo: Int64, to hi: Int64, width: Double, fixed: Step?, format: String?) -> (times: [Int64], format: String) {
        let res = emGanttTicks(lo: lo, hi: hi, width: width, fixed: fixed, format: format)
        return (res.times, res.format)
    }

    static func format(_ ms: Int64, _ f: String) -> String {
        emGanttFormatTime(ms: ms, format: f)
    }
}

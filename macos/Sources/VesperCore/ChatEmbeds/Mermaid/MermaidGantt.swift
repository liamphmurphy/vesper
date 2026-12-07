import Foundation
import VesperClient

/// Thin Swift adapter over Rust `scenes/embeds/mermaid/gantt.rs`.
struct MermaidGantt {
    struct Task {
        var name: String
        var section: Int
        var done = false, active = false, crit = false, milestone = false
        var start: Int64 = 0
        var end: Int64 = 0
    }

    var title: String?
    var sections: [String] = [""]
    var tasks: [Task] = []
    var axisFormat: String?
    var tickInterval: GanttTime.Step?

    static func parse(_ doc: MermaidSource) throws(NativeMermaidError) -> MermaidGantt {
        let parsed: EmGanttChart
        do {
            parsed = try emMermaidParseGantt(doc: doc.emSource)
        } catch let e as EmMermaidError {
            throw NativeMermaidError(e)
        } catch {
            throw .syntax(line: doc.headerLine, message: "failed to parse gantt chart")
        }
        return MermaidGantt(
            title: parsed.title,
            sections: parsed.sections,
            tasks: parsed.tasks.map {
                Task(name: $0.name, section: Int($0.section), done: $0.done, active: $0.active, crit: $0.crit,
                     milestone: $0.milestone, start: $0.start, end: $0.end)
            },
            axisFormat: parsed.axisFormat,
            tickInterval: parsed.tickInterval.map(GanttTime.Step.init)
        )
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

    enum Step: Equatable {
        case fixed(Int64)
        case weeks(Int64)
        case months(Int64)

        init(_ em: EmGanttStep) {
            switch em {
            case .fixed(let ms): self = .fixed(ms)
            case .weeks(let count): self = .weeks(count)
            case .months(let count): self = .months(count)
            }
        }

        var emValue: EmGanttStep {
            switch self {
            case .fixed(let ms): .fixed(ms: ms)
            case .weeks(let count): .weeks(count: count)
            case .months(let count): .months(count: count)
            }
        }
    }

    static func dayNumber(_ ms: Int64) -> Int64 {
        emGanttDayNumber(ms: ms)
    }

    static func weekday(_ dayNumber: Int64) -> Int {
        Int(emGanttWeekday(dayNumber: dayNumber))
    }

    static func ticks(from lo: Int64, to hi: Int64, width: Double, fixed: Step?, format: String?) -> (times: [Int64], format: String) {
        let res = emGanttTicks(lo: lo, hi: hi, width: width, fixed: fixed?.emValue, format: format)
        return (res.times, res.format)
    }

    static func format(_ ms: Int64, _ f: String) -> String {
        emGanttFormatTime(ms: ms, format: f)
    }
}

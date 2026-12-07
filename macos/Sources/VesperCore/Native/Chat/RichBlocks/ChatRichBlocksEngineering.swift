import Foundation
import VesperClient

// MARK: - Engineering rich blocks
//
// run and changeset live here; stacktrace in `ChatRichBlocksEngineering+Stacktrace.swift`; flame,
// logs and code-tour in `ChatRichBlocksEngineering+Profiles.swift`; cron in
// `ChatRichBlocksEngineering+Cron.swift`.
// Parsing is the Rust core's (`rust/vesper-client/src/rich_blocks/engineering`); everything a
// card derives (summaries, folding, totals) is computed in these files so it's unit-tested and
// the views only draw.

// MARK: - Shared text helpers

/// Text plumbing the engineering cards share.
enum EngText {
    /// The text's lines, CRLF folded to LF.
    static func lines(_ text: String) -> [String] {
        text.replacingOccurrences(of: "\r\n", with: "\n")
            .split(separator: "\n", omittingEmptySubsequences: false)
            .map(String.init)
    }

    /// "a", "a and b", "a, b and c".
    static func list(_ items: [String], conjunction: String = "and") -> String {
        switch items.count {
        case 0: return ""
        case 1: return items[0]
        default: return items.dropLast().joined(separator: ", ") + " \(conjunction) " + items[items.count - 1]
        }
    }

    /// "1 file", "3 files".
    static func count(_ n: Int, _ singular: String, _ plural: String? = nil) -> String {
        "\(n) \(n == 1 ? singular : (plural ?? singular + "s"))"
    }

    /// A fenced code block whose fence is longer than any backtick run inside, so pasted output
    /// that has fences of its own can't close it early.
    static func fenced(_ body: String, info: String = "") -> String {
        var longest = 0
        var run = 0
        for ch in body {
            if ch == "`" { run += 1; longest = max(longest, run) } else { run = 0 }
        }
        let fence = String(repeating: "`", count: max(3, longest + 1))
        return "\(fence)\(info)\n\(body)\n\(fence)"
    }

    // MARK: Number limits

    /// Counts, line counts and line numbers a block gives are clamped here (the Rust parsers
    /// clamp to the same): far above any real value, yet low enough that summing them or adding
    /// a line count can't overflow and trap while a card draws.
    static let countLimit = 1_000_000_000

    /// Durations above this (about 31 years) are dropped by the parser: a bigger one is a
    /// mistake, and formatting it would convert a Double too large for an Int.
    static let durationLimitMs = 1e12

    static func clamped(_ n: Int) -> Int {
        min(max(n, 0), countLimit)
    }
}

// MARK: - run

/// A command and what it printed: one or more runs (a failing repro, then the passing fix).
public struct ChatRunSpec: ChatRichBlockSpec {
    /// Test counts for a run.
    public struct Summary: Sendable, Equatable, Hashable {
        public var passed: Int
        public var failed: Int
        public var skipped: Int

        public init(passed: Int = 0, failed: Int = 0, skipped: Int = 0) {
            self.passed = EngText.clamped(passed)
            self.failed = EngText.clamped(failed)
            self.skipped = EngText.clamped(skipped)
        }

        public var total: Int { passed + failed + skipped }

        /// "14 passed · 1 failed · 2 skipped", naming only the counts that aren't zero.
        public var text: String {
            var parts: [String] = []
            if passed > 0 { parts.append("\(passed) passed") }
            if failed > 0 { parts.append("\(failed) failed") }
            if skipped > 0 { parts.append("\(skipped) skipped") }
            return parts.isEmpty ? "No tests" : parts.joined(separator: " · ")
        }
    }

    /// One failing test.
    public struct Failure: Sendable, Equatable, Hashable {
        public var name: String
        public var message: String?
        /// `path:line`.
        public var location: String?

        public init(name: String, message: String? = nil, location: String? = nil) {
            self.name = name
            self.message = message
            self.location = location
        }
    }

    /// Whether a run passed, from its exit code or, without one, its test counts.
    public enum Outcome: Sendable, Equatable, Hashable {
        case passed
        case failed
    }

    public struct Run: Sendable, Equatable, Hashable {
        public var label: String?
        public var command: String
        public var exitCode: Int?
        public var durationMs: Double?
        public var summary: Summary?
        public var failures: [Failure]
        public var output: String?

        public init(
            label: String? = nil,
            command: String,
            exitCode: Int? = nil,
            durationMs: Double? = nil,
            summary: Summary? = nil,
            failures: [Failure] = [],
            output: String? = nil
        ) {
            self.label = label
            self.command = command
            self.exitCode = exitCode
            self.durationMs = durationMs
            self.summary = summary
            self.failures = failures
            self.output = output
        }

        public var outcome: Outcome? {
            if let exitCode { return exitCode == 0 ? .passed : .failed }
            guard let summary, summary.total > 0 else { return nil }
            return summary.failed > 0 ? .failed : .passed
        }

        /// The pill text: "exit 1", or "failed"/"passed" when only the counts are known.
        public var outcomeLabel: String? {
            if let exitCode { return "exit \(exitCode)" }
            switch outcome {
            case .passed: return "passed"
            case .failed: return "failed"
            case nil: return nil
            }
        }

        public var outputLineCount: Int {
            guard let output, !output.isEmpty else { return 0 }
            return EngText.lines(output).count
        }

        public var durationText: String? {
            durationMs.map(ChatRunSpec.formatDuration(ms:))
        }
    }

    public var title: String?
    public var runs: [Run]

    public init(title: String? = nil, runs: [Run]) {
        self.title = title
        self.runs = runs
    }

    // MARK: Parsing

    public static func parse(_ code: String) -> Result<ChatRunSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbRun(source: code) }) { (r: RbRun) in
            ChatRunSpec(title: r.title, runs: r.runs.map { run in
                Run(
                    label: run.label,
                    command: run.command,
                    exitCode: run.exitCode.map { Int($0) },
                    durationMs: run.durationMs,
                    summary: run.summary.map { Summary($0) },
                    failures: run.failures.map { Failure(name: $0.name, message: $0.message, location: $0.location) },
                    output: run.output
                )
            })
        }
    }

    /// "850 ms", "2.41 s", "1 m 12 s", "1 h 4 m".
    public static func formatDuration(ms: Double) -> String {
        // Parsing drops what's out of range; clamping here too keeps the Int conversion below
        // from trapping on a value set in code.
        let ms = min(max(0, ms), EngText.durationLimitMs)
        if ms < 1000 { return "\(Int(ms.rounded())) ms" }
        if ms < 60_000 { return String(format: "%.2f s", ms / 1000) }
        let totalSeconds = Int((ms / 1000).rounded())
        if totalSeconds < 3600 { return "\(totalSeconds / 60) m \(totalSeconds % 60) s" }
        return "\(totalSeconds / 3600) h \((totalSeconds % 3600) / 60) m"
    }

    // MARK: Fallback

    public var markdownFallback: String {
        var out: [String] = []
        if let title { out.append("**\(title)**") }
        for run in runs {
            var head: [String] = []
            if let label = run.label { head.append("**\(label)**") }
            if let outcome = run.outcomeLabel { head.append(outcome) }
            if let duration = run.durationText { head.append(duration) }
            if !head.isEmpty { out.append(head.joined(separator: " · ")) }
            out.append(EngText.fenced("$ \(run.command)", info: "sh"))
            if let summary = run.summary { out.append(summary.text) }
            if !run.failures.isEmpty {
                out.append(run.failures.map { f in
                    var line = "- **\(f.name)**"
                    if let message = f.message { line += ": \(message.replacingOccurrences(of: "\n", with: " "))" }
                    if let location = f.location { line += " (`\(location)`)" }
                    return line
                }.joined(separator: "\n"))
            }
            if let output = run.output { out.append(EngText.fenced(output, info: "text")) }
        }
        return out.joined(separator: "\n\n")
    }
}

extension ChatRunSpec.Summary {
    /// The counts as the Rust parser read them, set as they are: it already clamped the counts
    /// a block or a totals line gives, and a sum it read across a pytest or jest line is left
    /// unclamped, as Swift's parser left it.
    init(_ summary: RbRunSummary) {
        self.init()
        passed = Int(summary.passed)
        failed = Int(summary.failed)
        skipped = Int(summary.skipped)
    }
}

// MARK: - changeset

/// The files a change touched.
public struct ChatChangesetSpec: ChatRichBlockSpec {
    public enum Status: String, Sendable, Equatable, Hashable {
        case added, modified, deleted, renamed

        /// The badge letter.
        public var letter: String {
            switch self {
            case .added: "A"
            case .modified: "M"
            case .deleted: "D"
            case .renamed: "R"
            }
        }

        init(_ status: RbChangeStatus) {
            switch status {
            case .added: self = .added
            case .modified: self = .modified
            case .deleted: self = .deleted
            case .renamed: self = .renamed
            }
        }
    }

    public struct File: Sendable, Equatable, Hashable {
        public var path: String
        public var status: Status
        /// A renamed file's old path.
        public var from: String?
        public var additions: Int?
        public var deletions: Int?
        /// Whether git reported the file as binary (no line counts).
        public var binary: Bool
        public var note: String?

        public init(
            path: String,
            status: Status = .modified,
            from: String? = nil,
            additions: Int? = nil,
            deletions: Int? = nil,
            binary: Bool = false,
            note: String? = nil
        ) {
            self.path = path
            self.status = status
            self.from = from
            self.additions = additions
            self.deletions = deletions
            self.binary = binary
            self.note = note
        }

        /// The directory part with its trailing slash ("" at the root), dimmed in the card.
        public var directory: String {
            guard let slash = path.lastIndex(of: "/") else { return "" }
            return String(path[...slash])
        }

        /// The file's name, emphasized in the card.
        public var fileName: String {
            guard let slash = path.lastIndex(of: "/") else { return path }
            return String(path[path.index(after: slash)...])
        }

        public var changedLines: Int { (additions ?? 0) + (deletions ?? 0) }
    }

    public var title: String?
    public var files: [File]

    public init(title: String? = nil, files: [File]) {
        self.title = title
        self.files = files
    }

    public var totalAdditions: Int { files.reduce(0) { $0 + ($1.additions ?? 0) } }
    public var totalDeletions: Int { files.reduce(0) { $0 + ($1.deletions ?? 0) } }
    public var hasLineCounts: Bool { files.contains { $0.additions != nil || $0.deletions != nil } }
    /// The most lines any one file changed, the scale for every row's bar.
    public var maxChangedLines: Int { files.map(\.changedLines).max() ?? 0 }

    /// "4 files · +334 −41", the counts left out when no file has them.
    public var summaryText: String {
        var text = EngText.count(files.count, "file")
        if hasLineCounts { text += " · +\(totalAdditions) −\(totalDeletions)" }
        return text
    }

    // MARK: Parsing

    public static func parse(_ code: String) -> Result<ChatChangesetSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbChangeset(source: code) }) { (r: RbChangeset) in
            ChatChangesetSpec(title: r.title, files: r.files.map { f in
                File(
                    path: f.path,
                    status: Status(f.status),
                    from: f.from,
                    additions: f.additions.map { Int($0) },
                    deletions: f.deletions.map { Int($0) },
                    binary: f.binary,
                    note: f.note
                )
            })
        }
    }

    // MARK: Fallback

    public var markdownFallback: String {
        var out: [String] = []
        if let title { out.append("**\(title)**") }
        out.append(summaryText)
        out.append(files.map { file in
            var line = "- `\(file.status.letter)` "
            line += file.from.map { "`\($0)` → `\(file.path)`" } ?? "`\(file.path)`"
            var counts: [String] = []
            if let a = file.additions { counts.append("+\(a)") }
            if let d = file.deletions { counts.append("−\(d)") }
            if file.binary { counts.append("binary") }
            if !counts.isEmpty { line += " (\(counts.joined(separator: " ")))" }
            if let note = file.note { line += ": \(note)" }
            return line
        }.joined(separator: "\n"))
        return out.joined(separator: "\n\n")
    }
}

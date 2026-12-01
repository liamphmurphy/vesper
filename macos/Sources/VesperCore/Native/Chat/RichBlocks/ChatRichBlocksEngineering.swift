import Foundation

// MARK: - Engineering rich blocks
//
// run and changeset live here; stacktrace in `ChatRichBlocksEngineering+Stacktrace.swift`; flame,
// logs and code-tour in `ChatRichBlocksEngineering+Profiles.swift`; cron in
// `ChatRichBlocksEngineering+Cron.swift`.
// Everything a card derives (summaries, folding, totals) is computed in these files so it's
// unit-tested and the views only draw.

// MARK: - Shared text helpers

/// Text plumbing the engineering parsers share. Raw-text modes read pasted terminal output, so
/// lines arrive with CRLF endings, tabs and fences of their own.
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

    /// Leading whitespace width, a tab counting as four columns.
    static func indent(_ line: String) -> Int {
        var width = 0
        for ch in line {
            if ch == " " { width += 1 } else if ch == "\t" { width += 4 } else { break }
        }
        return width
    }

    static func isBlank(_ line: String) -> Bool {
        line.allSatisfy(\.isWhitespace)
    }

    static func trimmed(_ s: some StringProtocol) -> String {
        s.trimmingCharacters(in: .whitespaces)
    }

    // MARK: Number limits

    /// Counts, line counts and line numbers a block gives are clamped here: far above any real
    /// value, yet low enough that summing them or adding a line count can't overflow and trap
    /// while a card draws.
    static let countLimit = 1_000_000_000

    /// Durations above this (about 31 years) are dropped: a bigger one is a mistake, and
    /// formatting it would convert a Double too large for an Int.
    static let durationLimitMs = 1e12

    static func clamped(_ n: Int) -> Int {
        min(max(n, 0), countLimit)
    }

    /// Digits read from text as a clamped count; nil when they don't fit an Int at all.
    static func clampedCount(_ digits: some StringProtocol) -> Int? {
        Int(digits).map(clamped)
    }

    /// The duration when it's finite and below `durationLimitMs`, else nil.
    static func duration(_ ms: Double?) -> Double? {
        guard let ms, ms.isFinite, ms <= durationLimitMs else { return nil }
        return ms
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
        if !ChatRichBlockJSON.looksLikeJSON(code) { return parseRaw(code) }
        switch ChatRichBlockJSON.object(code, kind: .run) {
        case .failure(let error): return .failure(error)
        case .success(let obj):
            let runs = ChatRichBlockJSON.objects(obj, "runs").compactMap(run(from:))
            guard !runs.isEmpty else {
                return .failure(ChatVisualizationError("A run block needs a runs list, each run with a command."))
            }
            return .success(ChatRunSpec(title: ChatRichBlockJSON.string(obj, "title"), runs: runs))
        }
    }

    private static func run(from obj: [String: JSONValue]) -> Run? {
        guard let command = ChatRichBlockJSON.string(obj, "command", "cmd") else { return nil }
        let output = obj["output"]?.stringValue.flatMap { $0.isEmpty ? nil : $0 }
        var summary: Summary?
        if let s = obj["summary"]?.objectVal {
            summary = Summary(
                passed: ChatRichBlockJSON.int(s, "passed") ?? 0,
                failed: ChatRichBlockJSON.int(s, "failed") ?? 0,
                skipped: ChatRichBlockJSON.int(s, "skipped") ?? 0
            )
        }
        var failures = ChatRichBlockJSON.objects(obj, "failures").compactMap { f -> Failure? in
            let name = ChatRichBlockJSON.string(f, "name", "test")
            let message = ChatRichBlockJSON.string(f, "message")
            let location = ChatRichBlockJSON.string(f, "location")
            guard let label = name ?? location ?? (message == nil ? nil : "Failure") else { return nil }
            return Failure(name: label, message: message, location: location)
        }
        var exitCode = ChatRichBlockJSON.int(obj, "exitCode", "exit")
        var durationMs = EngText.duration(ChatRichBlockJSON.number(obj, "durationMs"))
        // A block that gave the output but not what it says fills the gaps from it; what the
        // persona wrote always wins.
        if let output {
            let derived = analyze(output: output)
            if summary == nil { summary = derived.summary }
            if failures.isEmpty { failures = derived.failures }
            if exitCode == nil { exitCode = derived.exitCode }
            if durationMs == nil { durationMs = derived.durationMs }
        }
        return Run(
            label: ChatRichBlockJSON.string(obj, "label"),
            command: command,
            exitCode: exitCode,
            durationMs: durationMs,
            summary: summary,
            failures: failures,
            output: output
        )
    }

    /// Raw text: each line starting with `$ ` begins a run, and the lines after it are its output.
    private static func parseRaw(_ code: String) -> Result<ChatRunSpec, ChatVisualizationError> {
        var lines = EngText.lines(code)
        while let first = lines.first, EngText.isBlank(first) { lines.removeFirst() }
        guard let first = lines.first, first.hasPrefix("$ ") else {
            return .failure(ChatVisualizationError("A run block needs a command: start raw text with a `$ ` line."))
        }
        var runs: [Run] = []
        var command = ""
        var output: [String] = []
        func flush() {
            while let last = output.last, EngText.isBlank(last) { output.removeLast() }
            let text = output.joined(separator: "\n")
            let derived = analyze(output: text)
            runs.append(Run(
                command: command,
                exitCode: derived.exitCode,
                durationMs: derived.durationMs,
                summary: derived.summary,
                failures: derived.failures,
                output: text.isEmpty ? nil : text
            ))
        }
        for line in lines {
            if line.hasPrefix("$ ") {
                if !command.isEmpty { flush() }
                command = EngText.trimmed(line.dropFirst(2))
                output = []
            } else {
                output.append(line)
            }
        }
        if !command.isEmpty { flush() }
        guard !runs.isEmpty else {
            return .failure(ChatVisualizationError("A run block needs a command after `$ `."))
        }
        return .success(ChatRunSpec(runs: runs))
    }

    // MARK: Reading test output

    /// What a command's output says about itself.
    public struct OutputAnalysis: Sendable, Equatable {
        public var summary: Summary?
        public var failures: [Failure]
        public var exitCode: Int?
        public var durationMs: Double?
    }

    /// Reads test counts, failures, the exit status and the duration from Go test, XCTest,
    /// pytest, jest/vitest and cargo output. Totals a runner prints at the end win over counting
    /// its per-test lines; the exit code is only taken when the output states it.
    public static func analyze(output: String) -> OutputAnalysis {
        var reader = EngRunOutputReader()
        for line in EngText.lines(output) { reader.read(line) }
        return reader.result()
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

/// Reads test runner output line by line. Each runner's lines are distinctive enough that one
/// pass can read them all without first guessing which runner printed them.
struct EngRunOutputReader {
    private enum Status { case passed, failed, skipped }

    private struct TestResult {
        var name: String
        var status: Status
        var location: String?
        var messages: [String] = []
    }

    private var results: [TestResult] = []
    private var indexByName: [String: Int] = [:]
    /// Messages read before their test's result line (go test -v prints them first).
    private var pending: [String: (location: String?, messages: [String])] = [:]
    private var currentGoTest: String?
    private var lastResultName: String?
    private var lastMessageTarget: String?
    private var lastMessageIndent = 0
    private var cargoPanicTarget: String?

    private var xctestTotals: (executed: Int, skipped: Int, failed: Int, seconds: Double?)?
    private var cargoTotals: ChatRunSpec.Summary?
    private var cargoSeconds: Double?
    private var pytestTotals: (summary: ChatRunSpec.Summary, seconds: Double?)?
    private var jestTotals: ChatRunSpec.Summary?
    private var jestSeconds: Double?
    private var packageSeconds: [Double] = []
    private var exitCode: Int?

    mutating func read(_ line: String) {
        if readGo(line) { return }
        if readXCTest(line) { return }
        if readCargo(line) { return }
        if readPytest(line) { return }
        if readJest(line) { return }
        if let m = line.wholeMatch(of: /\s*(?:exit status|Process completed with exit code|exited with code) (\d+)\.?\s*/), let code = Int(m.1) {
            exitCode = code
        }
    }

    // MARK: Go test

    private mutating func readGo(_ line: String) -> Bool {
        if let m = line.wholeMatch(of: /=== (?:RUN|CONT|PAUSE|NAME)\s+(\S+)\s*/) {
            currentGoTest = String(m.1)
            lastResultName = nil
            lastMessageTarget = nil
            return true
        }
        if let m = line.wholeMatch(of: /\s*--- (FAIL|PASS|SKIP): (.+?)(?: \((\d+(?:\.\d+)?)s\))?\s*/) {
            let status: Status = m.1 == "FAIL" ? .failed : (m.1 == "PASS" ? .passed : .skipped)
            let name = String(m.2)
            record(name, status)
            if let early = pending.removeValue(forKey: name), let i = indexByName[name] {
                results[i].location = results[i].location ?? early.location
                results[i].messages.insert(contentsOf: early.messages, at: 0)
            }
            lastResultName = name
            lastMessageTarget = nil
            return true
        }
        if let m = line.wholeMatch(of: /(\s+)([\w.\/\\-]+\.go):(\d+): ?(.*)/) {
            guard let target = lastResultName ?? currentGoTest else { return true }
            let location = "\(m.2):\(m.3)"
            let message = String(m.4)
            if let i = indexByName[target], lastResultName == target {
                if results[i].location == nil { results[i].location = location }
                results[i].messages.append(message)
            } else {
                var entry = pending[target] ?? (nil, [])
                if entry.location == nil { entry.location = location }
                entry.messages.append(message)
                pending[target] = entry
            }
            lastMessageTarget = target
            lastMessageIndent = EngText.indent(line)
            return true
        }
        if let target = lastMessageTarget, !EngText.isBlank(line), EngText.indent(line) > lastMessageIndent {
            let text = EngText.trimmed(line)
            if let i = indexByName[target], lastResultName == target, !results[i].messages.isEmpty {
                results[i].messages[results[i].messages.count - 1] += "\n" + text
            } else if var entry = pending[target], !entry.messages.isEmpty {
                entry.messages[entry.messages.count - 1] += "\n" + text
                pending[target] = entry
            }
            return true
        }
        if let m = line.wholeMatch(of: /(?:ok|FAIL)\s+\S+\s+(\d+(?:\.\d+)?)s\s*/), let seconds = Double(m.1) {
            packageSeconds.append(seconds)
            resetGoContext()
            return true
        }
        if !EngText.isBlank(line), EngText.indent(line) == 0 { resetGoContext() }
        return false
    }

    private mutating func resetGoContext() {
        lastResultName = nil
        lastMessageTarget = nil
    }

    // MARK: XCTest

    private mutating func readXCTest(_ line: String) -> Bool {
        if let m = line.firstMatch(of: /Test Case '([^']+)' (passed|failed|skipped)/) {
            let status: Status = m.2 == "passed" ? .passed : (m.2 == "failed" ? .failed : .skipped)
            record(Self.xctestName(m.1), status)
            return true
        }
        if let m = line.wholeMatch(of: /\s*(.+?):(\d+): error: (-\[[^\]]+\]|[\w.]+) : (.*)/) {
            let name = Self.xctestName(m.3)
            let i = record(name, .failed)
            if results[i].location == nil { results[i].location = "\(m.1):\(m.2)" }
            results[i].messages.append(String(m.4))
            return true
        }
        if let m = line.firstMatch(of: /Executed (\d+) tests?, with (?:(\d+) tests? skipped and )?(\d+) failures?(?: \(\d+ unexpected\))?(?: in (\d+(?:\.\d+)?))?/) {
            xctestTotals = (EngText.clampedCount(m.1) ?? 0, m.2.flatMap { EngText.clampedCount($0) } ?? 0, EngText.clampedCount(m.3) ?? 0, m.4.flatMap { Double($0) })
            return true
        }
        return false
    }

    /// `-[Suite testName]` (Darwin) and `Suite.testName` (Linux) both read as `Suite.testName`.
    private static func xctestName(_ raw: Substring) -> String {
        if let m = raw.wholeMatch(of: /-\[(?:\S+\.)?(\S+) (\S+)\]/) { return "\(m.1).\(m.2)" }
        return String(raw)
    }

    // MARK: cargo

    private mutating func readCargo(_ line: String) -> Bool {
        if let m = line.wholeMatch(of: /test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored.*/) {
            let add = ChatRunSpec.Summary(passed: EngText.clampedCount(m.1) ?? 0, failed: EngText.clampedCount(m.2) ?? 0, skipped: EngText.clampedCount(m.3) ?? 0)
            let prior = cargoTotals ?? ChatRunSpec.Summary()
            cargoTotals = ChatRunSpec.Summary(
                passed: prior.passed + add.passed,
                failed: prior.failed + add.failed,
                skipped: prior.skipped + add.skipped
            )
            if let t = line.firstMatch(of: /finished in (\d+(?:\.\d+)?)s/), let seconds = Double(t.1) {
                cargoSeconds = (cargoSeconds ?? 0) + seconds
            }
            return true
        }
        if let m = line.wholeMatch(of: /test (\S+) \.\.\. (FAILED|ok|ignored).*/) {
            record(String(m.1), m.2 == "FAILED" ? .failed : (m.2 == "ok" ? .passed : .skipped))
            return true
        }
        // Rust 1.73+: `thread 'name' panicked at src/lib.rs:10:5:` with the message on the next
        // line; older: `thread 'name' panicked at 'message', src/lib.rs:10:5`.
        if let m = line.wholeMatch(of: /thread '(.+?)' panicked at '(.*)', (.+?):(\d+):\d+\s*/) {
            let i = record(String(m.1), .failed)
            results[i].location = results[i].location ?? "\(m.3):\(m.4)"
            results[i].messages.append(String(m.2))
            return true
        }
        if let m = line.wholeMatch(of: /thread '(.+?)' panicked at (.+?):(\d+):\d+:?\s*(.*)/) {
            let i = record(String(m.1), .failed)
            results[i].location = results[i].location ?? "\(m.2):\(m.3)"
            if !m.4.isEmpty { results[i].messages.append(String(m.4)) }
            cargoPanicTarget = m.4.isEmpty ? String(m.1) : nil
            return true
        }
        if let target = cargoPanicTarget {
            cargoPanicTarget = nil
            if !EngText.isBlank(line), let i = indexByName[target] {
                results[i].messages.append(EngText.trimmed(line))
                return true
            }
        }
        return false
    }

    // MARK: pytest

    private mutating func readPytest(_ line: String) -> Bool {
        if let m = line.wholeMatch(of: /(?:FAILED|ERROR) (\S+?)::(\S+)(?: - (.*))?/) {
            let i = record(String(m.2), .failed)
            results[i].location = results[i].location ?? String(m.1)
            if let message = m.3 { results[i].messages.append(String(message)) }
            return true
        }
        // `==== 1 failed, 10 passed, 2 skipped in 0.12s ====`
        guard line.contains(" in "),
              line.firstMatch(of: /\d+ (?:passed|failed|skipped|errors?|xfailed|xpassed)/) != nil,
              let time = line.firstMatch(of: /in (\d+(?:\.\d+)?)s/)
        else { return false }
        var summary = ChatRunSpec.Summary()
        for m in line.matches(of: /(\d+) (passed|failed|skipped|errors?|xfailed|xpassed)/) {
            let n = EngText.clampedCount(m.1) ?? 0
            switch m.2 {
            case "passed", "xpassed": summary.passed += n
            case "failed", "error", "errors": summary.failed += n
            default: summary.skipped += n
            }
        }
        pytestTotals = (summary, Double(time.1))
        return true
    }

    // MARK: jest / vitest

    private mutating func readJest(_ line: String) -> Bool {
        // jest: `Tests:       1 failed, 14 passed, 15 total`; vitest: ` Tests  1 failed | 14 passed (15)`.
        if line.wholeMatch(of: /\s*Tests:?\s+\d+ .*/) != nil {
            var summary = ChatRunSpec.Summary()
            for m in line.matches(of: /(\d+) (passed|failed|skipped|todo|pending)/) {
                let n = EngText.clampedCount(m.1) ?? 0
                switch m.2 {
                case "passed": summary.passed += n
                case "failed": summary.failed += n
                default: summary.skipped += n
                }
            }
            if summary.total > 0 { jestTotals = summary }
            return true
        }
        if let m = line.wholeMatch(of: /\s*(?:Time:|Duration)\s+(\d+(?:\.\d+)?)\s*(ms|s)\b.*/), let n = Double(m.1) {
            jestSeconds = m.2 == "ms" ? n / 1000 : n
            return true
        }
        if let m = line.wholeMatch(of: /\s*● (.+ › .+)/) {
            record(EngText.trimmed(m.1), .failed)
            return true
        }
        return false
    }

    // MARK: Result

    @discardableResult
    private mutating func record(_ name: String, _ status: Status) -> Int {
        if let i = indexByName[name] {
            // A later verdict wins, except that a recorded failure stays failed.
            if results[i].status != .failed { results[i].status = status }
            return i
        }
        results.append(TestResult(name: name, status: status))
        indexByName[name] = results.count - 1
        return results.count - 1
    }

    func result() -> ChatRunSpec.OutputAnalysis {
        // Go prints a parent test's verdict after its subtests'; counting both would count one
        // failure twice, so a parent with subtests counts only through them.
        var parents = Set<String>()
        for r in results {
            var name = Substring(r.name)
            while let slash = name.lastIndex(of: "/") {
                name = name[..<slash]
                parents.insert(String(name))
            }
        }
        let leaves = results.filter { !parents.contains($0.name) || !$0.messages.isEmpty }
        let failures = leaves.filter { $0.status == .failed }.map { r in
            ChatRunSpec.Failure(
                name: r.name,
                message: r.messages.isEmpty ? nil : r.messages.joined(separator: "\n"),
                location: r.location
            )
        }

        var summary: ChatRunSpec.Summary?
        var seconds: Double?
        if let x = xctestTotals {
            // XCTest's "N failures" counts failed assertions, not tests: one test can fail
            // several times. The per-test lines, when there are any, give the failed tests.
            let failed = results.isEmpty ? x.failed : results.filter { $0.status == .failed }.count
            summary = ChatRunSpec.Summary(passed: x.executed - failed - x.skipped, failed: failed, skipped: x.skipped)
            seconds = x.seconds
        } else if let c = cargoTotals {
            summary = c
            seconds = cargoSeconds
        } else if let p = pytestTotals {
            summary = p.summary
            seconds = p.seconds
        } else if let j = jestTotals {
            summary = j
            seconds = jestSeconds
        } else if !leaves.isEmpty {
            summary = ChatRunSpec.Summary(
                passed: leaves.filter { $0.status == .passed }.count,
                failed: leaves.filter { $0.status == .failed }.count,
                skipped: leaves.filter { $0.status == .skipped }.count
            )
        }
        if seconds == nil, packageSeconds.count == 1 { seconds = packageSeconds[0] }
        return ChatRunSpec.OutputAnalysis(
            summary: summary,
            failures: failures,
            exitCode: exitCode,
            durationMs: EngText.duration(seconds.map { $0 * 1000 })
        )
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

        /// From a status word or git's letter.
        public init?(word: String) {
            switch word.lowercased() {
            case "a", "added", "add", "new", "created", "untracked", "??", "c", "copied": self = .added
            case "m", "modified", "changed", "updated", "u", "t": self = .modified
            case "d", "deleted", "removed", "delete": self = .deleted
            case "r", "renamed", "moved", "rename": self = .renamed
            default: return nil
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
        if !ChatRichBlockJSON.looksLikeJSON(code) { return parseRaw(code) }
        switch ChatRichBlockJSON.object(code, kind: .changeset) {
        case .failure(let error): return .failure(error)
        case .success(let obj):
            let files = ChatRichBlockJSON.objects(obj, "files").compactMap { f -> File? in
                guard let path = ChatRichBlockJSON.string(f, "path", "file") else { return nil }
                let from = ChatRichBlockJSON.string(f, "from", "oldPath")
                let status = ChatRichBlockJSON.string(f, "status").flatMap(Status.init(word:)) ?? (from == nil ? .modified : .renamed)
                return File(
                    path: path,
                    status: status,
                    from: from,
                    additions: ChatRichBlockJSON.int(f, "additions", "added", "insertions").map(EngText.clamped),
                    deletions: ChatRichBlockJSON.int(f, "deletions", "removed").map(EngText.clamped),
                    binary: ChatRichBlockJSON.bool(f, "binary") ?? false,
                    note: ChatRichBlockJSON.string(f, "note")
                )
            }
            guard !files.isEmpty else {
                return .failure(ChatVisualizationError("A changeset block needs files, each with a path."))
            }
            return .success(ChatChangesetSpec(title: ChatRichBlockJSON.string(obj, "title"), files: files))
        }
    }

    /// `git status --short`, `git diff --stat` and `git diff --numstat`, line by line, so a paste
    /// of more than one still reads. `--stat --summary`'s create/delete mode lines set the status
    /// of a file already listed.
    private static func parseRaw(_ code: String) -> Result<ChatChangesetSpec, ChatVisualizationError> {
        var files: [File] = []
        var indexByPath: [String: Int] = [:]
        /// A file a paste lists twice (`git status` and `--stat`) is one row: the counts from the
        /// format that has them, the status from whichever says more than "modified".
        func add(_ file: File) {
            guard let i = indexByPath[file.path] else {
                indexByPath[file.path] = files.count
                files.append(file)
                return
            }
            if file.additions != nil || file.deletions != nil || file.binary {
                files[i].additions = file.additions
                files[i].deletions = file.deletions
                files[i].binary = file.binary
            }
            if file.status != .modified { files[i].status = file.status }
            if let from = file.from { files[i].from = from }
        }
        for line in EngText.lines(code) where !EngText.isBlank(line) {
            if let m = line.wholeMatch(of: /(\d+|-)\t(\d+|-)\t(.+)/) {
                let (path, from) = splitRename(String(m.3), arrow: "=>")
                let binary = m.1 == "-"
                add(File(
                    path: path,
                    status: from == nil ? .modified : .renamed,
                    from: from,
                    additions: binary ? nil : EngText.clampedCount(m.1),
                    deletions: binary ? nil : EngText.clampedCount(m.2),
                    binary: binary
                ))
            } else if line.wholeMatch(of: /\s*\d+ files? changed.*/) != nil {
                continue
            } else if let m = line.wholeMatch(of: /\s*(create|delete) mode \d+ (.+)/) {
                let path = unquote(EngText.trimmed(m.2))
                if let i = indexByPath[path] {
                    files[i].status = m.1 == "create" ? .added : .deleted
                }
            } else if let m = line.wholeMatch(of: /\s*(.+?)\s+\|\s+(.*)/) {
                let (path, from) = splitRename(EngText.trimmed(m.1), arrow: "=>")
                var file = File(path: path, status: from == nil ? .modified : .renamed, from: from)
                let rhs = EngText.trimmed(m.2)
                if let bin = rhs.wholeMatch(of: /Bin(?: (\d+) -> (\d+) bytes)?/) {
                    file.binary = true
                    if bin.1 == "0", file.status == .modified { file.status = .added }
                    if bin.2 == "0", file.status == .modified { file.status = .deleted }
                } else if let counts = rhs.wholeMatch(of: /(\d+)\s*([+-]*)/), let total = EngText.clampedCount(counts.1) {
                    // The bar is scaled when the change is big, so split the total in its ratio.
                    let plus = counts.2.filter { $0 == "+" }.count
                    let minus = counts.2.count - plus
                    let additions = plus + minus == 0 ? 0 : Int((Double(total) * Double(plus) / Double(plus + minus)).rounded())
                    file.additions = additions
                    file.deletions = total - additions
                } else {
                    continue
                }
                add(file)
            } else if let m = line.wholeMatch(of: /([ MADRCUT?!])([ MADRCUT?!]) (.+)/) {
                let xy = "\(m.1)\(m.2)"
                guard xy != "!!", xy != "  " else { continue }
                let letter = xy == "??" ? "??" : String(xy.first { $0 != " " } ?? "M")
                let status = Status(word: letter) ?? .modified
                let (path, from) = status == .renamed || letter == "C" ? splitRename(String(m.3), arrow: "->") : (unquote(String(m.3)), nil)
                add(File(path: path, status: status, from: letter == "C" ? nil : from))
            }
        }
        guard !files.isEmpty else {
            return .failure(ChatVisualizationError("A changeset block needs files: paste git status --short, git diff --stat or --numstat output."))
        }
        return .success(ChatChangesetSpec(files: files))
    }

    /// `old -> new`, `old => new` and `dir/{old => new}/file` into (new, old); a plain path into
    /// (path, nil).
    static func splitRename(_ raw: String, arrow: String) -> (path: String, from: String?) {
        let text = EngText.trimmed(raw)
        if let open = text.firstIndex(of: "{"), let close = text[open...].firstIndex(of: "}") {
            let inner = text[text.index(after: open) ..< close]
            if let r = inner.range(of: " \(arrow) ") {
                let prefix = text[..<open]
                let suffix = text[text.index(after: close)...]
                func join(_ middle: Substring) -> String {
                    (prefix + middle + suffix).replacingOccurrences(of: "//", with: "/")
                }
                return (join(inner[r.upperBound...]), join(inner[..<r.lowerBound]))
            }
        }
        if let r = text.range(of: " \(arrow) ") {
            return (unquote(String(text[r.upperBound...])), unquote(String(text[..<r.lowerBound])))
        }
        return (unquote(text), nil)
    }

    /// Git quotes paths with spaces or unusual characters.
    private static func unquote(_ s: String) -> String {
        let t = EngText.trimmed(s)
        guard t.count >= 2, t.hasPrefix("\""), t.hasSuffix("\"") else { return t }
        return String(t.dropFirst().dropLast()).replacingOccurrences(of: "\\\"", with: "\"")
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

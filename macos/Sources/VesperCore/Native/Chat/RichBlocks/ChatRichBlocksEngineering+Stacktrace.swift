import Foundation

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
        if !ChatRichBlockJSON.looksLikeJSON(code) { return parseRaw(code) }
        switch ChatRichBlockJSON.object(code, kind: .stacktrace) {
        case .failure(let error): return .failure(error)
        case .success(let obj):
            let language = ChatRichBlockJSON.string(obj, "language", "lang")
            let frames = ChatRichBlockJSON.objects(obj, "frames").compactMap { f -> Frame? in
                let function = ChatRichBlockJSON.string(f, "function", "name", "method")
                let file = ChatRichBlockJSON.string(f, "file", "path", "filename")
                guard function != nil || file != nil else { return nil }
                let inApp = ChatRichBlockJSON.bool(f, "inApp", "in_app")
                    ?? !isLibraryFrame(function: function, file: file, module: ChatRichBlockJSON.string(f, "module"), language: language)
                return Frame(
                    function: function,
                    file: file,
                    line: ChatRichBlockJSON.int(f, "line", "lineno"),
                    column: ChatRichBlockJSON.int(f, "column", "col", "colno"),
                    inApp: inApp,
                    code: ChatRichBlockJSON.string(f, "code", "source"),
                    cause: ChatRichBlockJSON.string(f, "cause")
                )
            }
            guard !frames.isEmpty else {
                return .failure(ChatVisualizationError("A stacktrace block needs frames, each with a function or file."))
            }
            return .success(ChatStacktraceSpec(
                title: ChatRichBlockJSON.string(obj, "title"),
                error: ChatRichBlockJSON.string(obj, "error", "message", "exception"),
                language: language,
                frames: frames
            ))
        }
    }

    /// Whether a frame belongs to a runtime, the standard library or a dependency: paths under
    /// the Go root, `/usr/`, `node_modules`, `vendor/` or `site-packages` per the playbook, plus
    /// each language's own tells (system images, `java.` packages, Node internals).
    public static func isLibraryFrame(function: String?, file: String?, module: String? = nil, language: String? = nil) -> Bool {
        let lang = language?.lowercased()
        if let file {
            // Go's root only (`/usr/local/go/src/` is under `/usr/`; Homebrew's `libexec/src`;
            // `sdk/go…` from `go install golang.org/dl`): a bare `/go/src/` is also GOPATH-mode
            // code and the `/go/src/app` workdir of Go's Docker images.
            let markers = [
                "/usr/", "node_modules", "vendor/", "site-packages", "dist-packages",
                "/libexec/src/", "/pkg/mod/", "/sdk/go", "/lib/python", "<frozen", "/System/Library/",
                "/Applications/Xcode",
            ]
            if markers.contains(where: { file.contains($0) }) { return true }
            if file.hasPrefix("node:") { return true }
            // Old Node's own `internal/modules/…`; anywhere else `internal/` is the person's
            // package (Go's convention).
            if file.hasPrefix("internal/"), let lang, ["javascript", "js", "node", "typescript", "ts"].contains(lang) { return true }
        }
        if let module {
            let m = module.lowercased()
            let images = ["libswift", "libsystem", "libdyld", "libdispatch", "libobjc", "dyld", "foundation", "corefoundation", "swiftui", "appkit", "uikit", "xctest"]
            if images.contains(where: { m.hasPrefix($0) }) || m.hasSuffix(".dylib") { return true }
        }
        if let function {
            let javaPackages = [
                "java.", "javax.", "jdk.", "sun.", "com.sun.", "kotlin.", "kotlinx.", "scala.", "org.junit.",
                "junit.", "org.springframework.", "org.apache.", "io.netty.", "android.", "androidx.", "dalvik.",
            ]
            if javaPackages.contains(where: { function.hasPrefix($0) }) { return true }
            // Go's standard library by name: in a Go trace even with a file, since a `-trimpath`
            // build prints `runtime/panic.go` with no Go root to recognize.
            if lang == "go" || (lang == nil && file == nil),
               ["runtime.", "testing.", "reflect.", "sync."].contains(where: { function.hasPrefix($0) }) {
                return true
            }
        }
        return false
    }

    private static func parseRaw(_ code: String) -> Result<ChatStacktraceSpec, ChatVisualizationError> {
        let lines = EngText.lines(code)
        let parsed: (error: String?, language: String, frames: [Frame])
        if lines.contains(where: { $0.wholeMatch(of: /goroutine \d+ \[.*\]:\s*/) != nil || $0.wholeMatch(of: /\s+\S+\.go:\d+(?: \+0x[0-9a-fA-F]+)?\s*/) != nil }) {
            parsed = parseGo(lines)
        } else if lines.contains(where: { $0.contains("Traceback (most recent call last)") || $0.wholeMatch(of: /\s*File ".+", line \d+.*/) != nil }) {
            parsed = parsePython(lines)
        } else if lines.contains(where: { $0.wholeMatch(of: /\s*at [^\s(]+\([^)]*\)\s*/) != nil || $0.contains("Exception in thread") }) {
            parsed = parseJava(lines)
        } else if lines.contains(where: { $0.wholeMatch(of: /\s*\d+\s+(?:\S+\s+)?(?:\[\w+\]\s+)*0x[0-9a-fA-F]+ .+/) != nil || $0.contains("Fatal error") }) {
            // Before JavaScript: Swift's `at /path/File.swift:42` lines look like JS frames.
            parsed = parseSwift(lines)
        } else {
            parsed = parseJavaScript(lines)
        }
        guard !parsed.frames.isEmpty else {
            return .failure(ChatVisualizationError("A stacktrace block needs frames; no Go, Swift, Python, JavaScript or Java frames were found in this text."))
        }
        return .success(ChatStacktraceSpec(error: parsed.error, language: parsed.language, frames: parsed.frames))
    }

    private static func frame(_ function: String?, _ file: String?, _ line: Int?, _ column: Int? = nil, module: String? = nil, language: String) -> Frame {
        Frame(
            function: function,
            file: file,
            line: line,
            column: column,
            inApp: !isLibraryFrame(function: function, file: file, module: module, language: language)
        )
    }

    /// `panic: …`, then `goroutine 1 [running]:`, then function / `\tpath:line +0x1d` pairs.
    /// Only the first goroutine is read: it's the one that panicked.
    private static func parseGo(_ lines: [String]) -> (String?, String, [Frame]) {
        let headerIndex = lines.firstIndex { $0.wholeMatch(of: /goroutine \d+ \[.*\]:\s*/) != nil }
        let errorLines = lines[..<(headerIndex ?? 0)].filter { !EngText.isBlank($0) && !$0.hasPrefix("[signal") }
        var frames: [Frame] = []
        var function: String?
        for line in lines[(headerIndex.map { $0 + 1 } ?? 0)...] {
            if line.wholeMatch(of: /goroutine \d+ \[.*\]:\s*/) != nil { break }
            if EngText.isBlank(line) {
                if !frames.isEmpty { break }
                continue
            }
            if let m = line.wholeMatch(of: /\s+(.+?):(\d+)(?: \+0x[0-9a-fA-F]+)?\s*/) {
                frames.append(frame(function, String(m.1), Int(m.2), language: "go"))
                function = nil
            } else if EngText.indent(line) == 0 {
                var name = EngText.trimmed(line)
                if let m = name.wholeMatch(of: /(created by .+?)(?: in goroutine \d+)?/) {
                    name = String(m.1)
                } else if let paren = name.lastIndex(of: "("), name.hasSuffix(")") {
                    name = String(name[..<paren])
                }
                if headerIndex == nil, name.hasPrefix("panic:") || name.hasPrefix("fatal error:") { continue }
                function = name
            }
        }
        let error = headerIndex == nil
            ? lines.first { $0.hasPrefix("panic:") || $0.hasPrefix("fatal error:") }
            : errorLines.first
        return (error.map(EngText.trimmed), "go", frames)
    }

    /// `Traceback (most recent call last):`, `  File "path", line N, in func` with the source
    /// line under it, and the error as the last unindented line. A chained exception's heading
    /// ("During handling of the above exception…") starts a new section.
    private static func parsePython(_ lines: [String]) -> (String?, String, [Frame]) {
        var frames: [Frame] = []
        var error: String?
        var pendingCause: String?
        var expectCode = false
        for line in lines where !EngText.isBlank(line) {
            if let m = line.wholeMatch(of: /\s*File "(.+?)", line (\d+)(?:, in (.+))?\s*/) {
                var f = frame(m.3.map(String.init), String(m.1), Int(m.2), language: "python")
                f.cause = pendingCause
                pendingCause = nil
                frames.append(f)
                expectCode = true
                continue
            }
            if expectCode, EngText.indent(line) > 0 {
                let text = EngText.trimmed(line)
                if text.wholeMatch(of: /[\^~\s]+/) == nil, !frames.isEmpty, frames[frames.count - 1].code == nil {
                    frames[frames.count - 1].code = text
                }
                continue
            }
            expectCode = false
            guard EngText.indent(line) == 0 else { continue }
            if line.hasPrefix("Traceback (") { continue }
            if line.hasPrefix("During handling of the above exception") || line.hasPrefix("The above exception was the direct cause") {
                pendingCause = [error, line.trimmingCharacters(in: .whitespaces)].compactMap { $0 }.joined(separator: " — ")
                continue
            }
            error = EngText.trimmed(line)
        }
        return (error, "python", frames)
    }

    /// `Error: message` then `    at fn (path:line:col)` or `    at path:line:col`.
    private static func parseJavaScript(_ lines: [String]) -> (String?, String, [Frame]) {
        var frames: [Frame] = []
        var errorLines: [String] = []
        for line in lines where !EngText.isBlank(line) {
            guard let m = line.wholeMatch(of: /\s+at (.+)/) else {
                if frames.isEmpty { errorLines.append(EngText.trimmed(line)) }
                continue
            }
            var function: String?
            var location = EngText.trimmed(m.1)
            if let call = location.wholeMatch(of: /(.*?) \((.*)\)/) {
                function = String(call.1)
                location = String(call.2)
            }
            if location.hasPrefix("file://") { location = String(location.dropFirst(7)) }
            if let loc = location.wholeMatch(of: /(.+):(\d+):(\d+)/) {
                frames.append(frame(function, String(loc.1), Int(loc.2), Int(loc.3), language: "javascript"))
            } else if let loc = location.wholeMatch(of: /(.+):(\d+)/) {
                frames.append(frame(function, String(loc.1), Int(loc.2), language: "javascript"))
            } else {
                // `at Array.map (<anonymous>)`, `(native)`, `(index 0)`: the runtime's own code.
                frames.append(Frame(function: function ?? location, inApp: false))
            }
        }
        return (errorLines.isEmpty ? nil : errorLines.joined(separator: "\n"), "javascript", frames)
    }

    /// `Exception in thread "main" java.lang.X: msg`, `\tat pkg.Class.method(File.java:42)`,
    /// `Caused by: …` sections and `... N more` elisions (skipped). Kotlin prints the same.
    private static func parseJava(_ lines: [String]) -> (String?, String, [Frame]) {
        var frames: [Frame] = []
        var error: String?
        var pendingCause: String?
        for line in lines where !EngText.isBlank(line) {
            let text = EngText.trimmed(line)
            if let m = text.wholeMatch(of: /at ([^\s(]+)\((.*)\)/) {
                var function = String(m.1)
                if let slash = function.lastIndex(of: "/") { function = String(function[function.index(after: slash)...]) }
                var f: Frame
                if let loc = m.2.wholeMatch(of: /(.+?):(\d+)/) {
                    f = frame(function, String(loc.1), Int(loc.2), language: "java")
                } else {
                    let file = (m.2 == "Native Method" || m.2 == "Unknown Source" || m.2.isEmpty) ? nil : String(m.2)
                    f = frame(function, file, nil, language: "java")
                }
                f.cause = pendingCause
                pendingCause = nil
                frames.append(f)
            } else if text.hasPrefix("Caused by:") || text.hasPrefix("Suppressed:") {
                pendingCause = text
            } else if text.wholeMatch(of: /\.\.\. \d+ (?:more|common frames omitted)/) != nil {
                continue
            } else if error == nil {
                var message = text
                if let m = message.wholeMatch(of: /Exception in thread "[^"]*" (.+)/) { message = String(m.1) }
                error = message
            }
        }
        return (error, "java", frames)
    }

    /// Swift crash output: the `Fatal error:` line, then numbered frames in either the classic
    /// `3  Vesper  0x… Module.function + 12` form or the runtime backtracer's
    /// `3 [ra] 0x… function + 12 in Vesper at /path/File.swift:42:5`, with an optional
    /// `at /path/File.swift:42` on the frame's own line or the next.
    private static func parseSwift(_ lines: [String]) -> (String?, String, [Frame]) {
        var frames: [Frame] = []
        var error: String?
        var firstOther: String?
        for line in lines where !EngText.isBlank(line) {
            let text = EngText.trimmed(line)
            if let m = text.wholeMatch(of: /\d+\s+(?:\[\w+\]\s+)*0x[0-9a-fA-F]+ (.+?) in (\S+)(?: at (.+?):(\d+)(?::(\d+))?)?/) {
                frames.append(frame(stripOffset(m.1), m.3.map(String.init), m.4.flatMap { Int($0) }, m.5.flatMap { Int($0) }, module: String(m.2), language: "swift"))
            } else if let m = text.wholeMatch(of: /\d+\s+(\S+)\s+0x[0-9a-fA-F]+\s+(.+?)(?: at (.+?):(\d+)(?::(\d+))?)?/) {
                frames.append(frame(stripOffset(m.2), m.3.map(String.init), m.4.flatMap { Int($0) }, m.5.flatMap { Int($0) }, module: String(m.1), language: "swift"))
            } else if let m = text.wholeMatch(of: /at (\/.+?):(\d+)(?::(\d+))?/), !frames.isEmpty, frames[frames.count - 1].file == nil {
                let last = frames.count - 1
                frames[last].file = String(m.1)
                frames[last].line = Int(m.2)
                frames[last].column = m.3.flatMap { Int($0) }
                frames[last].inApp = frames[last].inApp && !isLibraryFrame(function: nil, file: frames[last].file, language: "swift")
            } else if error == nil, text.range(of: #"(Fatal error|fatal error|Precondition failed|Assertion failed)"#, options: .regularExpression) != nil {
                error = text
            } else if firstOther == nil, frames.isEmpty {
                firstOther = text
            }
        }
        return (error ?? firstOther, "swift", frames)
    }

    /// `Module.function + 12` → `Module.function`.
    private static func stripOffset(_ s: Substring) -> String {
        if let m = s.wholeMatch(of: /(.+?) \+ \d+/) { return String(m.1) }
        return String(s)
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

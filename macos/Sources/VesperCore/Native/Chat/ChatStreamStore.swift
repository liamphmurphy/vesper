import Foundation
import Observation

/// Visual archetype used by streaming rich-block placeholders to draw a kind-appropriate
/// blueprint skeleton before the finished visual mounts.
public enum StreamingRichBlockVisualCategory: String, Sendable, Equatable {
    case chart
    case diagram
    case table
    case stats
    case timeline
    case map
    case media
    case code
    case generic
}

/// One live-detected structural milestone chip shown on a streaming rich-block placeholder
/// (for example `type: bar ✓`, `title ✓`, `nodes (4) ✓`).
public struct StreamingRichBlockChip: Sendable, Equatable, Identifiable {
    public var id: String
    public var label: String
    public var isParsed: Bool

    public init(id: String, label: String, isParsed: Bool) {
        self.id = id
        self.label = label
        self.isParsed = isParsed
    }
}

/// Live metadata peeked from an in-progress (unclosed) rich visualization fence while tokens
/// stream, allowing the UI to render a stable blueprint skeleton, extracted title, parsed chips,
/// and an optional raw-source peek without flashing raw JSON into the transcript.
public struct StreamingPendingRichBlock: Sendable, Equatable {
    public var kind: String
    public var title: String?
    public var subtype: String?
    public var byteCount: Int
    public var lineCount: Int
    public var chips: [StreamingRichBlockChip]
    public var rawBody: String

    public init(
        kind: String,
        title: String? = nil,
        subtype: String? = nil,
        byteCount: Int = 0,
        lineCount: Int = 0,
        chips: [StreamingRichBlockChip] = [],
        rawBody: String = ""
    ) {
        self.kind = kind
        self.title = title
        self.subtype = subtype
        self.byteCount = byteCount
        self.lineCount = lineCount
        self.chips = chips
        self.rawBody = rawBody
    }
}

/// Display-safe view of a live streaming markdown reply.
public struct StreamingMarkdownDisplay: Sendable, Equatable {
    /// Complete prose + closed blocks safe to render live.
    public var markdown: String
    /// When the tail currently holds an unclosed rich visualization fence (e.g. `chart`, `diff`,
    /// `mermaid`), its live-inspected metadata is surfaced here so the UI can show a stable
    /// blueprint placeholder with parsed chips and optional raw peek instead of flashing raw JSON.
    public var pendingRichBlock: StreamingPendingRichBlock?

    /// Convenience accessor for the pending rich fence tag (e.g. `"chart"`, `"mermaid"`).
    public var pendingRichBlockKind: String? {
        get { pendingRichBlock?.kind }
        set {
            if let kind = newValue {
                if var existing = pendingRichBlock {
                    existing.kind = kind
                    pendingRichBlock = existing
                } else {
                    pendingRichBlock = StreamingPendingRichBlock(kind: kind)
                }
            } else {
                pendingRichBlock = nil
            }
        }
    }

    public init(markdown: String = "", pendingRichBlockKind: String? = nil) {
        self.markdown = markdown
        self.pendingRichBlock = pendingRichBlockKind.map { StreamingPendingRichBlock(kind: $0) }
    }

    public init(markdown: String = "", pendingRichBlock: StreamingPendingRichBlock?) {
        self.markdown = markdown
        self.pendingRichBlock = pendingRichBlock
    }

    public var isEmpty: Bool {
        markdown.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && pendingRichBlock == nil
    }

    /// Pending rich-block placeholder to render in the transcript, omitting ` ```map ` blocks when
    /// the host screen (such as Map & Places) draws them directly on its main map canvas.
    public func visiblePendingRichBlock(suppressInlineMaps: Bool) -> StreamingPendingRichBlock? {
        guard let pending = pendingRichBlock else { return nil }
        if suppressInlineMaps && ChatMapSpec.isMapFence(pending.kind) {
            return nil
        }
        return pending
    }
}

/// Stabilizes in-progress streaming markdown so code fences highlight live and incomplete rich
/// visualization fences (`chart`, `diff`, `mermaid`, `app`, etc.) render as a stable placeholder
/// until their closing delimiter arrives.
public enum ChatStreamingMarkdownLogic {
    public static let richFenceLanguages: Set<String> = Set([
        "chart", "stats", "diff", "compare", "timeline", "waterfall", "tree", "compare-images",
        "graph", "plot", "map", "datatable", "data-table", "code-group", "kv", "json-tree",
        "http", "tabs", "details", "choices", "recommend", "gallery", "product",
        "workflow-run", "mermaid", "svg-image", "svg-steps", "app", "html-app", "canvas",
        "pdf", "research-plan", "mockup", "math", "base", "sheet-range", "sheet-chart",
    ] + ChatRichBlockKind.fenceTags)

    /// Trailing metadata fences stripped server-side before saving. Held back silently while
    /// streaming (no placeholder card, no raw fence flash) and stripped once closed.
    public static let silentFenceLanguages: Set<String> = ["followups"]

    public static func prepareForDisplay(_ raw: String) -> StreamingMarkdownDisplay {
        guard !raw.isEmpty else { return StreamingMarkdownDisplay() }
        let lines = raw.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        var visibleLines: [String] = []
        var openFenceChar: Character?
        var openFenceLen = 0
        var openFenceLineIndex = 0
        var openFenceVisibleStart = 0
        var openFenceLang = ""
        var openFenceRest = ""
        var strippedSilentFence = false

        for (idx, line) in lines.enumerated() {
            let trimmed = line.drop(while: { $0 == " " || $0 == "\t" })
            if let first = trimmed.first, first == "`" || first == "~" {
                let runLen = trimmed.prefix(while: { $0 == first }).count
                if runLen >= 3 {
                    let rest = trimmed.dropFirst(runLen).trimmingCharacters(in: .whitespaces)
                    if let activeChar = openFenceChar {
                        if first == activeChar && runLen >= openFenceLen && rest.isEmpty {
                            let wasSilent = silentFenceLanguages.contains(openFenceLang)
                            if wasSilent {
                                strippedSilentFence = true
                            } else {
                                visibleLines.append(line)
                            }
                            openFenceChar = nil
                            openFenceLen = 0
                            openFenceLang = ""
                            openFenceRest = ""
                            continue
                        }
                    } else if !(first == "`" && rest.contains("`")) {
                        let lang = rest.split(whereSeparator: { $0.isWhitespace }).first.map { String($0).lowercased() } ?? ""
                        openFenceChar = first
                        openFenceLen = runLen
                        openFenceLineIndex = idx
                        openFenceVisibleStart = visibleLines.count
                        openFenceRest = rest
                        openFenceLang = lang
                        if !silentFenceLanguages.contains(lang) {
                            visibleLines.append(line)
                        }
                        continue
                    }
                }
            }
            if openFenceChar == nil || !silentFenceLanguages.contains(openFenceLang) {
                visibleLines.append(line)
            }
        }

        // No 3+ char fence is open. Still hold back a trailing 1–2 backtick/tilde line (before
        // newline) so the opening delimiter of an incoming rich or silent fence never flashes ticks.
        guard let activeChar = openFenceChar else {
            if !raw.hasSuffix("\n"), let lastLine = visibleLines.last, isPartialFenceDelimiterOnly(lastLine) {
                let prefix = trimmedPrefix(lines: visibleLines, before: visibleLines.count - 1)
                return StreamingMarkdownDisplay(markdown: prefix, pendingRichBlock: nil)
            }
            if strippedSilentFence {
                let cleaned = trimmedPrefix(lines: visibleLines, before: visibleLines.count)
                return StreamingMarkdownDisplay(markdown: cleaned, pendingRichBlock: nil)
            }
            return StreamingMarkdownDisplay(markdown: raw, pendingRichBlock: nil)
        }

        if silentFenceLanguages.contains(openFenceLang) {
            let prefix = trimmedPrefix(lines: visibleLines, before: openFenceVisibleStart)
            return StreamingMarkdownDisplay(markdown: prefix, pendingRichBlock: nil)
        }

        if richFenceLanguages.contains(openFenceLang) {
            let prefix = trimmedPrefix(lines: visibleLines, before: openFenceVisibleStart)
            let bodyLines: ArraySlice<String> = (openFenceLineIndex + 1 < lines.count)
                ? lines[(openFenceLineIndex + 1)...]
                : []
            let pending = inspectPendingRichBlock(kind: openFenceLang, bodyLines: bodyLines)
            return StreamingMarkdownDisplay(markdown: prefix, pendingRichBlock: pending)
        }

        // Still streaming the fence opener line itself (no newline yet): hold it back while empty
        // or while the partial info tag could still complete into a rich or silent fence (e.g. ```c,
        // ```fo, ```mer). Regular languages like ```swift fall through immediately once unambiguous.
        let isUnfinishedOpenerLine = openFenceLineIndex == lines.count - 1 && !raw.hasSuffix("\n")
        if isUnfinishedOpenerLine {
            let singleToken = !openFenceRest.contains(where: { $0.isWhitespace })
            if openFenceLang.isEmpty || (singleToken && isPotentialRichFencePrefix(openFenceLang)) {
                let prefix = trimmedPrefix(lines: visibleLines, before: openFenceVisibleStart)
                return StreamingMarkdownDisplay(markdown: prefix, pendingRichBlock: nil)
            }
        }

        // Regular code block: auto-close so syntax highlighting streams cleanly line by line.
        let base = strippedSilentFence ? visibleLines.joined(separator: "\n") : raw
        let closing = String(repeating: activeChar, count: openFenceLen)
        let suffix = base.hasSuffix("\n") ? closing : "\n" + closing
        return StreamingMarkdownDisplay(markdown: base + suffix, pendingRichBlock: nil)
    }

    /// True when a standalone trailing line contains only 1–2 fence characters (`\` or `~`) plus
    /// optional leading indentation — e.g. the first tokens of an incoming ```` ```chart ```` line.
    private static func isPartialFenceDelimiterOnly(_ line: String) -> Bool {
        let trimmed = line.drop(while: { $0 == " " || $0 == "\t" })
        guard let first = trimmed.first, first == "`" || first == "~" else { return false }
        let runLen = trimmed.prefix(while: { $0 == first }).count
        return runLen >= 1 && runLen < 3 && runLen == trimmed.count
    }

    private static func isPotentialRichFencePrefix(_ partialLang: String) -> Bool {
        guard !partialLang.isEmpty else { return true }
        return richFenceLanguages.contains { $0.hasPrefix(partialLang) }
            || silentFenceLanguages.contains { $0.hasPrefix(partialLang) }
    }

    private static func trimmedPrefix(lines: [String], before index: Int) -> String {
        guard index > 0 else { return "" }
        return lines[..<index]
            .joined(separator: "\n")
            .replacingOccurrences(of: "\\s+$", with: "", options: .regularExpression)
    }

    public static func canonicalKind(for kind: String) -> String {
        switch kind.lowercased() {
        case "data-table": return "datatable"
        case "waterfall": return "timeline"
        case "html-app": return "app"
        default: return kind.lowercased()
        }
    }

    public static func visualCategory(for kind: String) -> StreamingRichBlockVisualCategory {
        switch canonicalKind(for: kind) {
        case "chart", "plot", "sheet-chart", "flame", "gauge":
            return .chart
        case "graph", "mermaid", "tree", "svg-image", "svg-steps":
            return .diagram
        case "datatable", "compare", "kv", "json-tree", "http", "base", "sheet-range",
             "positions", "decision", "initiative", "statblock":
            return .table
        case "stats", "estimate":
            return .stats
        case "timeline", "cron", "week", "itinerary":
            return .timeline
        case "map":
            return .map
        case "gallery", "product", "compare-images", "recommend", "pdf", "mockup",
             "palette", "annotate":
            return .media
        case "diff", "code-group", "app", "math",
             "run", "stacktrace", "changeset", "logs", "code-tour":
            return .code
        default:
            return .generic
        }
    }

    /// Stable target height in points for the streaming placeholder card so the transcript
    /// avoids jarring scroll jumps when the finished visual mounts.
    public static func preferredPlaceholderHeight(for kind: String) -> Double {
        switch visualCategory(for: kind) {
        case .chart, .diagram, .map:
            return 228
        case .table, .timeline, .code:
            return 196
        case .stats, .media, .generic:
            return 154
        }
    }

    public static func badgeLabel(for kind: String) -> String {
        switch canonicalKind(for: kind) {
        case "datatable": return "TABLE"
        case "code-group": return "CODE"
        case "json-tree": return "JSON"
        case "compare-images": return "COMPARE"
        case "svg-image", "svg-steps": return "SVG"
        case "workflow-run": return "WORKFLOW"
        case "research-plan": return "PLAN"
        case "sheet-range": return "SHEET"
        case "sheet-chart": return "CHART"
        default: return kind.uppercased()
        }
    }

    public static func placeholderLabel(for kind: String) -> String {
        switch canonicalKind(for: kind) {
        case "chart", "sheet-chart": return "Rendering chart…"
        case "stats": return "Building metrics…"
        case "diff": return "Preparing diff…"
        case "compare": return "Building comparison…"
        case "timeline": return "Building timeline…"
        case "tree": return "Building tree…"
        case "graph", "mermaid": return "Drawing diagram…"
        case "plot": return "Plotting function…"
        case "map": return "Preparing map…"
        case "datatable", "sheet-range", "base": return "Formatting table…"
        case "code-group": return "Preparing code tabs…"
        case "kv", "json-tree", "http": return "Formatting inspector block…"
        case "app": return "Building interactive app…"
        case "svg-image", "svg-steps": return "Drawing illustration…"
        case "choices": return "Preparing options…"
        case "gallery", "product": return "Preparing cards…"
        case "mockup": return "Rendering mockup…"
        case "math": return "Typesetting math…"
        default:
            if let rich = ChatRichBlockKind(rawValue: kind.lowercased()) { return rich.placeholderLabel }
            return "Preparing \(kind)…"
        }
    }

    /// Incrementally peeks structural metadata (title, subtype, byte/line counts, and progressive
    /// field chips) from an unclosed rich block body. Linear-time and safe on arbitrary partial input.
    public static func inspectPendingRichBlock(
        kind: String,
        bodyLines: ArraySlice<String>
    ) -> StreamingPendingRichBlock {
        let rawBody = bodyLines.joined(separator: "\n")
        let nonEmptyLineCount = bodyLines.reduce(0) { count, line in
            line.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? count : count + 1
        }
        let canonical = canonicalKind(for: kind)
        let title = extractTitle(from: rawBody, canonicalKind: canonical)
        let subtype = extractSubtype(from: rawBody, canonicalKind: canonical)
        let chips = buildChips(
            canonicalKind: canonical,
            body: rawBody,
            title: title,
            subtype: subtype,
            nonEmptyLines: nonEmptyLineCount
        )
        return StreamingPendingRichBlock(
            kind: kind,
            title: title,
            subtype: subtype,
            byteCount: rawBody.utf8.count,
            lineCount: nonEmptyLineCount,
            chips: chips,
            rawBody: rawBody
        )
    }

    private static func extractTitle(from body: String, canonicalKind: String) -> String? {
        guard !body.isEmpty else { return nil }
        if canonicalKind == "mermaid" {
            for rawLine in body.split(separator: "\n") {
                let line = rawLine.trimmingCharacters(in: .whitespaces)
                if let range = line.range(of: "%%") {
                    let comment = line[range.upperBound...].trimmingCharacters(in: .whitespaces)
                    if comment.lowercased().hasPrefix("title:") {
                        let candidate = comment.dropFirst(6).trimmingCharacters(in: .whitespaces)
                        if !candidate.isEmpty { return candidate }
                    }
                } else if line.lowercased().hasPrefix("title ") {
                    let candidate = line.dropFirst(6).trimmingCharacters(in: .whitespaces)
                    if !candidate.isEmpty { return candidate }
                }
            }
            return nil
        }
        if let jsonTitle = extractJSONStringValue(forKey: "title", in: body), !jsonTitle.isEmpty {
            return jsonTitle
        }
        if canonicalKind == "details",
           let summary = extractJSONStringValue(forKey: "summary", in: body), !summary.isEmpty {
            return summary
        }
        if canonicalKind == "http",
           let url = extractJSONStringValue(forKey: "url", in: body), !url.isEmpty {
            return url
        }
        if canonicalKind == "base" || canonicalKind == "kv" {
            for rawLine in body.split(separator: "\n") {
                let line = rawLine.trimmingCharacters(in: .whitespaces)
                if line.lowercased().hasPrefix("title:") {
                    let val = line.dropFirst(6).trimmingCharacters(in: CharacterSet.whitespaces.union(CharacterSet(charactersIn: "\"'")))
                    if !val.isEmpty { return val }
                }
            }
        }
        return nil
    }

    private static func extractSubtype(from body: String, canonicalKind: String) -> String? {
        guard !body.isEmpty else { return nil }
        if canonicalKind == "mermaid" {
            let keywords = [
                "flowchart", "sequenceDiagram", "stateDiagram-v2", "stateDiagram",
                "classDiagram", "erDiagram", "xychart-beta", "graph",
            ]
            for rawLine in body.split(separator: "\n") {
                let line = rawLine.trimmingCharacters(in: .whitespaces)
                if line.isEmpty || line.hasPrefix("%%") { continue }
                for kw in keywords where line.hasPrefix(kw) {
                    return kw
                }
                break
            }
            return nil
        }
        if canonicalKind == "chart" {
            return extractJSONStringValue(forKey: "type", in: body)
        }
        if canonicalKind == "diff" {
            return extractJSONStringValue(forKey: "mode", in: body)
                ?? extractJSONStringValue(forKey: "language", in: body)
        }
        if canonicalKind == "http" {
            return extractJSONStringValue(forKey: "method", in: body)
        }
        return nil
    }

    private static func buildChips(
        canonicalKind: String,
        body: String,
        title: String?,
        subtype: String?,
        nonEmptyLines: Int
    ) -> [StreamingRichBlockChip] {
        switch canonicalKind {
        case "chart":
            let hasCategories = containsJSONKey("categories", in: body)
                || containsJSONKey("nodes", in: body)
                || containsJSONKey("xLabels", in: body)
                || containsJSONKey("days", in: body)
                || containsJSONKey("items", in: body)
            let hasSeries = containsJSONKey("series", in: body)
                || containsJSONKey("values", in: body)
                || containsJSONKey("links", in: body)
                || containsJSONKey("matrix", in: body)
            let dataLabel: String = {
                switch subtype?.lowercased() {
                case "sankey": return "nodes"
                case "waterfall": return "items"
                case "heatmap": return "axes"
                case "calendar-heatmap": return "days"
                default: return "categories"
                }
            }()
            let seriesLabel: String = {
                switch subtype?.lowercased() {
                case "sankey": return "links"
                case "histogram", "sparkline": return "values"
                case "heatmap": return "matrix"
                default: return "series"
                }
            }()
            return [
                StreamingRichBlockChip(id: "type", label: subtype.map { "type: \($0)" } ?? "type", isParsed: subtype != nil),
                StreamingRichBlockChip(id: "title", label: "title", isParsed: title != nil),
                StreamingRichBlockChip(id: "data", label: dataLabel, isParsed: hasCategories),
                StreamingRichBlockChip(id: "series", label: seriesLabel, isParsed: hasSeries),
            ]
        case "graph":
            let hasNodes = containsJSONKey("nodes", in: body)
            let hasEdges = containsJSONKey("edges", in: body)
            let nodeCount = countOccurrences(of: "\"id\"", in: body)
            let edgeCount = countOccurrences(of: "\"from\"", in: body)
            return [
                StreamingRichBlockChip(id: "title", label: "title", isParsed: title != nil),
                StreamingRichBlockChip(id: "nodes", label: nodeCount > 0 ? "nodes (\(nodeCount))" : "nodes", isParsed: hasNodes),
                StreamingRichBlockChip(id: "edges", label: edgeCount > 0 ? "edges (\(edgeCount))" : "edges", isParsed: hasEdges),
            ]
        case "mermaid":
            let hasConnections = body.contains("-->") || body.contains("->>") || body.contains("->") || body.contains("---")
            let hasSteps = nonEmptyLines >= 2
            return [
                StreamingRichBlockChip(id: "diagram", label: subtype ?? "diagram", isParsed: subtype != nil),
                StreamingRichBlockChip(id: "nodes", label: hasSteps ? "steps (\(max(1, nonEmptyLines - 1)))" : "steps", isParsed: hasSteps),
                StreamingRichBlockChip(id: "edges", label: "connections", isParsed: hasConnections),
            ]
        case "stats":
            let hasItems = containsJSONKey("items", in: body)
            let count = countOccurrences(of: "\"value\"", in: body)
            return [
                StreamingRichBlockChip(id: "title", label: "title", isParsed: title != nil),
                StreamingRichBlockChip(id: "items", label: count > 0 ? "metrics (\(count))" : "metrics", isParsed: hasItems && count > 0),
                StreamingRichBlockChip(id: "deltas", label: "deltas", isParsed: containsJSONKey("delta", in: body)),
            ]
        case "datatable":
            let hasColumns = containsJSONKey("columns", in: body)
            let hasRows = containsJSONKey("rows", in: body)
            let colCount = countOccurrences(of: "\"key\"", in: body)
            return [
                StreamingRichBlockChip(id: "title", label: "title", isParsed: title != nil),
                StreamingRichBlockChip(id: "columns", label: colCount > 0 ? "columns (\(colCount))" : "columns", isParsed: hasColumns),
                StreamingRichBlockChip(id: "rows", label: "rows", isParsed: hasRows),
            ]
        case "timeline":
            let hasItems = containsJSONKey("items", in: body)
            let count = countOccurrences(of: "\"label\"", in: body)
            return [
                StreamingRichBlockChip(id: "title", label: "title", isParsed: title != nil),
                StreamingRichBlockChip(id: "items", label: count > 0 ? "items (\(count))" : "items", isParsed: hasItems && count > 0),
                StreamingRichBlockChip(id: "dates", label: "schedule", isParsed: containsJSONKey("start", in: body) || containsJSONKey("at", in: body)),
            ]
        case "compare":
            let hasOptions = containsJSONKey("options", in: body)
            let hasCriteria = containsJSONKey("criteria", in: body)
            return [
                StreamingRichBlockChip(id: "title", label: "title", isParsed: title != nil),
                StreamingRichBlockChip(id: "options", label: "options", isParsed: hasOptions),
                StreamingRichBlockChip(id: "criteria", label: "criteria", isParsed: hasCriteria),
            ]
        case "map":
            let hasPins = containsJSONKey("pins", in: body)
            let pinCount = countOccurrences(of: "\"lat\"", in: body)
            return [
                StreamingRichBlockChip(id: "title", label: "title", isParsed: title != nil),
                StreamingRichBlockChip(id: "pins", label: pinCount > 0 ? "pins (\(pinCount))" : "pins", isParsed: hasPins && pinCount > 0),
                StreamingRichBlockChip(id: "routes", label: "routes", isParsed: containsJSONKey("routes", in: body)),
            ]
        case "plot":
            let hasDomain = containsJSONKey("xDomain", in: body)
            let hasFunctions = containsJSONKey("functions", in: body)
            let fnCount = countOccurrences(of: "\"expr\"", in: body)
            return [
                StreamingRichBlockChip(id: "title", label: "title", isParsed: title != nil),
                StreamingRichBlockChip(id: "domain", label: "domain", isParsed: hasDomain),
                StreamingRichBlockChip(id: "functions", label: fnCount > 0 ? "functions (\(fnCount))" : "functions", isParsed: hasFunctions),
            ]
        case "app":
            let lower = body.lowercased()
            return [
                StreamingRichBlockChip(id: "markup", label: "markup", isParsed: lower.contains("<html") || lower.contains("<body") || lower.contains("<div")),
                StreamingRichBlockChip(id: "styles", label: "styles", isParsed: lower.contains("<style")),
                StreamingRichBlockChip(id: "script", label: "script", isParsed: lower.contains("<script")),
            ]
        case "svg-image", "svg-steps":
            let lower = body.lowercased()
            return [
                StreamingRichBlockChip(id: "canvas", label: "svg", isParsed: lower.contains("<svg")),
                StreamingRichBlockChip(id: "shapes", label: "shapes", isParsed: lower.contains("<path") || lower.contains("<rect") || lower.contains("<circle") || lower.contains("<g")),
                StreamingRichBlockChip(id: "labels", label: "labels", isParsed: lower.contains("<text")),
            ]
        default:
            return [
                StreamingRichBlockChip(id: "title", label: title != nil ? "title" : "header", isParsed: title != nil || nonEmptyLines >= 1),
                StreamingRichBlockChip(id: "spec", label: nonEmptyLines > 0 ? "\(nonEmptyLines) lines" : "spec", isParsed: nonEmptyLines > 0),
            ]
        }
    }

    private static func containsJSONKey(_ key: String, in text: String) -> Bool {
        text.contains("\"\(key)\"")
    }

    private static func countOccurrences(of needle: String, in haystack: String) -> Int {
        guard !needle.isEmpty, !haystack.isEmpty else { return 0 }
        var count = 0
        var searchStart = haystack.startIndex
        while let range = haystack.range(of: needle, range: searchStart..<haystack.endIndex) {
            count += 1
            searchStart = range.upperBound
        }
        return count
    }

    /// Extracts the first complete JSON string literal value for `"key": "..."`, unescaping common
    /// sequences without allocating regexes or failing on incomplete JSON tails.
    private static func extractJSONStringValue(forKey key: String, in text: String) -> String? {
        let needle = "\"\(key)\""
        var searchStart = text.startIndex
        while let keyRange = text.range(of: needle, range: searchStart..<text.endIndex) {
            var idx = keyRange.upperBound
            while idx < text.endIndex && text[idx].isWhitespace {
                idx = text.index(after: idx)
            }
            guard idx < text.endIndex, text[idx] == ":" else {
                searchStart = keyRange.upperBound
                continue
            }
            idx = text.index(after: idx)
            while idx < text.endIndex && text[idx].isWhitespace {
                idx = text.index(after: idx)
            }
            guard idx < text.endIndex, text[idx] == "\"" else {
                searchStart = keyRange.upperBound
                continue
            }
            idx = text.index(after: idx)
            var out = ""
            var escaped = false
            while idx < text.endIndex {
                let ch = text[idx]
                if escaped {
                    switch ch {
                    case "\"": out.append("\"")
                    case "\\": out.append("\\")
                    case "/": out.append("/")
                    case "n": out.append(" ")
                    case "t": out.append(" ")
                    default: out.append(ch)
                    }
                    escaped = false
                } else if ch == "\\" {
                    escaped = true
                } else if ch == "\"" {
                    return out.trimmingCharacters(in: .whitespacesAndNewlines)
                } else {
                    out.append(ch)
                }
                idx = text.index(after: idx)
            }
            // Value string is still streaming (unclosed quote); wait until the closing quote arrives.
            return nil
        }
        return nil
    }
}

/// Live streaming state for one chat's currently writing turn.
/// Kept per-chat so token arrival in chat A only redraws chat A's live bubble.
@MainActor
@Observable
public final class ChatStreamingTurn {
    public let chatId: String
    public private(set) var runId: String
    public private(set) var turnId: String
    public private(set) var display = StreamingMarkdownDisplay()
    public private(set) var isDone = false
    public private(set) var updatedAt = Date()
    /// Timestamp when the current non-empty stream segment began (used by views to distinguish
    /// fresh streams from streams already in progress when switching chats).
    public private(set) var segmentStartedAt: Date?
    /// Incremented whenever a reset or turn switch begins a new stream segment.
    public private(set) var segmentGeneration: Int = 0
    /// Incremented on every delta applied to `rawText` so live pacing views observe arrivals immediately.
    public private(set) var rawTextRevision: UInt64 = 0
    /// This turn's text segments that a tool call has already closed, oldest first (trimmed).
    /// A reset clears `rawText`, but the live card keeps showing what was said
    /// (see `ChatLiveCaptionLogic.streamBlocks`), so a closed line never vanishes while its run
    /// event is still on the way.
    public private(set) var closedSegments: [String] = []
    /// Flips true once on the first non-empty token of a turn (and resets only on `turnChanged`),
    /// so layout views can tell whether any text is visible without subscribing to every token delta.
    public private(set) var hasAnyText: Bool = false
    /// True once the active segment crosses the substantive-drafting threshold (160+ chars or a
    /// paragraph break, matching server `writingReplyMinBytes`). Flips at most once per segment
    /// (never per token), so every harness — including local models that don't emit `writing_reply`
    /// lifecycle events — compacts the bottom diorama while drafting without bouncing on short
    /// pre-tool opening lines.
    public private(set) var isDraftingProse: Bool = false

    @ObservationIgnored public private(set) var rawText = ""
    @ObservationIgnored public private(set) var lastSeq = 0
    @ObservationIgnored private let throttleInterval: Duration
    @ObservationIgnored private var pendingFlush: Task<Void, Never>?

    init(chatId: String, runId: String, turnId: String, throttleInterval: Duration) {
        self.chatId = chatId
        self.runId = runId
        self.turnId = turnId
        self.throttleInterval = throttleInterval
    }

    func apply(_ delta: ChatDeltaPayload, now: Date) {
        let turnChanged = !delta.turnId.isEmpty && delta.turnId != turnId
        if !turnChanged && delta.seq > 0 && delta.seq <= lastSeq {
            return
        }
        if delta.reset || turnChanged {
            if turnChanged {
                closedSegments = []
                hasAnyText = false
            } else {
                let closing = rawText.trimmingCharacters(in: .whitespacesAndNewlines)
                if !closing.isEmpty {
                    closedSegments.append(closing)
                }
            }
            rawText = ""
            isDraftingProse = false
            isDone = false
            runId = delta.runId
            turnId = delta.turnId
            segmentStartedAt = nil
            segmentGeneration &+= 1
            if turnChanged {
                lastSeq = 0
            }
        }
        if delta.seq > 0 {
            lastSeq = delta.seq
        }
        let wasEmpty = rawText.isEmpty
        if !delta.delta.isEmpty {
            if segmentStartedAt == nil {
                segmentStartedAt = now
            }
            rawText.append(delta.delta)
            if !hasAnyText && !delta.delta.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                hasAnyText = true
            }
            if !isDraftingProse && (rawText.count >= ChatLiveCaptionLogic.draftingRibbonThreshold || rawText.contains("\n\n")) {
                isDraftingProse = true
            }
        }
        if delta.done {
            isDone = true
        }
        rawTextRevision &+= 1
        updatedAt = now

        // Flush immediately on resets/clears, first chunk, completion, or when throttling is disabled (tests).
        if delta.reset || wasEmpty || delta.done || throttleInterval == .zero {
            flushNow()
        } else if pendingFlush == nil {
            let interval = throttleInterval
            pendingFlush = Task { [weak self] in
                try? await Task.sleep(for: interval)
                guard !Task.isCancelled else { return }
                self?.flushNow()
            }
        }
    }

    public func flushNow() {
        pendingFlush?.cancel()
        pendingFlush = nil
        let next = ChatStreamingMarkdownLogic.prepareForDisplay(rawText)
        if display != next {
            display = next
        }
    }

    func cancel() {
        pendingFlush?.cancel()
        pendingFlush = nil
    }
}

/// App-wide ephemeral store for live `chat.delta` token streams and pushed `run.event` frames.
@MainActor
@Observable
public final class ChatStreamStore {
    private struct StreamedReplyRecord {
        let runId: String
        let turnId: String
        let trimmedText: String
    }

    public private(set) var streams: [String: ChatStreamingTurn] = [:]
    public private(set) var ephemeralRunEvents: [String: [ChatRunEvent]] = [:]

    @ObservationIgnored private let throttleInterval: Duration
    @ObservationIgnored private let now: () -> Date
    @ObservationIgnored private var nextSyntheticSeq = 1_000_000
    @ObservationIgnored private var completedTurnIds: Set<String> = []
    @ObservationIgnored private var completedTurnOrder: [String] = []
    @ObservationIgnored private var lastStreamedReplies: [String: StreamedReplyRecord] = [:]
    @ObservationIgnored private var streamOrder: [String] = []
    @ObservationIgnored private var ephemeralRunOrder: [String] = []
    @ObservationIgnored private var lastStreamedReplyOrder: [String] = []
    private static let maxEphemeralEventsPerRun = 500
    private static let maxCompletedTurnIds = 128
    static let maxTrackedStreams = 64
    static let maxTrackedEphemeralRuns = 32
    static let maxTrackedStreamedReplies = 64

    var lastStreamedReplyCount: Int { lastStreamedReplies.count }

    public init(
        throttleInterval: Duration = .milliseconds(33),
        now: @escaping () -> Date = Date.init
    ) {
        self.throttleInterval = throttleInterval
        self.now = now
    }

    public func stream(for chatId: String) -> ChatStreamingTurn? {
        streams[chatId]
    }

    public func ephemeralEvents(for runId: String) -> [ChatRunEvent] {
        ephemeralRunEvents[runId] ?? []
    }

    /// Merges persisted HTTP `run_events` with any newer in-memory pushed `run.event` frames.
    /// Uses structural event-signature multiset deduplication plus parsed epoch timestamps so
    /// nanosecond/microsecond clock differences between in-memory pushes and Postgres batch
    /// inserts never duplicate opening lines or tool calls.
    public func mergedEvents(persisted: [ChatRunEvent], runId: String?) -> [ChatRunEvent] {
        guard let runId, let pushed = ephemeralRunEvents[runId], !pushed.isEmpty else {
            return persisted
        }
        if persisted.isEmpty {
            return pushed
        }
        var persistedCounts: [String: Int] = [:]
        persistedCounts.reserveCapacity(persisted.count)
        var lastPersistedEpoch: TimeInterval = 0
        var lastPersistedPRGateEpoch: TimeInterval = 0
        for ev in persisted {
            persistedCounts[Self.eventDedupKey(ev), default: 0] += 1
            let ep = APIDate.epoch(ev.at)
            if ep > lastPersistedEpoch {
                lastPersistedEpoch = ep
            }
            if Self.isPRGateLifecycle(ev), ep > lastPersistedPRGateEpoch {
                lastPersistedPRGateEpoch = ep
            }
        }
        var newer: [ChatRunEvent] = []
        for ev in pushed {
            let key = Self.eventDedupKey(ev)
            if let remaining = persistedCounts[key], remaining > 0 {
                persistedCounts[key] = remaining - 1
                continue
            }
            let ep = APIDate.epoch(ev.at)
            if Self.isEphemeralPRGateProgress(ev) {
                // Only apply an ephemeral progress frame if no persisted pr_gates
                // transition (check_done / finished) landed at or after it.
                if lastPersistedPRGateEpoch > 0 && ep > 0 && ep <= lastPersistedPRGateEpoch {
                    continue
                }
                newer.append(ev)
                continue
            }
            if lastPersistedEpoch > 0 && ep > 0 && ep < lastPersistedEpoch - 0.25 {
                continue
            }
            newer.append(ev)
        }
        if newer.isEmpty { return persisted }
        return persisted + newer
    }

    private static func isPRGateLifecycle(_ ev: ChatRunEvent) -> Bool {
        ev.type == "lifecycle" && ev.payload["state"]?.stringValue == "pr_gates"
    }

    private static func isEphemeralPRGateProgress(_ ev: ChatRunEvent) -> Bool {
        isPRGateLifecycle(ev) && ev.payload["phase"]?.stringValue == "progress"
    }

    private static func eventDedupKey(_ ev: ChatRunEvent) -> String {
        let p = ev.payload
        let subId = p["subagent_id"]?.stringValue ?? ""
        switch ev.type {
        case "tool_call", "tool_result":
            let id = p["id"]?.stringValue ?? ""
            let tool = p["tool"]?.stringValue ?? ""
            return "\(ev.type)|\(subId)|\(id)|\(tool)"
        case "message":
            let role = p["role"]?.stringValue ?? ""
            let kind = p["kind"]?.stringValue ?? ""
            let text = (p["text"]?.stringValue ?? "")
                .trimmingCharacters(in: .whitespacesAndNewlines)
                .prefix(200)
            return "message|\(subId)|\(role)|\(kind)|\(text)"
        case "lifecycle":
            let state = p["state"]?.stringValue ?? ""
            let phase = p["phase"]?.stringValue ?? ""
            let status = p["status"]?.stringValue ?? ""
            let detail = (p["detail"]?.stringValue ?? "").prefix(120)
            return "lifecycle|\(subId)|\(state)|\(phase)|\(status)|\(detail)"
        default:
            return "\(ev.type)|\(subId)|\(canonicalPayloadKey(p))"
        }
    }

    private static func canonicalPayloadKey(_ payload: [String: JSONValue]) -> String {
        guard !payload.isEmpty else { return "" }
        var out = ""
        for k in payload.keys.sorted() {
            if !out.isEmpty { out.append(";") }
            out.append(k)
            out.append("=")
            if let v = payload[k] {
                out.append(canonicalJSONValue(v, depth: 0))
            }
            if out.count >= 256 {
                return String(out.prefix(256))
            }
        }
        return out
    }

    private static func canonicalJSONValue(_ value: JSONValue, depth: Int) -> String {
        switch value {
        case .null: return "null"
        case .bool(let b): return b ? "true" : "false"
        case .int(let n): return "\(n)"
        case .double(let d): return "\(d)"
        case .string(let s):
            return String(s.trimmingCharacters(in: .whitespacesAndNewlines).prefix(80))
        case .array(let arr):
            guard depth < 2 else { return "[\(arr.count)]" }
            let inner = arr.prefix(6).map { canonicalJSONValue($0, depth: depth + 1) }.joined(separator: ",")
            return "[\(arr.count):\(inner)]"
        case .object(let obj):
            guard depth < 2 else { return "{\(obj.count)}" }
            let inner = obj.keys.sorted().prefix(6).map { k in
                "\(k):\(obj[k].map { canonicalJSONValue($0, depth: depth + 1) } ?? "null")"
            }.joined(separator: ",")
            return "{\(inner)}"
        }
    }

    public func handle(_ event: ServerEvent) {
        if event.type == "reset" {
            clearAll()
            return
        }
        if let delta = event.chatDelta {
            if !delta.turnId.isEmpty && completedTurnIds.contains(delta.turnId) {
                return
            }
            let turn: ChatStreamingTurn
            if let existing = streams[delta.chatId] {
                turn = existing
            } else {
                turn = ChatStreamingTurn(
                    chatId: delta.chatId,
                    runId: delta.runId,
                    turnId: delta.turnId,
                    throttleInterval: throttleInterval
                )
                streams[delta.chatId] = turn
            }
            Self.touchLRU(delta.chatId, in: &streamOrder)
            while streamOrder.count > Self.maxTrackedStreams {
                let evictedChatId = streamOrder.removeFirst()
                if let evictedTurn = streams.removeValue(forKey: evictedChatId) {
                    evictedTurn.cancel()
                }
            }
            turn.apply(delta, now: now())
            let trimmed = turn.rawText.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                lastStreamedReplies[delta.chatId] = StreamedReplyRecord(
                    runId: turn.runId,
                    turnId: turn.turnId,
                    trimmedText: trimmed
                )
                Self.touchLRU(delta.chatId, in: &lastStreamedReplyOrder)
                while lastStreamedReplyOrder.count > Self.maxTrackedStreamedReplies {
                    let evictedChatId = lastStreamedReplyOrder.removeFirst()
                    lastStreamedReplies.removeValue(forKey: evictedChatId)
                }
            } else if delta.reset && delta.delta.isEmpty {
                // Tool-start reset cleared an opening line before the final reply; drop any
                // saved fingerprint for this turn so an unstreamed final reply isn't misclassified.
                if let prev = lastStreamedReplies[delta.chatId],
                   prev.turnId == delta.turnId || delta.turnId.isEmpty {
                    lastStreamedReplies.removeValue(forKey: delta.chatId)
                    Self.removeLRU(delta.chatId, from: &lastStreamedReplyOrder)
                }
            }
            return
        }
        if let push = event.runEvent {
            if Self.isTerminalRunLifecycle(push),
               !streams.values.contains(where: { $0.runId == push.runId }) {
                ephemeralRunEvents.removeValue(forKey: push.runId)
                Self.removeLRU(push.runId, from: &ephemeralRunOrder)
                return
            }
            nextSyntheticSeq += 1
            let ev = ChatRunEvent(
                seq: nextSyntheticSeq,
                type: push.eventType,
                at: push.at,
                payload: push.payload
            )
            var list = ephemeralRunEvents[push.runId] ?? []
            if Self.isEphemeralPRGateProgress(ev) {
                // Coalesce consecutive ephemeral PR gate progress ticks so a long build
                // never blows through maxEphemeralEventsPerRun and evicts earlier events.
                list.removeAll(where: Self.isEphemeralPRGateProgress)
            }
            list.append(ev)
            if list.count > Self.maxEphemeralEventsPerRun {
                list.removeFirst(list.count - Self.maxEphemeralEventsPerRun)
            }
            ephemeralRunEvents[push.runId] = list
            Self.touchLRU(push.runId, in: &ephemeralRunOrder)
            while ephemeralRunOrder.count > Self.maxTrackedEphemeralRuns {
                let evictedRunId = ephemeralRunOrder.removeFirst()
                ephemeralRunEvents.removeValue(forKey: evictedRunId)
            }
        }
    }

    /// Clears any lingering previous-turn buffer and streamed-reply record when the person
    /// starts a fresh turn (send/edit/regenerate) on `chatId`.
    public func beginNewTurn(chatId: String) {
        clear(chatId: chatId, markCompleted: true)
        lastStreamedReplies.removeValue(forKey: chatId)
        Self.removeLRU(chatId, from: &lastStreamedReplyOrder)
    }

    /// True when `message` was already streamed live via `chat.delta` for `chatId`, so callers
    /// (such as `ChatCompanion`) don't replay the finished reply word-by-word a second time.
    public func wasStreamed(chatId: String, message: API.ChatMessage) -> Bool {
        guard message.role == .assistant else { return false }
        let persisted = message.bodyMd.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !persisted.isEmpty else { return false }
        if let active = streams[chatId] {
            let runMatches = active.runId.isEmpty || (message.runId ?? "").isEmpty || active.runId == message.runId
            if runMatches && Self.matchesStreamedText(active.rawText, persisted: persisted) {
                return true
            }
        }
        if let record = lastStreamedReplies[chatId] {
            let runMatches = record.runId.isEmpty || (message.runId ?? "").isEmpty || record.runId == message.runId
            if runMatches && Self.matchesStreamedText(record.trimmedText, persisted: persisted) {
                return true
            }
        }
        return false
    }

    /// True when the active stream for `chatId` is already represented in `messages` (or belongs
    /// to a different run), allowing the transcript to swap from live to persisted on the exact
    /// same frame with zero blank gap and zero duplicate rendering.
    public func isSuperseded(chatId: String, runId: String?, messages: [API.ChatMessage]) -> Bool {
        guard let turn = streams[chatId] else { return true }
        return isSupersededByMessages(turn: turn, runId: runId, messages: messages)
    }

    /// Whether the transcript should keep rendering the live turn row across an idle transition
    /// while waiting for `API.listChatMessages` to deliver the persisted reply row.
    ///
    /// Because `API.getChat` and `API.listChatMessages` refetch independently after `chat.updated`,
    /// `isRunning` can flip `false` while `messages` is still stale (`messagesAuthoritative == false`).
    /// Holding the live turn mounted until either the persisted reply matches (`streamSuperseded`)
    /// or `messagesAuthoritative` confirms no reply arrived prevents the vanish-and-reappear flash.
    public static func shouldKeepLiveTurnMounted(
        isRunning: Bool,
        wasShowingLiveTurn: Bool,
        hasActiveStream: Bool,
        streamSuperseded: Bool,
        messagesAuthoritative: Bool
    ) -> Bool {
        if isRunning { return true }
        if hasActiveStream {
            return !streamSuperseded && !messagesAuthoritative
        }
        return wasShowingLiveTurn && !messagesAuthoritative
    }

    /// Drops a chat's streaming buffer once the turn stops running and its persisted message list
    /// has caught up, its persisted reply arrives, or a newer run/user turn supersedes a completed
    /// buffer. When `isAuthoritative` is false (stale cached session while switching chats) or
    /// `messagesAuthoritative` is false (`getChat` flipped idle before `listChatMessages` finished),
    /// active streams are held until the persisted row lands so text never flashes blank.
    public func reconcile(
        chatId: String,
        runId: String?,
        isRunning: Bool,
        messages: [API.ChatMessage],
        isAuthoritative: Bool = true,
        messagesAuthoritative: Bool = true
    ) {
        if !isRunning {
            if let existing = streams[chatId] {
                if isSupersededByMessages(turn: existing, runId: runId, messages: messages) {
                    clear(chatId: chatId, markCompleted: true)
                } else if messagesAuthoritative && (isAuthoritative || existing.isDone) {
                    clear(chatId: chatId, markCompleted: true)
                }
            }
            if isAuthoritative && messagesAuthoritative, let runId {
                ephemeralRunEvents.removeValue(forKey: runId)
                Self.removeLRU(runId, from: &ephemeralRunOrder)
            }
            return
        }
        guard let turn = streams[chatId] else { return }
        if isSupersededByMessages(turn: turn, runId: runId, messages: messages) {
            clear(chatId: chatId, markCompleted: true)
        }
    }

    private func isSupersededByMessages(turn: ChatStreamingTurn, runId: String?, messages: [API.ChatMessage]) -> Bool {
        if let runId, !runId.isEmpty, !turn.runId.isEmpty, turn.runId != runId {
            return true
        }
        guard let last = messages.last else { return false }
        let trimmedStream = turn.rawText.trimmingCharacters(in: .whitespacesAndNewlines)
        if last.role == .user {
            // Only treat a trailing user message as superseding a completed stream when that
            // stream's reply is already persisted before the newer user message (e.g. a new turn
            // started after a previous one finished in the background). Never wipe a turn that
            // just received `chat.delta(done: true)` while waiting for its own persisted reply
            // row to arrive after the triggering user message.
            guard turn.isDone else { return false }
            if let prevAssistant = messages.last(where: { $0.role == .assistant }) {
                let matchesRun = turn.runId.isEmpty || (prevAssistant.runId ?? "").isEmpty || prevAssistant.runId == turn.runId
                if matchesRun && Self.matchesStreamedText(turn.rawText, persisted: prevAssistant.bodyMd) {
                    return true
                }
            }
            return false
        }
        if last.role == .assistant {
            let matchesRun = turn.runId.isEmpty || (last.runId ?? "").isEmpty || last.runId == turn.runId
            if matchesRun {
                if turn.isDone && trimmedStream.isEmpty {
                    return true
                }
                if Self.matchesStreamedText(turn.rawText, persisted: last.bodyMd) {
                    return true
                }
            }
        }
        return false
    }

    private static func matchesStreamedText(_ rawText: String, persisted: String) -> Bool {
        let persistedTrimmed = persisted.trimmingCharacters(in: .whitespacesAndNewlines)
        let rawTrimmed = rawText.trimmingCharacters(in: .whitespacesAndNewlines)
        if matchesPersistedReply(streamed: rawTrimmed, persisted: persistedTrimmed) {
            return true
        }
        // Server strips trailing silent fences (such as ```followups) before persisting. Compare
        // against the prepared display markdown so short replies with followups still match.
        let visible = ChatStreamingMarkdownLogic.prepareForDisplay(rawText)
            .markdown
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return visible != rawTrimmed && matchesPersistedReply(streamed: visible, persisted: persistedTrimmed)
    }

    private static func matchesPersistedReply(streamed: String, persisted: String) -> Bool {
        guard !streamed.isEmpty, !persisted.isEmpty else { return false }
        if streamed == persisted { return true }
        let minLen = min(streamed.count, persisted.count)
        if persisted.hasPrefix(streamed) && (streamed.count >= 32 || streamed.count * 2 >= persisted.count) {
            return true
        }
        if streamed.hasPrefix(persisted) && (persisted.count >= 32 || persisted.count * 2 >= streamed.count) {
            return true
        }
        if minLen >= 64 && streamed.prefix(64) == persisted.prefix(64) {
            return true
        }
        return false
    }

    private func markTurnCompleted(_ turnId: String) {
        guard !turnId.isEmpty, completedTurnIds.insert(turnId).inserted else { return }
        completedTurnOrder.append(turnId)
        if completedTurnOrder.count > Self.maxCompletedTurnIds {
            let evicted = completedTurnOrder.removeFirst()
            completedTurnIds.remove(evicted)
        }
    }

    public func clear(chatId: String) {
        clear(chatId: chatId, markCompleted: false)
    }

    private static func isTerminalRunLifecycle(_ push: RunEventPushPayload) -> Bool {
        guard push.eventType == "lifecycle" else { return false }
        if let subId = push.payload["subagent_id"]?.stringValue, !subId.isEmpty {
            return false
        }
        guard let state = push.payload["state"]?.stringValue else { return false }
        return state == "completed" || state == "failed" || state == "cancelled"
    }

    private static func touchLRU(_ key: String, in order: inout [String]) {
        if let idx = order.firstIndex(of: key) {
            if idx == order.count - 1 { return }
            order.remove(at: idx)
        }
        order.append(key)
    }

    private static func removeLRU(_ key: String, from order: inout [String]) {
        if let idx = order.firstIndex(of: key) {
            order.remove(at: idx)
        }
    }

    private func clear(chatId: String, markCompleted: Bool) {
        Self.removeLRU(chatId, from: &streamOrder)
        if let existing = streams.removeValue(forKey: chatId) {
            existing.cancel()
            if markCompleted {
                markTurnCompleted(existing.turnId)
            }
        }
    }

    public func clearAll() {
        for turn in streams.values { turn.cancel() }
        streams.removeAll()
        ephemeralRunEvents.removeAll()
        completedTurnIds.removeAll()
        completedTurnOrder.removeAll()
        lastStreamedReplies.removeAll()
        streamOrder.removeAll()
        ephemeralRunOrder.removeAll()
        lastStreamedReplyOrder.removeAll()
    }
}

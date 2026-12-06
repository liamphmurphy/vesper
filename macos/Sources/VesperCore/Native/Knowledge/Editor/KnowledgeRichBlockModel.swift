import Foundation

// MARK: - Rich Block Payload

/// Parsed payload for a fenced rich block embedded inside a Knowledge or Doc markdown document.
///
/// Reuses Chat's exact spec parsers plus Knowledge's native `base` / `sheet-range` / `sheet-chart`
/// embeds, excluding chat-turn-only interactive prompts (`ask`, `choices`, `workflow-run`, etc.).
public enum KnowledgeRichBlockPayload: Sendable, Equatable, Hashable {
    case richBlock(ChatRichBlock)
    case embedded(EmbeddedBlockKind)
    case chart(ChatChartSpec)
    case stats(ChatStatsSpec)
    case diff(ChatDiffSpec)
    case compare(ChatCompareSpec)
    case timeline(ChatTimelineSpec)
    case tree(ChatTreeSpec)
    case compareImages(ChatCompareImagesSpec)
    case graph(ChatGraphSpec)
    case plot(ChatPlotSpec)
    case map(ChatMapSpec)
    case dataTable(ChatDataTableSpec)
    case codeGroup(ChatCodeGroupSpec)
    case kv(ChatKVSpec)
    case jsonTree(ChatJSONTreeSpec)
    case http(ChatHTTPSpec)
    case tabs(ChatTabsSpec)
    case details(ChatDetailsSpec)
    case base
    case sheetRange
    case sheetChart
    case invalid(kind: String, error: String)

    public var isInvalid: Bool {
        if case .invalid = self { return true }
        return false
    }

    public var errorMessage: String? {
        if case .invalid(_, let error) = self { return error }
        return nil
    }

    public var displayName: String {
        switch self {
        case .richBlock(let block): block.kind.displayName
        case .embedded(let kind):
            switch kind {
            case .math: "Math"
            case .mermaid: "Mermaid"
            case .svgImage: "SVG"
            case .svgSteps: "SVG Steps"
            case .app: "App"
            case .mockup: "Mockup"
            }
        case .chart: "Chart"
        case .stats: "Stats"
        case .diff: "Diff"
        case .compare: "Comparison"
        case .timeline: "Timeline"
        case .tree: "Tree"
        case .compareImages: "Image Comparison"
        case .graph: "Graph"
        case .plot: "Plot"
        case .map: "Map"
        case .dataTable: "Data Table"
        case .codeGroup: "Code Group"
        case .kv: "Key-Value"
        case .jsonTree: "JSON Tree"
        case .http: "HTTP"
        case .tabs: "Tabs"
        case .details: "Details"
        case .base: "Base"
        case .sheetRange: "Sheet Range"
        case .sheetChart: "Sheet Chart"
        case .invalid(let kind, _): kind
        }
    }

    public var symbolName: String {
        switch self {
        case .richBlock(let block): block.kind.symbol
        case .embedded(let kind):
            switch kind {
            case .math: "function"
            case .mermaid: "point.3.connected.trianglepath.dotted"
            case .svgImage, .svgSteps: "scribble.variable"
            case .app: "app.dashed"
            case .mockup: "rectangle.on.rectangle"
            }
        case .chart, .sheetChart: "chart.bar.xaxis"
        case .stats: "number.square"
        case .diff: "plus.forwardslash.minus"
        case .compare: "tablecells"
        case .timeline: "calendar.day.timeline.left"
        case .tree: "list.bullet.indent"
        case .compareImages: "photo.on.rectangle"
        case .graph: "circle.hexagongrid"
        case .plot: "waveform.path.ecg"
        case .map: "map"
        case .dataTable, .sheetRange: "tablecells"
        case .codeGroup: "curlybraces"
        case .kv: "list.bullet.rectangle"
        case .jsonTree: "curlybraces.square"
        case .http: "network"
        case .tabs: "rectangle.topthird.inset.filled"
        case .details: "chevron.right.square"
        case .base: "square.grid.2x2"
        case .invalid: "exclamationmark.triangle"
        }
    }
}

// MARK: - Knowledge Rich Block Model

/// Pure Foundation model for a fenced rich block embedded in `KnowledgeEditorDocument`,
/// with exact source-range tracking, byte-for-byte no-op round-trip preservation, and live re-parsing.
public struct KnowledgeRichBlockModel: Sendable, Equatable, Hashable, Identifiable {
    public let id: String
    /// UTF-16 range of the full fenced block in the original markdown (excluding trailing newline).
    public var sourceRange: NSRange
    /// UTF-8 byte range of the full fenced block in the original markdown.
    public var utf8ByteRange: Range<Int>
    /// Exact original fenced markdown text; returned verbatim by `serialize()` when `isDirty == false`.
    public let originalRawText: String
    /// Whether the block body has been modified since opening.
    public var isDirty: Bool
    /// Line ending preserved from the original block (`"\r\n"` or `"\n"`).
    public var lineEnding: String
    /// Leading spaces (0...3) before the opening fence marker.
    public var openingIndent: String
    /// Fence marker character (`"`"` or `"~"`).
    public var fenceChar: Character
    /// Opening fence marker length (`>= 3`).
    public var fenceLength: Int
    /// Trimmed info string after the opening fence marker (e.g. `"statblock"`, `"diff go"`).
    public var infoString: String
    /// Normalized lowercase first word of `infoString` (e.g. `"statblock"`, `"diff"`).
    public var tag: String
    /// Inner body text between the opening and closing fence lines.
    public var body: String
    /// Parsed rich-block payload (or `.invalid` if syntax is malformed).
    public var payload: KnowledgeRichBlockPayload

    public init(
        id: String,
        sourceRange: NSRange,
        utf8ByteRange: Range<Int>,
        originalRawText: String,
        isDirty: Bool = false,
        lineEnding: String = "\n",
        openingIndent: String = "",
        fenceChar: Character = "`",
        fenceLength: Int = 3,
        infoString: String,
        tag: String,
        body: String,
        payload: KnowledgeRichBlockPayload
    ) {
        self.id = id
        self.sourceRange = sourceRange
        self.utf8ByteRange = utf8ByteRange
        self.originalRawText = originalRawText
        self.isDirty = isDirty
        self.lineEnding = lineEnding
        self.openingIndent = openingIndent
        self.fenceChar = fenceChar
        self.fenceLength = max(3, fenceLength)
        self.infoString = infoString
        self.tag = tag
        self.body = body
        self.payload = payload
    }

    // MARK: Serialization & Editing

    /// Serializes the block back to a fenced markdown block.
    /// Returns `originalRawText` verbatim when untouched for byte-for-byte identity on no-op saves.
    public func serialize() -> String {
        guard isDirty else { return originalRawText }
        let normalizedBody = normalizeLineEndings(body, to: lineEnding)
        let safeFenceLen = max(fenceLength, Self.minimumSafeFenceLength(for: normalizedBody, char: fenceChar))
        let marker = String(repeating: fenceChar, count: safeFenceLen)
        let opener = "\(openingIndent)\(marker)\(infoString)"
        let closer = "\(openingIndent)\(marker)"
        if normalizedBody.isEmpty {
            return "\(opener)\(lineEnding)\(closer)"
        }
        return "\(opener)\(lineEnding)\(normalizedBody)\(lineEnding)\(closer)"
    }

    /// Replaces the inner body of the block and re-parses its payload.
    /// Returns `true` if the body changed.
    @discardableResult
    public mutating func applyBody(_ newBody: String) -> Bool {
        let normalized = normalizeLineEndings(newBody, to: "\n")
        let current = normalizeLineEndings(body, to: "\n")
        guard normalized != current else { return false }
        body = newBody
        payload = Self.parsePayload(info: infoString, body: newBody)
            ?? .invalid(kind: tag, error: "Unsupported rich block kind '\(tag)'.")
        isDirty = true
        return true
    }

    private func normalizeLineEndings(_ text: String, to target: String) -> String {
        let lf = text.replacingOccurrences(of: "\r\n", with: "\n")
        return target == "\r\n" ? lf.replacingOccurrences(of: "\n", with: "\r\n") : lf
    }

    /// Ensures the serialized fence marker is strictly longer than any matching fence run in `body`.
    public static func minimumSafeFenceLength(for body: String, char: Character) -> Int {
        var longest = 0
        for line in body.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline) {
            let trimmed = line.drop(while: { $0 == " " })
            var run = 0
            for c in trimmed {
                if c == char { run += 1 } else { break }
            }
            if run > longest { longest = run }
        }
        return max(3, longest + 1)
    }

    /// Formats a fenced markdown block with a fence marker guaranteed not to collide with `body`.
    public static func fencedMarkdown(tag: String, body: String, lineEnding: String = "\n") -> String {
        let trimmed = body.trimmingCharacters(in: .whitespacesAndNewlines)
        let len = minimumSafeFenceLength(for: trimmed, char: "`")
        let marker = String(repeating: "`", count: len)
        if trimmed.isEmpty {
            return "\(marker)\(tag)\(lineEnding)\(marker)"
        }
        return "\(marker)\(tag)\(lineEnding)\(trimmed)\(lineEnding)\(marker)"
    }

    // MARK: Tag Classification & Payload Parsing

    /// Returns `true` if `info` names a rich block fence supported in Knowledge and Docs.
    public static func isSupportedFenceInfo(_ info: String?) -> Bool {
        let word = ChatFenceParsers.firstWord(of: info)
        guard !word.isEmpty else { return false }
        if word == "base" || word == "sheet-range" || word == "sheet-chart" { return true }
        if EmbeddedBlockKind.classify(info: info) != nil { return true }
        if let richKind = ChatRichBlockKind.classify(info: info), richKind != .ask { return true }
        return ChatChartSpec.isChartFence(info)
            || ChatStatsSpec.isStatsFence(info)
            || ChatDiffSpec.isDiffFence(info)
            || ChatCompareSpec.isCompareFence(info)
            || ChatTimelineSpec.isTimelineFence(info)
            || ChatTreeSpec.isTreeFence(info)
            || ChatCompareImagesSpec.isCompareImagesFence(info)
            || ChatGraphSpec.isGraphFence(info)
            || ChatPlotSpec.isPlotFence(info)
            || ChatMapSpec.isMapFence(info)
            || ChatDataTableSpec.isDataTableFence(info)
            || ChatCodeGroupSpec.isCodeGroupFence(info)
            || ChatKVSpec.isKVFence(info)
            || ChatJSONTreeSpec.isJSONTreeFence(info)
            || ChatHTTPSpec.isHTTPFence(info)
            || ChatTabsSpec.isTabsFence(info)
            || ChatDetailsSpec.isDetailsFence(info)
    }

    /// Parses `body` according to `info`, returning `nil` if `info` is not a supported rich block tag.
    public static func parsePayload(info: String?, body: String) -> KnowledgeRichBlockPayload? {
        let word = ChatFenceParsers.firstWord(of: info)
        guard !word.isEmpty else { return nil }

        switch word {
        case "base": return .base
        case "sheet-range": return .sheetRange
        case "sheet-chart": return .sheetChart
        default: break
        }

        if let embedded = EmbeddedBlockKind.classify(info: info) {
            return .embedded(embedded)
        }

        if let richKind = ChatRichBlockKind.classify(info: info) {
            guard richKind != .ask else { return nil }
            switch ChatRichBlock.parse(kind: richKind, source: body) {
            case .success(let block): return .richBlock(block)
            case .failure(let err): return .invalid(kind: richKind.rawValue, error: err.message)
            }
        }

        if ChatChartSpec.isChartFence(info) {
            switch ChatChartSpec.parse(body) {
            case .success(let spec): return .chart(spec)
            case .failure(let err): return .invalid(kind: "chart", error: err.message)
            }
        }
        if ChatStatsSpec.isStatsFence(info) {
            switch ChatStatsSpec.parse(body) {
            case .success(let spec): return .stats(spec)
            case .failure(let err): return .invalid(kind: "stats", error: err.message)
            }
        }
        if ChatDiffSpec.isDiffFence(info) {
            switch ChatDiffSpec.parse(body, info: info) {
            case .success(let spec): return .diff(spec)
            case .failure(let err): return .invalid(kind: "diff", error: err.message)
            }
        }
        if ChatCompareSpec.isCompareFence(info) {
            switch ChatCompareSpec.parse(body) {
            case .success(let spec): return .compare(spec)
            case .failure(let err): return .invalid(kind: "compare", error: err.message)
            }
        }
        if ChatTimelineSpec.isTimelineFence(info) {
            switch ChatTimelineSpec.parse(body) {
            case .success(let spec): return .timeline(spec)
            case .failure(let err): return .invalid(kind: "timeline", error: err.message)
            }
        }
        if ChatTreeSpec.isTreeFence(info) {
            switch ChatTreeSpec.parse(body, info: info) {
            case .success(let spec): return .tree(spec)
            case .failure(let err): return .invalid(kind: "tree", error: err.message)
            }
        }
        if ChatCompareImagesSpec.isCompareImagesFence(info) {
            switch ChatCompareImagesSpec.parse(body) {
            case .success(let spec): return .compareImages(spec)
            case .failure(let err): return .invalid(kind: "compare-images", error: err.message)
            }
        }
        if ChatGraphSpec.isGraphFence(info) {
            switch ChatGraphSpec.parse(body) {
            case .success(let spec): return .graph(spec)
            case .failure(let err): return .invalid(kind: "graph", error: err.message)
            }
        }
        if ChatPlotSpec.isPlotFence(info) {
            switch ChatPlotSpec.parse(body) {
            case .success(let spec): return .plot(spec)
            case .failure(let err): return .invalid(kind: "plot", error: err.message)
            }
        }
        if ChatMapSpec.isMapFence(info) {
            switch ChatMapSpec.parse(body) {
            case .success(let spec): return .map(spec)
            case .failure(let err): return .invalid(kind: "map", error: err.message)
            }
        }
        if ChatDataTableSpec.isDataTableFence(info) {
            switch ChatDataTableSpec.parse(body) {
            case .success(let spec): return .dataTable(spec)
            case .failure(let err): return .invalid(kind: "datatable", error: err.message)
            }
        }
        if ChatCodeGroupSpec.isCodeGroupFence(info) {
            switch ChatCodeGroupSpec.parse(body) {
            case .success(let spec): return .codeGroup(spec)
            case .failure(let err): return .invalid(kind: "code-group", error: err.message)
            }
        }
        if ChatKVSpec.isKVFence(info) {
            switch ChatKVSpec.parse(body) {
            case .success(let spec): return .kv(spec)
            case .failure(let err): return .invalid(kind: "kv", error: err.message)
            }
        }
        if ChatJSONTreeSpec.isJSONTreeFence(info) {
            switch ChatJSONTreeSpec.parse(body, info: info) {
            case .success(let spec): return .jsonTree(spec)
            case .failure(let err): return .invalid(kind: "json-tree", error: err.message)
            }
        }
        if ChatHTTPSpec.isHTTPFence(info) {
            switch ChatHTTPSpec.parse(body) {
            case .success(let spec): return .http(spec)
            case .failure(let err): return .invalid(kind: "http", error: err.message)
            }
        }
        if ChatTabsSpec.isTabsFence(info) {
            switch ChatTabsSpec.parse(body) {
            case .success(let spec): return .tabs(spec)
            case .failure(let err): return .invalid(kind: "tabs", error: err.message)
            }
        }
        if ChatDetailsSpec.isDetailsFence(info) {
            switch ChatDetailsSpec.parse(body, info: info) {
            case .success(let spec): return .details(spec)
            case .failure(let err): return .invalid(kind: "details", error: err.message)
            }
        }
        return nil
    }

    // MARK: Document Scanner

    private static let fenceRegex = try! NSRegularExpression(pattern: "^( {0,3})(`{3,}|~{3,})(.*)$")

    /// Scans `markdown` for closed fenced rich blocks outside YAML frontmatter and other fenced code blocks.
    /// Unclosed fences are skipped so a user typing a new fence in prose isn't interrupted.
    public static func parseRichBlocks(in markdown: String) -> [KnowledgeRichBlockModel] {
        let lines = KnowledgeMarkdownSyntax.splitLines(markdown)
        guard lines.count >= 2 else { return [] }

        let ns = markdown as NSString
        var blocks: [KnowledgeRichBlockModel] = []
        var lineIndex = 0

        // Skip YAML frontmatter on line 0.
        if let first = lines.first, first.text == "---" {
            var idx = 1
            while idx < lines.count {
                if lines[idx].text == "---" || lines[idx].text == "..." {
                    lineIndex = idx + 1
                    break
                }
                idx += 1
            }
        }

        while lineIndex < lines.count {
            let line = lines[lineIndex]
            let lineNS = line.text as NSString
            guard let match = fenceRegex.firstMatch(in: line.text, range: NSRange(location: 0, length: lineNS.length)) else {
                lineIndex += 1
                continue
            }

            let indent = lineNS.substring(with: match.range(at: 1))
            let marker = lineNS.substring(with: match.range(at: 2))
            let rawInfo = lineNS.substring(with: match.range(at: 3))
            guard let fenceChar = marker.first else {
                lineIndex += 1
                continue
            }
            // CommonMark: backtick fence info strings cannot contain backticks.
            if fenceChar == "`" && rawInfo.contains("`") {
                lineIndex += 1
                continue
            }

            // Scan forward for matching closing fence.
            var closeIndex: Int?
            var scan = lineIndex + 1
            while scan < lines.count {
                let candidate = lines[scan].text
                let candNS = candidate as NSString
                if let closeMatch = fenceRegex.firstMatch(in: candidate, range: NSRange(location: 0, length: candNS.length)) {
                    let closeMarker = candNS.substring(with: closeMatch.range(at: 2))
                    let closeInfo = candNS.substring(with: closeMatch.range(at: 3)).trimmingCharacters(in: .whitespaces)
                    if closeMarker.first == fenceChar && closeMarker.count >= marker.count && closeInfo.isEmpty {
                        closeIndex = scan
                        break
                    }
                }
                scan += 1
            }

            // Unclosed fence: consume through EOF as plain prose (do not extract partial rich blocks).
            guard let endLineIndex = closeIndex else {
                break
            }

            let infoTrimmed = rawInfo.trimmingCharacters(in: .whitespaces)
            let tag = ChatFenceParsers.firstWord(of: infoTrimmed)
            let bodyLines = (lineIndex + 1..<endLineIndex).map { lines[$0].text }
            let bodyText = bodyLines.joined(separator: "\n")

            if let payload = parsePayload(info: infoTrimmed, body: bodyText) {
                let startUTF16 = lines[lineIndex].utf16Offset
                let endUTF16 = lines[endLineIndex].utf16Offset + lines[endLineIndex].contentUTF16Length
                let sourceRange = NSRange(location: startUTF16, length: endUTF16 - startUTF16)
                let rawText = ns.substring(with: sourceRange)
                let utf8Range = computeUTF8Range(for: sourceRange, in: markdown)
                let lineEnding = rawText.contains("\r\n") ? "\r\n" : "\n"

                blocks.append(KnowledgeRichBlockModel(
                    id: "rich-\(blocks.count)-\(startUTF16)",
                    sourceRange: sourceRange,
                    utf8ByteRange: utf8Range,
                    originalRawText: rawText,
                    isDirty: false,
                    lineEnding: lineEnding,
                    openingIndent: indent,
                    fenceChar: fenceChar,
                    fenceLength: marker.count,
                    infoString: infoTrimmed,
                    tag: tag,
                    body: bodyText,
                    payload: payload
                ))
            }

            lineIndex = endLineIndex + 1
        }

        return blocks
    }

    private static func computeUTF8Range(for nsRange: NSRange, in text: String) -> Range<Int> {
        guard let swiftRange = Range(nsRange, in: text) else { return 0..<0 }
        let start = text.utf8.distance(from: text.startIndex, to: swiftRange.lowerBound)
        let end = text.utf8.distance(from: text.startIndex, to: swiftRange.upperBound)
        return start..<end
    }
}

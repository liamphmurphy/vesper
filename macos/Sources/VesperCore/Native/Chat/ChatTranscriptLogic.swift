import Foundation
import VesperClient

// MARK: - Context Markers (`web/lib/chat-context.ts`)

public enum ChatContextMarker {
    public static let legacyWork = "\n\n<!-- vesper:work-context -->\n"
    public static let knowledge = "\n\n<!-- vesper:knowledge-context -->\n"
    public static let customApp = "\n\n<!-- vesper:custom-app-context -->\n"
    public static let maps = "\n\n<!-- vesper:maps-context -->\n"
    public static let scheduledPromptNote = "\n\n(Vesper: this is a scheduled task and nobody is watching it run. Don't ask questions: do the work and end with the result, which goes to the person's Inbox.)"
    static let all = [knowledge, legacyWork, customApp, maps, scheduledPromptNote]
}

public typealias ChatStrippedContext = CsStrippedContext

extension CsStrippedContext {
    public init(typedBody: String) {
        self.init(typedBody: typedBody, knowledgeContextLines: [], customAppContextLines: [], mapsContextLines: [])
    }
}

// MARK: - Sources & Citations (`web/lib/chat-sources.ts`)

public struct ChatListedSource: Sendable, Equatable, Hashable {
    public var title: String
    public var url: String
    public var number: Int?
    public var ref: String?

    public init(title: String, url: String, number: Int? = nil, ref: String? = nil) {
        self.title = title
        self.url = url
        self.number = number
        self.ref = ref
    }
}

// MARK: - Transcript Segments

public enum ChatMessageSegment: Sendable, Equatable {
    case markdown(String)
    case embedded(EmbeddedBlockKind, source: String, info: String?, index: Int)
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
    case choices(ChatChoicesCard)
    case recommend([ChatRecommendCard])
    case gallery(ChatGallerySpec)
    case product(ChatProductSpec)
    case workflowRun(ChatWorkflowRunCard)
    case canvas(id: String)
    case pdf(id: String)
    case researchPlan(ChatResearchPlanCard)
    case callout(ChatCalloutBlock)
    case checklist(ChatChecklistBlock)
    /// One of the newer rich reply blocks (`ChatRichBlockKind`). `index` counts rich blocks in the
    /// message from 0, so an interactive card can key its state to the message and its position.
    case richBlock(ChatRichBlock, source: String, index: Int)
    /// A visualization fence whose spec failed validation: shows a visible error banner and raw source.
    case invalidBlock(kind: String, error: String, source: String)
}

public struct ParsedChatMessage: Sendable, Equatable {
    public var typedBody: String
    public var context: ChatStrippedContext
    public var segments: [ChatMessageSegment]
    public var sources: [ChatListedSource]
    public var mentions: [String]
    public var entityRefs: [ChatEntityRef]
    /// Number of valid ` ```map ` blocks omitted because the host renders them on a main map canvas.
    public var suppressedMapCount: Int

    public var hasWorkflowRunSegment: Bool {
        segments.contains { if case .workflowRun = $0 { return true }; return false }
    }

    public var hasCanvasSegment: Bool {
        segments.contains { if case .canvas = $0 { return true }; return false }
    }

    public init(
        typedBody: String,
        context: ChatStrippedContext,
        segments: [ChatMessageSegment],
        sources: [ChatListedSource] = [],
        mentions: [String] = [],
        entityRefs: [ChatEntityRef] = [],
        suppressedMapCount: Int = 0
    ) {
        self.typedBody = typedBody
        self.context = context
        self.segments = segments
        self.sources = sources
        self.mentions = mentions
        self.entityRefs = entityRefs
        self.suppressedMapCount = suppressedMapCount
    }
}

/// Thin Swift adapter backed by the Rust core (`store/chat_stream/transcript.rs`).
public enum ChatTranscriptLogic {
    public static let citeScheme = "cite:"

    // MARK: Context Stripping

    /// Splits appended dock context markers (`knowledge-context`, `custom-app-context`, legacy `work-context`)
    /// and internal scheduled prompt notes from the user's typed text.
    public static func stripContext(_ body: String) -> ChatStrippedContext {
        csStripContext(body: body)
    }

    // MARK: Sources Extraction & Citations

    public static func splitSourceList(_ markdown: String) -> (body: String, sources: [ChatListedSource]) {
        let result = csSplitSourceList(markdown: markdown)
        return (result.body, result.sources.map(mapSource))
    }

    public static func linkCitations(_ markdown: String, numbers: [Int]) -> String {
        csLinkCitations(markdown: markdown, numbers: numbers.map(Int64.init))
    }

    public static func summaryText(_ markdown: String) -> String {
        csSummaryText(markdown: markdown)
    }

    public static func sourceSplitLabel(vesper: Int, web: Int) -> String {
        csSourceSplitLabel(vesper: Int64(vesper), web: Int64(web))
    }

    // MARK: Message Segment Parser (Linear Single-Pass)

    public static func parseMessage(
        _ rawBody: String,
        extractSources: Bool = true,
        knownPersonaNames: [String] = [],
        interactiveChecklists: Bool? = nil,
        suppressInlineMaps: Bool = false
    ) -> ParsedChatMessage {
        let parsed = csParseMessage(
            rawBody: rawBody,
            extractSources: extractSources,
            knownPersonaNames: knownPersonaNames,
            interactiveChecklists: interactiveChecklists,
            suppressInlineMaps: suppressInlineMaps
        )
        let entityRefs = extractSources ? ChatEntityRefExtractor.extract(from: parsed.bodyWithoutSources) : []
        return ParsedChatMessage(
            typedBody: parsed.typedBody,
            context: parsed.context,
            segments: mapSegments(parsed.segments),
            sources: parsed.sources.map(mapSource),
            mentions: parsed.mentions,
            entityRefs: entityRefs,
            suppressedMapCount: Int(parsed.suppressedMapCount)
        )
    }

    public static func parseSegments(
        _ markdown: String,
        citationNumbers: [Int] = [],
        interactiveChecklists: Bool = false,
        suppressInlineMaps: Bool = false
    ) -> [ChatMessageSegment] {
        let parsed = csParseTranscriptSegments(
            markdown: markdown,
            citationNumbers: citationNumbers.map(Int64.init),
            interactiveChecklists: interactiveChecklists,
            suppressInlineMaps: suppressInlineMaps
        )
        return mapSegments(parsed.segments)
    }

    /// Returns `bodyMd` with suppressed ` ```map ` fences removed when inline maps are hidden,
    /// so long map JSON payloads targeting the main canvas don't trigger reply folding or leak
    /// into collapsed previews.
    public static func bodyForReplyFolding(_ bodyMd: String, suppressInlineMaps: Bool) -> String {
        csBodyForReplyFolding(bodyMd: bodyMd, suppressInlineMaps: suppressInlineMaps)
    }

    // MARK: Multi-Persona @Mention Parsing

    /// Extracts `@mentions` outside code fences and inline code, matching known multi-word persona names first.
    public static func parseMentions(in text: String, knownNames: [String] = []) -> [String] {
        csParseMentions(text: text, knownNames: knownNames)
    }

    // MARK: Rust Record Mapping

    private static func mapSource(_ raw: CsListedSource) -> ChatListedSource {
        ChatListedSource(title: raw.title, url: raw.url, number: raw.number.map(Int.init), ref: raw.refName)
    }

    private static func mapEmbeddedKind(_ kind: EmBlockKind) -> EmbeddedBlockKind {
        switch kind {
        case .math: .math
        case .mermaid: .mermaid
        case .svgImage: .svgImage
        case .svgSteps: .svgSteps
        case .app: .app
        case .mockup: .mockup
        }
    }

    private static func mapSegments(_ rawSegments: [CsSegment]) -> [ChatMessageSegment] {
        var out: [ChatMessageSegment] = []
        out.reserveCapacity(rawSegments.count)
        var richBlockIndex = 0

        for seg in rawSegments {
            switch seg {
            case .markdown(let text):
                out.append(.markdown(text))
            case .embedded(let kind, let source, let info, let index):
                out.append(.embedded(mapEmbeddedKind(kind), source: source, info: info, index: Int(index)))
            case .richBlockFence(let kind, let source):
                if let richKind = ChatRichBlockKind(rawValue: kind) {
                    switch ChatRichBlock.parse(kind: richKind, source: source) {
                    case .success(let block):
                        out.append(.richBlock(block, source: source, index: richBlockIndex))
                        richBlockIndex += 1
                    case .failure(let err):
                        out.append(.invalidBlock(kind: richKind.rawValue, error: err.message, source: source))
                    }
                }
            case .specialFence(let kind, let source, let info):
                if let mapped = mapSpecialFence(kind: kind, source: source, info: info) {
                    out.append(mapped)
                }
            case .recommendGroup(let sources):
                let cards = sources.compactMap { ChatRecommendCard.parse($0) }
                if !cards.isEmpty {
                    out.append(.recommend(cards))
                }
            case .canvas(let id):
                out.append(.canvas(id: id))
            case .pdf(let id):
                out.append(.pdf(id: id))
            case .callout(let kind, let rawType, let title, let body, let collapsible, let defaultCollapsed):
                out.append(.callout(ChatCalloutBlock(
                    kind: kind,
                    rawType: rawType,
                    title: title,
                    body: body,
                    collapsible: collapsible,
                    defaultCollapsed: defaultCollapsed
                )))
            case .checklist(let items):
                out.append(.checklist(ChatChecklistBlock(
                    items: items.map {
                        ChatChecklistItem(
                            index: Int($0.index),
                            defaultChecked: $0.defaultChecked,
                            indentLevel: Int($0.indentLevel),
                            text: $0.text
                        )
                    }
                )))
            }
        }
        return out
    }

    private static func wrap<Spec>(
        _ kind: String,
        _ source: String,
        _ result: Result<Spec, ChatChartError>,
        _ make: (Spec) -> ChatMessageSegment
    ) -> ChatMessageSegment {
        switch result {
        case .success(let spec): make(spec)
        case .failure(let err): .invalidBlock(kind: kind, error: err.message, source: source)
        }
    }

    private static func wrap<Spec>(
        _ kind: String,
        _ source: String,
        _ result: Result<Spec, ChatVisualizationError>,
        _ make: (Spec) -> ChatMessageSegment
    ) -> ChatMessageSegment {
        switch result {
        case .success(let spec): make(spec)
        case .failure(let err): .invalidBlock(kind: kind, error: err.message, source: source)
        }
    }

    private static func mapSpecialFence(kind: String, source: String, info: String?) -> ChatMessageSegment? {
        switch kind {
        case "chart": wrap(kind, source, ChatChartSpec.parse(source), ChatMessageSegment.chart)
        case "stats": wrap(kind, source, ChatStatsSpec.parse(source), ChatMessageSegment.stats)
        case "diff": wrap(kind, source, ChatDiffSpec.parse(source, info: info), ChatMessageSegment.diff)
        case "compare": wrap(kind, source, ChatCompareSpec.parse(source), ChatMessageSegment.compare)
        case "timeline": wrap(kind, source, ChatTimelineSpec.parse(source), ChatMessageSegment.timeline)
        case "tree": wrap(kind, source, ChatTreeSpec.parse(source, info: info), ChatMessageSegment.tree)
        case "compare-images": wrap(kind, source, ChatCompareImagesSpec.parse(source), ChatMessageSegment.compareImages)
        case "graph": wrap(kind, source, ChatGraphSpec.parse(source), ChatMessageSegment.graph)
        case "plot": wrap(kind, source, ChatPlotSpec.parse(source), ChatMessageSegment.plot)
        case "map": wrap(kind, source, ChatMapSpec.parse(source), ChatMessageSegment.map)
        case "datatable": wrap(kind, source, ChatDataTableSpec.parse(source), ChatMessageSegment.dataTable)
        case "code-group": wrap(kind, source, ChatCodeGroupSpec.parse(source), ChatMessageSegment.codeGroup)
        case "kv": wrap(kind, source, ChatKVSpec.parse(source), ChatMessageSegment.kv)
        case "json-tree": wrap(kind, source, ChatJSONTreeSpec.parse(source, info: info), ChatMessageSegment.jsonTree)
        case "http": wrap(kind, source, ChatHTTPSpec.parse(source), ChatMessageSegment.http)
        case "tabs": wrap(kind, source, ChatTabsSpec.parse(source), ChatMessageSegment.tabs)
        case "details": wrap(kind, source, ChatDetailsSpec.parse(source, info: info), ChatMessageSegment.details)
        case "choices": ChatChoicesCard.parse(source).map(ChatMessageSegment.choices)
        case "gallery": ChatGallerySpec.parse(source).map(ChatMessageSegment.gallery)
        case "product": ChatProductSpec.parse(source).map(ChatMessageSegment.product)
        case "workflow-run": ChatWorkflowRunCard.parse(source).map(ChatMessageSegment.workflowRun)
        case "research-plan": ChatResearchPlanCard.parse(source).map(ChatMessageSegment.researchPlan)
        default: nil
        }
    }
}

/// Bounded cache for `ChatTranscriptLogic.parseMessage` keyed by message id, body, role flag, and
/// known persona names so SwiftUI transcript updates don't re-parse unchanged messages.
public final class ChatParsedMessageCache: @unchecked Sendable {
    private struct Key: Hashable {
        let messageId: String
        let bodyMd: String
        let extractSources: Bool
        let knownPersonaNames: [String]
        let suppressInlineMaps: Bool
    }

    private let lock = NSLock()
    private let maxEntries: Int
    private var entries: [Key: ParsedChatMessage] = [:]
    private var insertionOrder: [Key] = []

    public init(maxEntries: Int = 512) {
        self.maxEntries = max(1, maxEntries)
    }

    public func parsed(
        messageId: String,
        bodyMd: String,
        extractSources: Bool,
        knownPersonaNames: [String],
        suppressInlineMaps: Bool = false
    ) -> ParsedChatMessage {
        let key = Key(
            messageId: messageId,
            bodyMd: bodyMd,
            extractSources: extractSources,
            knownPersonaNames: knownPersonaNames,
            suppressInlineMaps: suppressInlineMaps
        )
        if let hit = lock.withLock({ entries[key] }) {
            return hit
        }
        let value = ChatTranscriptLogic.parseMessage(
            bodyMd,
            extractSources: extractSources,
            knownPersonaNames: knownPersonaNames,
            suppressInlineMaps: suppressInlineMaps
        )
        lock.withLock {
            if entries[key] == nil {
                if insertionOrder.count >= maxEntries {
                    let evicted = insertionOrder.removeFirst()
                    entries.removeValue(forKey: evicted)
                }
                insertionOrder.append(key)
                entries[key] = value
            }
        }
        return value
    }

    public func removeAll() {
        lock.withLock {
            entries.removeAll()
            insertionOrder.removeAll()
        }
    }

    public var count: Int {
        lock.withLock { entries.count }
    }
}

// MARK: - Transcript Load State & Tail Window

/// Whether `ChatTranscriptView` should show an error, a loading skeleton, or the scroll view.
public typealias ChatTranscriptLoadState = CsTranscriptLoadState

/// Tail-windowing and load-state rules for the native chat transcript.
/// Backed by the Rust core (`store/chat_stream/transcript.rs`).
public enum ChatTranscriptWindow {
    public static let initialLimit = 30
    public static let pageSize = 30
    public static let targetContextBefore = 5

    /// Holds the skeleton until the first payload arrives (even before `.task` flips `isFetching`
    /// to true), while allowing an already-loaded empty chat to render normally.
    public static func loadState(hasData: Bool, hasError: Bool, isEmpty: Bool) -> ChatTranscriptLoadState {
        csTranscriptLoadState(hasData: hasData, hasError: hasError, isEmpty: isEmpty)
    }

    /// Returns the effective visible count needed to show at least `visibleLimit` trailing messages
    /// plus `targetMessageId` (with `contextBefore` earlier messages) when jumping to an older turn.
    public static func effectiveLimit(
        messageIds: [String],
        visibleLimit: Int,
        targetMessageId: String? = nil,
        contextBefore: Int = targetContextBefore
    ) -> Int {
        Int(csTranscriptEffectiveLimit(
            messageIds: messageIds,
            visibleLimit: Int64(visibleLimit),
            targetMessageId: targetMessageId,
            contextBefore: Int64(contextBefore)
        ))
    }

    /// Index slice of `messages` currently rendered in the transcript `VStack`.
    public static func visibleRange(totalCount: Int, visibleLimit: Int) -> Range<Int> {
        let range = csTranscriptVisibleRange(totalCount: Int64(totalCount), visibleLimit: Int64(visibleLimit))
        return Int(range.start)..<Int(range.end)
    }

    /// Number of earlier messages omitted above `visibleRange`.
    public static func hiddenCount(totalCount: Int, visibleLimit: Int) -> Int {
        Int(csTranscriptHiddenCount(totalCount: Int64(totalCount), visibleLimit: Int64(visibleLimit)))
    }

    /// Expands `currentLimit` by `pageSize`, clamped to `totalCount`.
    public static func expandedLimit(
        currentLimit: Int,
        totalCount: Int,
        pageSize: Int = pageSize
    ) -> Int {
        Int(csTranscriptExpandedLimit(
            currentLimit: Int64(currentLimit),
            totalCount: Int64(totalCount),
            pageSize: Int64(pageSize)
        ))
    }

    /// Preserves the revealed top boundary when new messages append to an already-expanded window.
    public static func adjustedLimitForAppend(
        currentLimit: Int,
        previousCount: Int,
        newCount: Int
    ) -> Int {
        Int(csTranscriptAdjustedLimitForAppend(
            currentLimit: Int64(currentLimit),
            previousCount: Int64(previousCount),
            newCount: Int64(newCount)
        ))
    }

    /// Button title for revealing the next batch of hidden earlier messages.
    public static func earlierButtonLabel(hiddenCount: Int, pageSize: Int = pageSize) -> String {
        csTranscriptEarlierButtonLabel(hiddenCount: Int64(hiddenCount), pageSize: Int64(pageSize))
    }
}

// MARK: - Smart Scroll-Lock & Jump-to-Bottom Policy

/// Pure scroll-pinning rules for `ChatTranscriptView` so streaming turns and arriving replies
/// follow along when pinned at the bottom without yanking the person while reading earlier turns.
/// Backed by the Rust core (`store/chat_stream/transcript.rs`).
public enum ChatScrollLockLogic: Sendable {
    public static let bottomThreshold: Double = 72

    public static func distanceFromBottom(
        contentHeight: Double,
        containerHeight: Double,
        contentOffsetY: Double,
        contentInsetBottom: Double = 0
    ) -> Double {
        csScrollDistanceFromBottom(
            contentHeight: contentHeight,
            containerHeight: containerHeight,
            contentOffsetY: contentOffsetY,
            contentInsetBottom: contentInsetBottom
        )
    }

    public static func isNearBottom(
        distanceFromBottom: Double,
        threshold: Double = bottomThreshold
    ) -> Bool {
        csScrollIsNearBottom(distanceFromBottom: distanceFromBottom, threshold: threshold)
    }

    public static func shouldAutoScrollOnNewMessage(
        isNearBottom: Bool,
        isUserMessage: Bool,
        isActiveTab: Bool = true
    ) -> Bool {
        csScrollShouldAutoScrollOnNewMessage(
            isNearBottom: isNearBottom,
            isUserMessage: isUserMessage,
            isActiveTab: isActiveTab
        )
    }

    public static func shouldAutoScrollOnRunningStart(
        isNearBottom: Bool,
        lastMessageIsUser: Bool,
        isActiveTab: Bool = true
    ) -> Bool {
        csScrollShouldAutoScrollOnRunningStart(
            isNearBottom: isNearBottom,
            lastMessageIsUser: lastMessageIsUser,
            isActiveTab: isActiveTab
        )
    }

    public static func shouldAutoScrollWhileStreaming(
        isNearBottom: Bool,
        isActiveTab: Bool = true
    ) -> Bool {
        csScrollShouldAutoScrollWhileStreaming(isNearBottom: isNearBottom, isActiveTab: isActiveTab)
    }

    public static func jumpPillLabel(unreadReplies: Int, isRunning: Bool) -> String {
        csScrollJumpPillLabel(unreadReplies: Int64(unreadReplies), isRunning: isRunning)
    }
}

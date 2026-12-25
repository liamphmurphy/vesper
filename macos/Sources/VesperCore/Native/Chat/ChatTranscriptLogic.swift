import Foundation
import VesperClient

// MARK: - Context Markers

public typealias ChatStrippedContext = CsStrippedContext

extension CsStrippedContext {
    public init(typedBody: String) {
        self.init(typedBody: typedBody, knowledgeContextLines: [], customAppContextLines: [], mapsContextLines: [])
    }
}

// MARK: - Sources & Citations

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
    /// A ` ```ui ` composition. Shells lower it with `rbUiLower` when they draw it, since what
    /// shows depends on the person's control values and whether the reply is still streaming.
    case composed(source: String)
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
        let entityRefs = extractSources ? ccChatEntityRefExtract(markdown: parsed.bodyWithoutSources) : []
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

    /// The segment a composed layout's visual part draws as: `rbUiLower` turns a Chart, Timeline,
    /// Diagram, Map or Itinerary into the body of the fence the shell already renders.
    public static func visualSegment(fence: String, source: String) -> ChatMessageSegment? {
        parseSegments("```\(fence)\n\(source)\n```").first { segment in
            if case .markdown = segment { return false }
            return true
        }
    }

    // MARK: Multi-Persona @Mention Parsing

    // MARK: Rust Record Mapping

    private static func mapSource(_ raw: CsListedSource) -> ChatListedSource {
        ChatListedSource(title: raw.title, url: raw.url, number: raw.number.map(Int.init), ref: raw.refName)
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
                out.append(.embedded(kind, source: source, info: info, index: Int(index)))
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
                let cards = sources.compactMap { parseRbRecommend(source: $0) }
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

    static func spaceMoveNotice(_ card: RbSpaceMoveCard) -> String {
        let headline = card.newSpaceName.map { "**Suggested: create the \($0) space and move this chat there.**" }
            ?? "**Suggested: move this chat to a Space.**"
        let reason = card.reason.isEmpty ? "" : " \(card.reason)"
        return "\(headline)\(reason)\n\n_Open this chat on your Mac to move it._"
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
        case "choices": parseRbChoices(source: source).map(ChatMessageSegment.choices)
        case "gallery": parseRbGallery(source: source).map(ChatMessageSegment.gallery)
        case "product": parseRbProduct(source: source).map(ChatMessageSegment.product)
        case "workflow-run": parseRbWorkflowRun(source: source).map(ChatMessageSegment.workflowRun)
        case "research-plan": parseRbResearchPlan(source: source).map(ChatMessageSegment.researchPlan)
        case "ui": .composed(source: source)
        // The move card is desktop-only for now; say what was suggested instead of dropping it.
        case "space-move": parseRbSpaceMove(source: source).map { ChatMessageSegment.markdown(spaceMoveNotice($0)) }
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

// MARK: - Smart Scroll-Lock & Jump-to-Bottom Policy


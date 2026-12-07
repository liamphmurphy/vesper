import CoreGraphics
import Foundation
import VesperClient

// MARK: - Wiki Target

/// Explicit Obsidian-style display dimensions parsed from `![[img.png|400]]` or `![[img.png|400x300]]`.
public struct KnowledgeEmbedDimensions: Sendable, Equatable, Hashable {
    public let width: CGFloat
    public let height: CGFloat?

    public init(width: CGFloat, height: CGFloat? = nil) {
        self.width = width
        self.height = height
    }

    struct DTO: Codable {
        let width: Double
        let height: Double?

        init(_ d: KnowledgeEmbedDimensions) {
            self.width = Double(d.width)
            self.height = d.height.map(Double.init)
        }

        var model: KnowledgeEmbedDimensions {
            KnowledgeEmbedDimensions(width: CGFloat(width), height: height.map { CGFloat($0) })
        }
    }

    /// Parses an Obsidian dimension token (`"400"` or `"400x300"`), clamping values to sensible display bounds.
    public static func parse(_ raw: String) -> KnowledgeEmbedDimensions? {
        struct Req: Encodable { let raw: String }
        let json = knEditorCall(op: "syntax.parse_embed_dimensions", inputJson: RustBridge.encode(Req(raw: raw)))
        return RustBridge.decode(DTO?.self, from: json, fallback: nil)?.model
    }
}

/// Parsed target of a `[[link]]` or `![[embed]]` matching `web/lib/wikilinks.ts` and `web/lib/knowledge-editor.ts`.
public struct KnowledgeWikiTarget: Sendable, Equatable, Hashable {
    /// Whole token as written, e.g. `[[Folder/Note#Intro|Overview]]` or `![[diagram.png|400]]`.
    public let raw: String
    /// Inner text with escaped `\|` normalized to `|`, as sent to `/knowledge/resolve`.
    public let ref: String
    /// Page path or name before `#`, `^`, and `|`.
    public let target: String
    /// Heading section after `#` (when not a `^block` reference).
    public let heading: String?
    /// Block identifier after `^` or `#^` (without the leading `^`).
    public let blockID: String?
    /// Combined anchor (`heading` or `^blockID`), matching `web/lib/wikilinks.ts`.
    public let anchor: String?
    /// Optional display alias after `|`.
    public let alias: String?
    /// `true` for `![[embed]]`, `false` for `[[link]]`.
    public let isEmbed: Bool

    public init(
        raw: String,
        ref: String,
        target: String,
        heading: String? = nil,
        blockID: String? = nil,
        anchor: String? = nil,
        alias: String? = nil,
        isEmbed: Bool = false
    ) {
        self.raw = raw
        self.ref = ref
        self.target = target
        self.heading = heading
        self.blockID = blockID
        self.anchor = anchor
        self.alias = alias
        self.isEmbed = isEmbed
    }

    struct DTO: Codable {
        let raw: String
        let ref: String
        let target: String
        let heading: String?
        let block_id: String?
        let anchor: String?
        let alias: String?
        let is_embed: Bool

        init(_ t: KnowledgeWikiTarget) {
            self.raw = t.raw
            self.ref = t.ref
            self.target = t.target
            self.heading = t.heading
            self.block_id = t.blockID
            self.anchor = t.anchor
            self.alias = t.alias
            self.is_embed = t.isEmbed
        }

        var model: KnowledgeWikiTarget {
            KnowledgeWikiTarget(
                raw: raw,
                ref: ref,
                target: target,
                heading: heading,
                blockID: block_id,
                anchor: anchor,
                alias: alias,
                isEmbed: is_embed
            )
        }
    }

    /// Explicit width (and optional height) parsed from Obsidian-style embed sizing
    /// (`![[img.png|400]]`, `![[img.png|400x260]]`, or `![[img.png|Alt text|400]]`).
    public var embedDimensions: KnowledgeEmbedDimensions? {
        let json = knEditorCall(
            op: "syntax.wiki_target_embed_dimensions",
            inputJson: RustBridge.encode(DTO(self))
        )
        return RustBridge.decode(KnowledgeEmbedDimensions.DTO?.self, from: json, fallback: nil)?.model
    }

    /// Display text matching `defaultLabel` in `web/lib/wikilinks.ts`.
    public func displayLabel(resolvedTitle: String? = nil) -> String {
        struct Req: Encodable { let target: DTO; let resolved_title: String? }
        let json = knEditorCall(
            op: "syntax.wiki_target_display_label",
            inputJson: RustBridge.encode(Req(target: DTO(self), resolved_title: resolvedTitle))
        )
        return RustBridge.decode(String.self, from: json, fallback: target)
    }
}

// MARK: - Syntax Token & Live-Preview State

/// Kind of live-preview syntax token scanned from a Knowledge markdown document.
public enum KnowledgeSyntaxKind: Sendable, Equatable, Hashable {
    case wikiLink(KnowledgeWikiTarget)
    case embed(KnowledgeWikiTarget)
    case tag(String)
    case blockID(String)
    case heading(level: Int)
    case bold
    case italic
    case boldItalic
    case inlineCode
    case strikethrough
    case fencedCodeBlock(language: String?)
    case blockquote(depth: Int)
    case listItem(ordered: Bool, checked: Bool?)
    case frontmatter
}

/// A scanned markdown syntax token with UTF-16 ranges for live-preview rendering.
public struct KnowledgeSyntaxToken: Sendable, Equatable, Hashable {
    public let kind: KnowledgeSyntaxKind
    /// Full UTF-16 range including syntax delimiters.
    public let range: NSRange
    /// UTF-16 range of the inner visible content.
    public let contentRange: NSRange
    /// UTF-16 ranges of syntax delimiters that hide when the caret/selection is outside `range`.
    public let syntaxRanges: [NSRange]

    public init(kind: KnowledgeSyntaxKind, range: NSRange, contentRange: NSRange, syntaxRanges: [NSRange]) {
        self.kind = kind
        self.range = range
        self.contentRange = contentRange
        self.syntaxRanges = syntaxRanges
    }
}

/// Result of evaluating live-preview reveal/hide rules for a selection.
public struct KnowledgeLivePreviewState: Sendable, Equatable {
    public let tokens: [KnowledgeSyntaxToken]
    public let revealedTokenIndices: Set<Int>
    public let hiddenRanges: [NSRange]
    public let revealedRanges: [NSRange]

    public init(
        tokens: [KnowledgeSyntaxToken],
        revealedTokenIndices: Set<Int>,
        hiddenRanges: [NSRange],
        revealedRanges: [NSRange]
    ) {
        self.tokens = tokens
        self.revealedTokenIndices = revealedTokenIndices
        self.hiddenRanges = hiddenRanges
        self.revealedRanges = revealedRanges
    }

    public func isRevealed(tokenAt index: Int) -> Bool {
        revealedTokenIndices.contains(index)
    }
}

/// A single resolved `![[...]]` embed occurrence anchored to its UTF-16 token and enclosing line ranges.
public struct KnowledgeInlineEmbedPlacement: Sendable, Equatable, Hashable, Identifiable {
    public let id: String
    /// 0-based index of this resolved embed occurrence in document order.
    public let occurrenceIndex: Int
    /// UTF-16 range of the `![[...]]` token.
    public let tokenRange: NSRange
    /// UTF-16 range of the enclosing line excluding its trailing line ending.
    public let lineContentRange: NSRange
    /// UTF-16 range of the enclosing line including its trailing line ending (`\n` or `\r\n`).
    public let lineRange: NSRange
    /// `true` when the line contains only resolved embed token(s) and optional whitespace.
    public let isStandaloneLine: Bool
    /// Parsed wiki target of the `![[...]]` token.
    public let target: KnowledgeWikiTarget
    /// Server-resolved embed metadata.
    public let embed: KnowledgeEmbed

    public init(
        id: String,
        occurrenceIndex: Int,
        tokenRange: NSRange,
        lineContentRange: NSRange,
        lineRange: NSRange,
        isStandaloneLine: Bool,
        target: KnowledgeWikiTarget,
        embed: KnowledgeEmbed
    ) {
        self.id = id
        self.occurrenceIndex = occurrenceIndex
        self.tokenRange = tokenRange
        self.lineContentRange = lineContentRange
        self.lineRange = lineRange
        self.isStandaloneLine = isStandaloneLine
        self.target = target
        self.embed = embed
    }
}

/// All resolved inline embeds belonging to a single markdown line/paragraph, in document order.
public struct KnowledgeInlineEmbedParagraph: Sendable, Equatable, Hashable, Identifiable {
    /// Stable key independent of character offsets above this paragraph so typing above does not remount views.
    public let id: String
    /// 0-based index among paragraphs containing resolved embeds.
    public let groupIndex: Int
    /// UTF-16 range of the enclosing line excluding its trailing line ending.
    public let lineContentRange: NSRange
    /// UTF-16 range of the enclosing line including its trailing line ending (`\n` or `\r\n`).
    public let lineRange: NSRange
    /// `true` when the line contains only resolved embed token(s) and optional whitespace.
    public let isStandaloneLine: Bool
    /// Ordered resolved embeds appearing on this line.
    public let placements: [KnowledgeInlineEmbedPlacement]

    /// Image-only groups hug their fitted image width so clicking beside an image focuses the text view;
    /// PDF and note cards expand to the full text container width.
    public var fillsContainerWidth: Bool {
        placements.contains { !$0.embed.isImageEmbed }
    }

    public init(
        id: String,
        groupIndex: Int,
        lineContentRange: NSRange,
        lineRange: NSRange,
        isStandaloneLine: Bool,
        placements: [KnowledgeInlineEmbedPlacement]
    ) {
        self.id = id
        self.groupIndex = groupIndex
        self.lineContentRange = lineContentRange
        self.lineRange = lineRange
        self.isStandaloneLine = isStandaloneLine
        self.placements = placements
    }
}

// MARK: - Scanner & Live-Preview Engine

/// Rust-backed scanner for Knowledge live-preview markdown syntax (`domains/knowledge/editor/syntax.rs`).
public enum KnowledgeMarkdownSyntax: Sendable {
    // MARK: Rust DTOs

    private struct RangeDTO: Codable {
        let location: Int
        let length: Int

        init(_ r: NSRange) {
            self.location = max(0, r.location)
            self.length = max(0, r.length)
        }

        var nsRange: NSRange { NSRange(location: location, length: length) }
    }

    private struct SyntaxKindDTO: Codable {
        let type: String
        let target: KnowledgeWikiTarget.DTO?
        let name: String?
        let id: String?
        let level: Int?
        let language: String?
        let depth: Int?
        let ordered: Bool?
        let checked: Bool?

        init(_ kind: KnowledgeSyntaxKind) {
            switch kind {
            case .wikiLink(let t):
                self.type = "wikiLink"; self.target = .init(t); self.name = nil; self.id = nil; self.level = nil; self.language = nil; self.depth = nil; self.ordered = nil; self.checked = nil
            case .embed(let t):
                self.type = "embed"; self.target = .init(t); self.name = nil; self.id = nil; self.level = nil; self.language = nil; self.depth = nil; self.ordered = nil; self.checked = nil
            case .tag(let n):
                self.type = "tag"; self.target = nil; self.name = n; self.id = nil; self.level = nil; self.language = nil; self.depth = nil; self.ordered = nil; self.checked = nil
            case .blockID(let i):
                self.type = "blockId"; self.target = nil; self.name = nil; self.id = i; self.level = nil; self.language = nil; self.depth = nil; self.ordered = nil; self.checked = nil
            case .heading(let l):
                self.type = "heading"; self.target = nil; self.name = nil; self.id = nil; self.level = l; self.language = nil; self.depth = nil; self.ordered = nil; self.checked = nil
            case .bold:
                self.type = "bold"; self.target = nil; self.name = nil; self.id = nil; self.level = nil; self.language = nil; self.depth = nil; self.ordered = nil; self.checked = nil
            case .italic:
                self.type = "italic"; self.target = nil; self.name = nil; self.id = nil; self.level = nil; self.language = nil; self.depth = nil; self.ordered = nil; self.checked = nil
            case .boldItalic:
                self.type = "boldItalic"; self.target = nil; self.name = nil; self.id = nil; self.level = nil; self.language = nil; self.depth = nil; self.ordered = nil; self.checked = nil
            case .inlineCode:
                self.type = "inlineCode"; self.target = nil; self.name = nil; self.id = nil; self.level = nil; self.language = nil; self.depth = nil; self.ordered = nil; self.checked = nil
            case .strikethrough:
                self.type = "strikethrough"; self.target = nil; self.name = nil; self.id = nil; self.level = nil; self.language = nil; self.depth = nil; self.ordered = nil; self.checked = nil
            case .fencedCodeBlock(let lang):
                self.type = "fencedCodeBlock"; self.target = nil; self.name = nil; self.id = nil; self.level = nil; self.language = lang; self.depth = nil; self.ordered = nil; self.checked = nil
            case .blockquote(let d):
                self.type = "blockquote"; self.target = nil; self.name = nil; self.id = nil; self.level = nil; self.language = nil; self.depth = d; self.ordered = nil; self.checked = nil
            case .listItem(let o, let c):
                self.type = "listItem"; self.target = nil; self.name = nil; self.id = nil; self.level = nil; self.language = nil; self.depth = nil; self.ordered = o; self.checked = c
            case .frontmatter:
                self.type = "frontmatter"; self.target = nil; self.name = nil; self.id = nil; self.level = nil; self.language = nil; self.depth = nil; self.ordered = nil; self.checked = nil
            }
        }

        var model: KnowledgeSyntaxKind? {
            switch type {
            case "wikiLink": return target.map { .wikiLink($0.model) }
            case "embed": return target.map { .embed($0.model) }
            case "tag": return .tag(name ?? "")
            case "blockId": return .blockID(id ?? "")
            case "heading": return .heading(level: level ?? 1)
            case "bold": return .bold
            case "italic": return .italic
            case "boldItalic": return .boldItalic
            case "inlineCode": return .inlineCode
            case "strikethrough": return .strikethrough
            case "fencedCodeBlock": return .fencedCodeBlock(language: language)
            case "blockquote": return .blockquote(depth: depth ?? 1)
            case "listItem": return .listItem(ordered: ordered ?? false, checked: checked)
            case "frontmatter": return .frontmatter
            default: return nil
            }
        }
    }

    private struct TokenDTO: Codable {
        let kind: SyntaxKindDTO
        let range: RangeDTO
        let content_range: RangeDTO
        let syntax_ranges: [RangeDTO]

        init(_ t: KnowledgeSyntaxToken) {
            self.kind = SyntaxKindDTO(t.kind)
            self.range = RangeDTO(t.range)
            self.content_range = RangeDTO(t.contentRange)
            self.syntax_ranges = t.syntaxRanges.map(RangeDTO.init)
        }

        var model: KnowledgeSyntaxToken? {
            guard let k = kind.model else { return nil }
            return KnowledgeSyntaxToken(
                kind: k,
                range: range.nsRange,
                contentRange: content_range.nsRange,
                syntaxRanges: syntax_ranges.map(\.nsRange)
            )
        }
    }

    private struct LivePreviewDTO: Decodable {
        let tokens: [TokenDTO]
        let revealed_token_indices: [Int]
        let hidden_ranges: [RangeDTO]
        let revealed_ranges: [RangeDTO]

        var model: KnowledgeLivePreviewState {
            KnowledgeLivePreviewState(
                tokens: tokens.compactMap(\.model),
                revealedTokenIndices: Set(revealed_token_indices),
                hiddenRanges: hidden_ranges.map(\.nsRange),
                revealedRanges: revealed_ranges.map(\.nsRange)
            )
        }
    }

    private struct EmbedDescriptorDTO: Encodable {
        let ref: String
        let available: Bool
        let has_inline_preview: Bool
        let is_image_embed: Bool

        init(_ e: KnowledgeEmbed) {
            self.ref = e.ref
            self.available = e.available
            self.has_inline_preview = e.hasInlinePreview
            self.is_image_embed = e.isImageEmbed
        }
    }

    private struct PlacementResultDTO: Decodable {
        let id: String
        let occurrence_index: Int
        let token_range: RangeDTO
        let line_content_range: RangeDTO
        let line_range: RangeDTO
        let is_standalone_line: Bool
        let target: KnowledgeWikiTarget.DTO
        let embed_index: Int
    }

    private struct ParagraphResultDTO: Decodable {
        let id: String
        let group_index: Int
        let line_content_range: RangeDTO
        let line_range: RangeDTO
        let is_standalone_line: Bool
        let placements: [PlacementResultDTO]
    }

    private struct EmbedRemovalDTO: Decodable {
        let replacement_range: RangeDTO
        let replacement: String
        let caret_utf16: Int
        let resulting_text: String
    }

    private struct MinimalDeltaDTO: Decodable {
        let old_range: RangeDTO
        let new_range: RangeDTO
    }

    private struct Size2DDTO: Decodable {
        let width: Double
        let height: Double
    }

    // MARK: Wiki Target Parsing

    /// Parses a raw `[[...]]` or `![[...]]` string into a structured `KnowledgeWikiTarget`.
    public static func parseWikiTarget(raw: String) -> KnowledgeWikiTarget? {
        struct Req: Encodable { let raw: String }
        let json = knEditorCall(op: "syntax.parse_wiki_target", inputJson: RustBridge.encode(Req(raw: raw)))
        return RustBridge.decode(KnowledgeWikiTarget.DTO?.self, from: json, fallback: nil)?.model
    }

    // MARK: Document Scanning

    /// Scans `markdown` for live-preview tokens, skipping syntax inside frontmatter, fenced code blocks, and inline code.
    public static func scan(_ markdown: String) -> [KnowledgeSyntaxToken] {
        struct Req: Encodable { let markdown: String }
        let json = knEditorCall(op: "syntax.scan", inputJson: RustBridge.encode(Req(markdown: markdown)))
        let dtos = RustBridge.decode([TokenDTO].self, from: json, fallback: [])
        return dtos.compactMap(\.model)
    }

    /// Scans only ATX heading tokens in `markdown`, skipping frontmatter and fenced code blocks
    /// without running any inline markdown regexes.
    public static func scanHeadings(_ markdown: String) -> [KnowledgeSyntaxToken] {
        struct Req: Encodable { let markdown: String }
        let json = knEditorCall(op: "syntax.scan_headings", inputJson: RustBridge.encode(Req(markdown: markdown)))
        let dtos = RustBridge.decode([TokenDTO].self, from: json, fallback: [])
        return dtos.compactMap(\.model)
    }

    // MARK: Live-Preview Reveal / Hide

    /// Returns `true` when `selection` touches or intersects `tokenRange` (`selection.from <= to && selection.to >= from`).
    public static func intersects(tokenRange: NSRange, selection: NSRange) -> Bool {
        struct Req: Encodable { let token_range: RangeDTO; let selection: RangeDTO }
        let json = knEditorCall(
            op: "syntax.intersects",
            inputJson: RustBridge.encode(Req(token_range: RangeDTO(tokenRange), selection: RangeDTO(selection)))
        )
        return RustBridge.decode(Bool.self, from: json, fallback: false)
    }

    /// Computes which syntax delimiter ranges should be hidden vs. revealed for `selection`
    /// (and any active `⌘F` match, so matches inside hidden link paths remain visible).
    public static func livePreview(
        in markdown: String,
        selection: NSRange?,
        isFocused: Bool = true,
        activeFindMatch: NSRange? = nil
    ) -> KnowledgeLivePreviewState {
        struct Req: Encodable {
            let markdown: String
            let selection: RangeDTO?
            let is_focused: Bool
            let active_find_match: RangeDTO?
        }
        let json = knEditorCall(
            op: "syntax.live_preview",
            inputJson: RustBridge.encode(Req(
                markdown: markdown,
                selection: selection.map(RangeDTO.init),
                is_focused: isFocused,
                active_find_match: activeFindMatch.map(RangeDTO.init)
            ))
        )
        if let dto = RustBridge.decode(LivePreviewDTO.self, from: json) {
            return dto.model
        }
        return KnowledgeLivePreviewState(tokens: [], revealedTokenIndices: [], hiddenRanges: [], revealedRanges: [])
    }

    /// Computes which syntax delimiter ranges should be hidden vs. revealed for `selection`
    /// using pre-scanned `tokens`, avoiding a redundant full-document scan on selection-only updates.
    public static func livePreview(
        tokens: [KnowledgeSyntaxToken],
        selection: NSRange?,
        isFocused: Bool = true,
        activeFindMatch: NSRange? = nil
    ) -> KnowledgeLivePreviewState {
        struct Req: Encodable {
            let tokens: [TokenDTO]
            let selection: RangeDTO?
            let is_focused: Bool
            let active_find_match: RangeDTO?
        }
        let json = knEditorCall(
            op: "syntax.live_preview_tokens",
            inputJson: RustBridge.encode(Req(
                tokens: tokens.map(TokenDTO.init),
                selection: selection.map(RangeDTO.init),
                is_focused: isFocused,
                active_find_match: activeFindMatch.map(RangeDTO.init)
            ))
        )
        if let dto = RustBridge.decode(LivePreviewDTO.self, from: json) {
            return dto.model
        }
        return KnowledgeLivePreviewState(tokens: tokens, revealedTokenIndices: [], hiddenRanges: [], revealedRanges: [])
    }

    // MARK: ⌘-Click Hit Testing

    /// Hit-tests `utf16Offset` for a `[[link]]` or `![[embed]]` token (for `⌘`-click navigation).
    public static func hitTestLink(
        at utf16Offset: Int,
        in markdown: String,
        tokens: [KnowledgeSyntaxToken]? = nil
    ) -> KnowledgeWikiTarget? {
        guard utf16Offset >= 0 else { return nil }
        struct Req: Encodable {
            let utf16_offset: Int
            let markdown: String
            let tokens: [TokenDTO]?
        }
        let json = knEditorCall(
            op: "syntax.hit_test_link",
            inputJson: RustBridge.encode(Req(
                utf16_offset: utf16Offset,
                markdown: markdown,
                tokens: tokens?.map(TokenDTO.init)
            ))
        )
        return RustBridge.decode(KnowledgeWikiTarget.DTO?.self, from: json, fallback: nil)?.model
    }

    /// Rewrites an embed token's Obsidian width specifier (`![[target|400]]`), preserving any
    /// non-dimension caption alias (`![[target|Caption|400]]`). Passing `width: nil` removes
    /// any existing dimension suffix to restore default sizing.
    public static func updatingEmbedWidth(in rawToken: String, width: Int?) -> String {
        struct Req: Encodable { let raw_token: String; let width: Int? }
        let json = knEditorCall(
            op: "syntax.updating_embed_width",
            inputJson: RustBridge.encode(Req(raw_token: rawToken, width: width))
        )
        return RustBridge.decode(String.self, from: json, fallback: rawToken)
    }

    // MARK: Inline Embed Resolution

    /// Resolves `![[...]]` embeds referenced in `markdown` against the server-resolved `embeds`
    /// list, preserving document order and deduplicating by `embed.ref`.
    public static func resolveInlineEmbeds(
        in markdown: String,
        embeds: [KnowledgeEmbed]
    ) -> [KnowledgeEmbed] {
        guard !embeds.isEmpty else { return [] }
        struct Req: Encodable {
            let markdown: String
            let embeds: [EmbedDescriptorDTO]
        }
        let json = knEditorCall(
            op: "syntax.resolve_inline_embeds",
            inputJson: RustBridge.encode(Req(markdown: markdown, embeds: embeds.map(EmbedDescriptorDTO.init)))
        )
        let indices = RustBridge.decode([Int].self, from: json, fallback: [])
        return indices.compactMap { $0 >= 0 && $0 < embeds.count ? embeds[$0] : nil }
    }

    /// Resolves every renderable `![[...]]` embed occurrence in `markdown` in document order,
    /// preserving duplicate occurrences and anchoring each to its exact token and line UTF-16 ranges.
    public static func resolveInlineEmbedPlacements(
        in markdown: String,
        embeds: [KnowledgeEmbed],
        tokens: [KnowledgeSyntaxToken]? = nil
    ) -> [KnowledgeInlineEmbedPlacement] {
        groupInlineEmbedsByParagraph(in: markdown, embeds: embeds, tokens: tokens)
            .flatMap(\.placements)
    }

    /// Groups renderable `![[...]]` embed occurrences by their enclosing markdown line/paragraph
    /// in strict document order.
    public static func groupInlineEmbedsByParagraph(
        in markdown: String,
        embeds: [KnowledgeEmbed],
        tokens: [KnowledgeSyntaxToken]? = nil
    ) -> [KnowledgeInlineEmbedParagraph] {
        guard !embeds.isEmpty else { return [] }
        struct Req: Encodable {
            let markdown: String
            let embeds: [EmbedDescriptorDTO]
            let tokens: [TokenDTO]?
        }
        let json = knEditorCall(
            op: "syntax.group_inline_embeds_by_paragraph",
            inputJson: RustBridge.encode(Req(
                markdown: markdown,
                embeds: embeds.map(EmbedDescriptorDTO.init),
                tokens: tokens?.map(TokenDTO.init)
            ))
        )
        let dtos = RustBridge.decode([ParagraphResultDTO].self, from: json, fallback: [])
        return dtos.map { groupDTO in
            let placements: [KnowledgeInlineEmbedPlacement] = groupDTO.placements.compactMap { p in
                guard p.embed_index >= 0, p.embed_index < embeds.count else { return nil }
                return KnowledgeInlineEmbedPlacement(
                    id: p.id,
                    occurrenceIndex: p.occurrence_index,
                    tokenRange: p.token_range.nsRange,
                    lineContentRange: p.line_content_range.nsRange,
                    lineRange: p.line_range.nsRange,
                    isStandaloneLine: p.is_standalone_line,
                    target: p.target.model,
                    embed: embeds[p.embed_index]
                )
            }
            return KnowledgeInlineEmbedParagraph(
                id: groupDTO.id,
                groupIndex: groupDTO.group_index,
                lineContentRange: groupDTO.line_content_range.nsRange,
                lineRange: groupDTO.line_range.nsRange,
                isStandaloneLine: groupDTO.is_standalone_line,
                placements: placements
            )
        }
    }

    /// Returns `true` when the raw `![[...]]` source of `placement` should be shown instead of hidden
    /// (for example because the focused caret/selection or active `⌘F` match intersects it).
    public static func shouldRevealEmbedSource(
        for placement: KnowledgeInlineEmbedPlacement,
        selection: NSRange?,
        isFocused: Bool,
        activeFindMatch: NSRange? = nil
    ) -> Bool {
        struct Req: Encodable {
            let is_standalone_line: Bool
            let line_content_range: RangeDTO
            let token_range: RangeDTO
            let selection: RangeDTO?
            let is_focused: Bool
            let active_find_match: RangeDTO?
        }
        let json = knEditorCall(
            op: "syntax.should_reveal_embed_source",
            inputJson: RustBridge.encode(Req(
                is_standalone_line: placement.isStandaloneLine,
                line_content_range: RangeDTO(placement.lineContentRange),
                token_range: RangeDTO(placement.tokenRange),
                selection: selection.map(RangeDTO.init),
                is_focused: isFocused,
                active_find_match: activeFindMatch.map(RangeDTO.init)
            ))
        )
        return RustBridge.decode(Bool.self, from: json, fallback: false)
    }

    /// Surgical UTF-16 edit removing a single inline embed placement from markdown prose.
    public struct EmbedRemovalEdit: Sendable, Equatable {
        public let replacementRange: NSRange
        public let replacement: String
        public let caretUTF16: Int
        public let resultingText: String

        public init(
            replacementRange: NSRange,
            replacement: String,
            caretUTF16: Int,
            resultingText: String
        ) {
            self.replacementRange = replacementRange
            self.replacement = replacement
            self.caretUTF16 = caretUTF16
            self.resultingText = resultingText
        }
    }

    /// Computes a surgical edit that removes `placement` from `markdown`.
    public static func removingEmbed(
        _ placement: KnowledgeInlineEmbedPlacement,
        in markdown: String
    ) -> EmbedRemovalEdit? {
        guard placement.tokenRange.location >= 0, placement.tokenRange.length > 0,
              placement.lineContentRange.location >= 0, placement.lineRange.location >= 0 else {
            return nil
        }
        struct Req: Encodable {
            let token_range: RangeDTO
            let line_content_range: RangeDTO
            let line_range: RangeDTO
            let markdown: String
        }
        let json = knEditorCall(
            op: "syntax.removing_embed",
            inputJson: RustBridge.encode(Req(
                token_range: RangeDTO(placement.tokenRange),
                line_content_range: RangeDTO(placement.lineContentRange),
                line_range: RangeDTO(placement.lineRange),
                markdown: markdown
            ))
        )
        guard let dto = RustBridge.decode(EmbedRemovalDTO?.self, from: json, fallback: nil) else {
            return nil
        }
        return EmbedRemovalEdit(
            replacementRange: dto.replacement_range.nsRange,
            replacement: dto.replacement,
            caretUTF16: dto.caret_utf16,
            resultingText: dto.resulting_text
        )
    }

    /// Computes the aspect-fitted display size for an inline image.
    public static func fittedInlineImageSize(
        naturalSize: CGSize,
        maxWidth: CGFloat,
        maxHeight: CGFloat,
        explicitDimensions: KnowledgeEmbedDimensions? = nil,
        containerMaxWidth: CGFloat? = nil
    ) -> CGSize {
        struct Req: Encodable {
            let natural_width: Double
            let natural_height: Double
            let max_width: Double
            let max_height: Double
            let explicit_dimensions: KnowledgeEmbedDimensions.DTO?
            let container_max_width: Double?
        }
        let json = knEditorCall(
            op: "syntax.fitted_inline_image_size",
            inputJson: RustBridge.encode(Req(
                natural_width: Double(naturalSize.width),
                natural_height: Double(naturalSize.height),
                max_width: Double(maxWidth),
                max_height: Double(maxHeight),
                explicit_dimensions: explicitDimensions.map(KnowledgeEmbedDimensions.DTO.init),
                container_max_width: containerMaxWidth.map(Double.init)
            ))
        )
        if let dto = RustBridge.decode(Size2DDTO.self, from: json) {
            return CGSize(width: CGFloat(dto.width), height: CGFloat(dto.height))
        }
        return CGSize(width: min(max(1, maxWidth), 160), height: min(max(1, maxHeight), 120))
    }

    // MARK: Code-Exclusion & Incremental Diff Helpers

    /// Minimal UTF-16 replacement ranges transforming `oldText` into `newText`, or `nil` when equal.
    public static func minimalEditDelta(
        from oldText: String,
        to newText: String
    ) -> (oldRange: NSRange, newRange: NSRange)? {
        struct Req: Encodable { let old_text: String; let new_text: String }
        let json = knEditorCall(
            op: "syntax.minimal_edit_delta",
            inputJson: RustBridge.encode(Req(old_text: oldText, new_text: newText))
        )
        guard let dto = RustBridge.decode(MinimalDeltaDTO?.self, from: json, fallback: nil) else {
            return nil
        }
        return (oldRange: dto.old_range.nsRange, newRange: dto.new_range.nsRange)
    }

    /// Expands `range` to the full UTF-16 line span(s) covering it (including trailing newline if present).
    public static func lineSpan(covering range: NSRange, in text: String) -> NSRange {
        struct Req: Encodable { let range: RangeDTO; let text: String }
        let json = knEditorCall(
            op: "syntax.line_span",
            inputJson: RustBridge.encode(Req(range: RangeDTO(range), text: text))
        )
        return RustBridge.decode(RangeDTO.self, from: json)?.nsRange ?? NSRange(location: 0, length: 0)
    }

    /// Returns `true` if `utf16Offset` falls strictly inside a YAML frontmatter block or fenced code block.
    static func isInsideFencedCodeOrFrontmatter(utf16Offset: Int, in markdown: String) -> Bool {
        guard utf16Offset >= 0 else { return false }
        struct Req: Encodable { let utf16_offset: Int; let markdown: String; let include_inline_code: Bool }
        let json = knEditorCall(
            op: "syntax.is_inside_code_region",
            inputJson: RustBridge.encode(Req(utf16_offset: utf16Offset, markdown: markdown, include_inline_code: false))
        )
        return RustBridge.decode(Bool.self, from: json, fallback: false)
    }

    /// Returns `true` if `utf16Offset` falls inside a fenced code block, frontmatter, or inline code span.
    static func isInsideCodeOrFrontmatter(utf16Offset: Int, in markdown: String) -> Bool {
        guard utf16Offset >= 0 else { return false }
        struct Req: Encodable { let utf16_offset: Int; let markdown: String; let include_inline_code: Bool }
        let json = knEditorCall(
            op: "syntax.is_inside_code_region",
            inputJson: RustBridge.encode(Req(utf16_offset: utf16Offset, markdown: markdown, include_inline_code: true))
        )
        return RustBridge.decode(Bool.self, from: json, fallback: false)
    }
}

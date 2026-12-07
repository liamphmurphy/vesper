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

    var keDimensions: KeEmbedDimensions {
        KeEmbedDimensions(width: Double(width), height: height.map(Double.init))
    }

    init(_ ke: KeEmbedDimensions) {
        self.width = CGFloat(ke.width)
        self.height = ke.height.map { CGFloat($0) }
    }

    /// Parses an Obsidian dimension token (`"400"` or `"400x300"`), clamping values to sensible display bounds.
    public static func parse(_ raw: String) -> KnowledgeEmbedDimensions? {
        keSyntaxParseEmbedDimensions(raw: raw).map(KnowledgeEmbedDimensions.init)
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

    var keTarget: KeWikiTarget {
        KeWikiTarget(
            raw: raw,
            ref: ref,
            target: target,
            heading: heading,
            blockId: blockID,
            anchor: anchor,
            alias: alias,
            isEmbed: isEmbed
        )
    }

    init(_ ke: KeWikiTarget) {
        self.init(
            raw: ke.raw,
            ref: ke.ref,
            target: ke.target,
            heading: ke.heading,
            blockID: ke.blockId,
            anchor: ke.anchor,
            alias: ke.alias,
            isEmbed: ke.isEmbed
        )
    }

    /// Explicit width (and optional height) parsed from Obsidian-style embed sizing
    /// (`![[img.png|400]]`, `![[img.png|400x260]]`, or `![[img.png|Alt text|400]]`).
    public var embedDimensions: KnowledgeEmbedDimensions? {
        keSyntaxWikiTargetEmbedDimensions(target: keTarget).map(KnowledgeEmbedDimensions.init)
    }

    /// Display text matching `defaultLabel` in `web/lib/wikilinks.ts`.
    public func displayLabel(resolvedTitle: String? = nil) -> String {
        keSyntaxWikiTargetDisplayLabel(target: keTarget, resolvedTitle: resolvedTitle)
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

    var keKind: KeSyntaxKind {
        switch self {
        case .wikiLink(let t): .wikiLink(target: t.keTarget)
        case .embed(let t): .embed(target: t.keTarget)
        case .tag(let n): .tag(name: n)
        case .blockID(let i): .blockId(id: i)
        case .heading(let l): .heading(level: Int64(l))
        case .bold: .bold
        case .italic: .italic
        case .boldItalic: .boldItalic
        case .inlineCode: .inlineCode
        case .strikethrough: .strikethrough
        case .fencedCodeBlock(let lang): .fencedCodeBlock(language: lang)
        case .blockquote(let d): .blockquote(depth: Int64(d))
        case .listItem(let o, let c): .listItem(ordered: o, checked: c)
        case .frontmatter: .frontmatter
        }
    }

    init(_ ke: KeSyntaxKind) {
        switch ke {
        case .wikiLink(let t): self = .wikiLink(KnowledgeWikiTarget(t))
        case .embed(let t): self = .embed(KnowledgeWikiTarget(t))
        case .tag(let n): self = .tag(n)
        case .blockId(let i): self = .blockID(i)
        case .heading(let l): self = .heading(level: Int(l))
        case .bold: self = .bold
        case .italic: self = .italic
        case .boldItalic: self = .boldItalic
        case .inlineCode: self = .inlineCode
        case .strikethrough: self = .strikethrough
        case .fencedCodeBlock(let lang): self = .fencedCodeBlock(language: lang)
        case .blockquote(let d): self = .blockquote(depth: Int(d))
        case .listItem(let o, let c): self = .listItem(ordered: o, checked: c)
        case .frontmatter: self = .frontmatter
        }
    }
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

    var keToken: KeSyntaxToken {
        KeSyntaxToken(
            kind: kind.keKind,
            range: KnowledgeMarkdownSyntax.toKeRange(range),
            contentRange: KnowledgeMarkdownSyntax.toKeRange(contentRange),
            syntaxRanges: syntaxRanges.map(KnowledgeMarkdownSyntax.toKeRange)
        )
    }

    init(_ ke: KeSyntaxToken) {
        self.init(
            kind: KnowledgeSyntaxKind(ke.kind),
            range: KnowledgeMarkdownSyntax.fromKeRange(ke.range),
            contentRange: KnowledgeMarkdownSyntax.fromKeRange(ke.contentRange),
            syntaxRanges: ke.syntaxRanges.map(KnowledgeMarkdownSyntax.fromKeRange)
        )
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

    init(_ ke: KeLivePreviewState) {
        self.init(
            tokens: ke.tokens.map(KnowledgeSyntaxToken.init),
            revealedTokenIndices: Set(ke.revealedTokenIndices.map(Int.init)),
            hiddenRanges: ke.hiddenRanges.map(KnowledgeMarkdownSyntax.fromKeRange),
            revealedRanges: ke.revealedRanges.map(KnowledgeMarkdownSyntax.fromKeRange)
        )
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
    static func toKeRange(_ r: NSRange) -> KeUtf16Range {
        KeUtf16Range(location: Int64(max(0, r.location)), length: Int64(max(0, r.length)))
    }

    static func fromKeRange(_ r: KeUtf16Range) -> NSRange {
        NSRange(location: Int(r.location), length: Int(r.length))
    }

    private static func toKeEmbedDescriptor(_ e: KnowledgeEmbed) -> KeEmbedDescriptor {
        KeEmbedDescriptor(
            ref: e.ref,
            available: e.available,
            hasInlinePreview: e.hasInlinePreview,
            isImageEmbed: e.isImageEmbed
        )
    }

    // MARK: Wiki Target Parsing

    /// Parses a raw `[[...]]` or `![[...]]` string into a structured `KnowledgeWikiTarget`.
    public static func parseWikiTarget(raw: String) -> KnowledgeWikiTarget? {
        keSyntaxParseWikiTarget(raw: raw).map(KnowledgeWikiTarget.init)
    }

    // MARK: Document Scanning

    /// Scans `markdown` for live-preview tokens, skipping syntax inside frontmatter, fenced code blocks, and inline code.
    public static func scan(_ markdown: String) -> [KnowledgeSyntaxToken] {
        keSyntaxScan(markdown: markdown).map(KnowledgeSyntaxToken.init)
    }

    /// Scans only ATX heading tokens in `markdown`, skipping frontmatter and fenced code blocks
    /// without running any inline markdown regexes.
    public static func scanHeadings(_ markdown: String) -> [KnowledgeSyntaxToken] {
        keSyntaxScanHeadings(markdown: markdown).map(KnowledgeSyntaxToken.init)
    }

    // MARK: Live-Preview Reveal / Hide

    /// Returns `true` when `selection` touches or intersects `tokenRange` (`selection.from <= to && selection.to >= from`).
    public static func intersects(tokenRange: NSRange, selection: NSRange) -> Bool {
        keSyntaxIntersects(tokenRange: toKeRange(tokenRange), selection: toKeRange(selection))
    }

    /// Computes which syntax delimiter ranges should be hidden vs. revealed for `selection`
    /// (and any active `⌘F` match, so matches inside hidden link paths remain visible).
    public static func livePreview(
        in markdown: String,
        selection: NSRange?,
        isFocused: Bool = true,
        activeFindMatch: NSRange? = nil
    ) -> KnowledgeLivePreviewState {
        KnowledgeLivePreviewState(keSyntaxLivePreview(
            markdown: markdown,
            selection: selection.map(toKeRange),
            isFocused: isFocused,
            activeFindMatch: activeFindMatch.map(toKeRange)
        ))
    }

    /// Computes which syntax delimiter ranges should be hidden vs. revealed for `selection`
    /// using pre-scanned `tokens`, avoiding a redundant full-document scan on selection-only updates.
    public static func livePreview(
        tokens: [KnowledgeSyntaxToken],
        selection: NSRange?,
        isFocused: Bool = true,
        activeFindMatch: NSRange? = nil
    ) -> KnowledgeLivePreviewState {
        KnowledgeLivePreviewState(keSyntaxLivePreviewTokens(
            tokens: tokens.map(\.keToken),
            selection: selection.map(toKeRange),
            isFocused: isFocused,
            activeFindMatch: activeFindMatch.map(toKeRange)
        ))
    }

    // MARK: ⌘-Click Hit Testing

    /// Hit-tests `utf16Offset` for a `[[link]]` or `![[embed]]` token (for `⌘`-click navigation).
    public static func hitTestLink(
        at utf16Offset: Int,
        in markdown: String,
        tokens: [KnowledgeSyntaxToken]? = nil
    ) -> KnowledgeWikiTarget? {
        guard utf16Offset >= 0 else { return nil }
        return keSyntaxHitTestLink(
            utf16Offset: Int64(utf16Offset),
            markdown: markdown,
            tokens: tokens?.map(\.keToken)
        ).map(KnowledgeWikiTarget.init)
    }

    /// Rewrites an embed token's Obsidian width specifier (`![[target|400]]`), preserving any
    /// non-dimension caption alias (`![[target|Caption|400]]`). Passing `width: nil` removes
    /// any existing dimension suffix to restore default sizing.
    public static func updatingEmbedWidth(in rawToken: String, width: Int?) -> String {
        keSyntaxUpdatingEmbedWidth(rawToken: rawToken, width: width.map(Int64.init))
    }

    // MARK: Inline Embed Resolution

    /// Resolves `![[...]]` embeds referenced in `markdown` against the server-resolved `embeds`
    /// list, preserving document order and deduplicating by `embed.ref`.
    public static func resolveInlineEmbeds(
        in markdown: String,
        embeds: [KnowledgeEmbed]
    ) -> [KnowledgeEmbed] {
        guard !embeds.isEmpty else { return [] }
        return keSyntaxResolveInlineEmbeds(
            markdown: markdown,
            embeds: embeds.map(toKeEmbedDescriptor)
        ).compactMap { idx in
            let i = Int(idx)
            return i >= 0 && i < embeds.count ? embeds[i] : nil
        }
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
        return keSyntaxGroupInlineEmbedsByParagraph(
            markdown: markdown,
            embeds: embeds.map(toKeEmbedDescriptor),
            tokens: tokens?.map(\.keToken)
        ).map { group in
            let placements: [KnowledgeInlineEmbedPlacement] = group.placements.compactMap { p in
                let idx = Int(p.embedIndex)
                guard idx >= 0, idx < embeds.count else { return nil }
                return KnowledgeInlineEmbedPlacement(
                    id: p.id,
                    occurrenceIndex: Int(p.occurrenceIndex),
                    tokenRange: fromKeRange(p.tokenRange),
                    lineContentRange: fromKeRange(p.lineContentRange),
                    lineRange: fromKeRange(p.lineRange),
                    isStandaloneLine: p.isStandaloneLine,
                    target: KnowledgeWikiTarget(p.target),
                    embed: embeds[idx]
                )
            }
            return KnowledgeInlineEmbedParagraph(
                id: group.id,
                groupIndex: Int(group.groupIndex),
                lineContentRange: fromKeRange(group.lineContentRange),
                lineRange: fromKeRange(group.lineRange),
                isStandaloneLine: group.isStandaloneLine,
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
        keSyntaxShouldRevealEmbedSource(
            isStandaloneLine: placement.isStandaloneLine,
            lineContentRange: toKeRange(placement.lineContentRange),
            tokenRange: toKeRange(placement.tokenRange),
            selection: selection.map(toKeRange),
            isFocused: isFocused,
            activeFindMatch: activeFindMatch.map(toKeRange)
        )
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
        return keSyntaxRemovingEmbed(
            tokenRange: toKeRange(placement.tokenRange),
            lineContentRange: toKeRange(placement.lineContentRange),
            lineRange: toKeRange(placement.lineRange),
            markdown: markdown
        ).map { e in
            EmbedRemovalEdit(
                replacementRange: fromKeRange(e.replacementRange),
                replacement: e.replacement,
                caretUTF16: Int(e.caretUtf16),
                resultingText: e.resultingText
            )
        }
    }

    /// Computes the aspect-fitted display size for an inline image.
    public static func fittedInlineImageSize(
        naturalSize: CGSize,
        maxWidth: CGFloat,
        maxHeight: CGFloat,
        explicitDimensions: KnowledgeEmbedDimensions? = nil,
        containerMaxWidth: CGFloat? = nil
    ) -> CGSize {
        let s = keSyntaxFittedInlineImageSize(
            naturalWidth: Double(naturalSize.width),
            naturalHeight: Double(naturalSize.height),
            maxWidth: Double(maxWidth),
            maxHeight: Double(maxHeight),
            explicitDimensions: explicitDimensions?.keDimensions,
            containerMaxWidth: containerMaxWidth.map(Double.init)
        )
        return CGSize(width: CGFloat(s.width), height: CGFloat(s.height))
    }

    // MARK: Code-Exclusion & Incremental Diff Helpers

    /// Minimal UTF-16 replacement ranges transforming `oldText` into `newText`, or `nil` when equal.
    public static func minimalEditDelta(
        from oldText: String,
        to newText: String
    ) -> (oldRange: NSRange, newRange: NSRange)? {
        keSyntaxMinimalEditDelta(oldText: oldText, newText: newText)
            .map { (oldRange: fromKeRange($0.oldRange), newRange: fromKeRange($0.newRange)) }
    }

    /// Expands `range` to the full UTF-16 line span(s) covering it (including trailing newline if present).
    public static func lineSpan(covering range: NSRange, in text: String) -> NSRange {
        fromKeRange(keSyntaxLineSpan(range: toKeRange(range), text: text))
    }

    /// Returns `true` if `utf16Offset` falls strictly inside a YAML frontmatter block or fenced code block.
    static func isInsideFencedCodeOrFrontmatter(utf16Offset: Int, in markdown: String) -> Bool {
        guard utf16Offset >= 0 else { return false }
        return keSyntaxIsInsideCodeRegion(utf16Offset: Int64(utf16Offset), markdown: markdown, includeInlineCode: false)
    }

    /// Returns `true` if `utf16Offset` falls inside a fenced code block, frontmatter, or inline code span.
    static func isInsideCodeOrFrontmatter(utf16Offset: Int, in markdown: String) -> Bool {
        guard utf16Offset >= 0 else { return false }
        return keSyntaxIsInsideCodeRegion(utf16Offset: Int64(utf16Offset), markdown: markdown, includeInlineCode: true)
    }
}

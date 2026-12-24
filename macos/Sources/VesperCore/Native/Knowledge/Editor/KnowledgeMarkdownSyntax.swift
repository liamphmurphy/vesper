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

    init(_ ke: KeEmbedDimensions) {
        self.width = CGFloat(ke.width)
        self.height = ke.height.map { CGFloat($0) }
    }

    /// Parses an Obsidian dimension token (`"400"` or `"400x300"`), clamping values to sensible display bounds.
    public static func parse(_ raw: String) -> KnowledgeEmbedDimensions? {
        keSyntaxParseEmbedDimensions(raw: raw).map(KnowledgeEmbedDimensions.init)
    }
}

/// Parsed target of a `[[link]]` or `![[embed]]`.
extension KnowledgeWikiTarget {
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

    // MARK: Document Scanning

    /// Scans `markdown` for live-preview tokens, skipping syntax inside frontmatter, fenced code blocks, and inline code.
    public static func scan(_ markdown: String) -> [KnowledgeSyntaxToken] {
        keSyntaxScan(markdown: markdown).map(KnowledgeSyntaxToken.init)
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

    // MARK: Inline Embed Resolution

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
}

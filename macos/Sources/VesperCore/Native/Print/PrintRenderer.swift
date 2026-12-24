#if os(macOS)
import AppKit

/// A TextKit 1 text view holding a printout: as tall as its text at a fixed width, with the
/// document's title in each page's header and "Page n of m" in its footer. The preview shows the
/// same view, so what's on screen is what prints.
@MainActor
public final class PrintTextView: NSTextView {
    public let documentTitle: String

    public init(text: NSAttributedString, title: String, width: CGFloat) {
        documentTitle = title
        let storage = NSTextStorage(attributedString: text)
        let layout = NSLayoutManager()
        storage.addLayoutManager(layout)
        let container = NSTextContainer(size: CGSize(width: width, height: .greatestFiniteMagnitude))
        container.lineFragmentPadding = 0
        layout.addTextContainer(container)
        super.init(frame: CGRect(x: 0, y: 0, width: width, height: 1), textContainer: container)
        isEditable = false
        isSelectable = true
        isRichText = true
        drawsBackground = true
        backgroundColor = .white
        textContainerInset = .zero
        isVerticallyResizable = true
        isHorizontallyResizable = false
        minSize = CGSize(width: width, height: 0)
        maxSize = CGSize(width: width, height: .greatestFiniteMagnitude)
        layout.ensureLayout(for: container)
        sizeToFit()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    /// The running title top left and "Page n of m" bottom centre, inside the page's margins
    /// (AppKit's own header and footer sit at the paper's edge and add the date).
    public override func drawPageBorder(with borderSize: NSSize) {
        super.drawPageBorder(with: borderSize)
        guard let op = NSPrintOperation.current else { return }
        let info = op.printInfo
        let width = borderSize.width - info.leftMargin - info.rightMargin
        let pages = op.pageRange.length
        let footer = pages > 0 ? "Page \(op.currentPage) of \(pages)" : "Page \(op.currentPage)"
        // The page border's coordinates are this (flipped) view's: y grows down from the top edge.
        let lineHeight: CGFloat = 12
        NSAttributedString(string: documentTitle, attributes: Self.marginAttributes(alignment: .left))
            .draw(in: CGRect(x: info.leftMargin, y: info.topMargin / 2 - lineHeight / 2, width: width, height: lineHeight))
        NSAttributedString(string: footer, attributes: Self.marginAttributes(alignment: .center))
            .draw(in: CGRect(x: info.leftMargin, y: borderSize.height - info.bottomMargin / 2 - lineHeight / 2, width: width, height: lineHeight))
    }

    private static func marginAttributes(alignment: NSTextAlignment) -> [NSAttributedString.Key: Any] {
        let style = NSMutableParagraphStyle()
        style.alignment = alignment
        style.lineBreakMode = .byTruncatingTail
        return [.font: NSFont.systemFont(ofSize: 8), .foregroundColor: PrintStyleSheet.hex("#71717a"), .paragraphStyle: style]
    }
}

// MARK: - Style sheet

/// The HTML printout's `@media print` palette and each paper style's type, in points.
struct PrintStyleSheet {
    enum Family { case sans, serif }

    let style: KnowledgePrintStyle
    let family: Family
    /// Body text size and CSS line-height.
    let size: CGFloat
    let lineHeight: CGFloat
    let titleSize: CGFloat
    /// Space between the header, query and body; between body segments; between prose blocks.
    let sectionGap: CGFloat
    let segmentGap: CGFloat
    let proseGap: CGFloat

    let ink: NSColor
    let ink2: NSColor
    let muted: NSColor
    let border: NSColor
    let surface: NSColor
    let subtle: NSColor
    let accent: NSColor

    init(_ style: KnowledgePrintStyle) {
        self.style = style
        let px: (CGFloat) -> CGFloat = { $0 * 0.75 }
        let editorial = style == .editorial
        family = editorial ? .serif : .sans
        switch style {
        case .clean: (size, lineHeight, titleSize) = (px(15), 1.68, px(28))
        case .editorial: (size, lineHeight, titleSize) = (px(16), 1.78, px(31))
        case .compact: (size, lineHeight, titleSize) = (px(13), 1.48, px(22))
        case .technical: (size, lineHeight, titleSize) = (px(14), 1.58, px(28))
        }
        let compact = style == .compact
        sectionGap = px(compact ? 12 : 20)
        segmentGap = px(compact ? 8 : 14)
        proseGap = px(compact ? 8 : 10)
        ink = Self.hex(editorial ? "#1c1917" : "#18181b")
        ink2 = Self.hex(editorial ? "#292524" : "#27272a")
        muted = Self.hex(editorial ? "#57534e" : "#52525b")
        border = Self.hex(editorial ? "#d6d3d1" : "#d4d4d8")
        surface = Self.hex(editorial ? "#f5f5f4" : "#f4f4f5")
        subtle = Self.hex("#fafafa")
        accent = Self.hex(editorial ? "#9a3412" : style == .technical ? "#0f766e" : "#2563eb")
    }

    static func px(_ v: CGFloat) -> CGFloat { v * 0.75 }

    static func hex(_ hex: String) -> NSColor {
        guard let c = RGBA(hex: hex) else { return .black }
        return NSColor(srgbRed: c.red, green: c.green, blue: c.blue, alpha: c.alpha)
    }

    func font(size: CGFloat, weight: NSFont.Weight = .regular, italic: Bool = false, mono: Bool = false, family: Family? = nil) -> NSFont {
        var font = mono
            ? NSFont.monospacedSystemFont(ofSize: size, weight: weight)
            : NSFont.systemFont(ofSize: size, weight: weight)
        if !mono, (family ?? self.family) == .serif,
           let serif = font.fontDescriptor.withDesign(.serif).flatMap({ NSFont(descriptor: $0, size: size) }) {
            font = serif
        }
        if italic, let slanted = NSFont(descriptor: font.fontDescriptor.withSymbolicTraits(.italic), size: size) {
            font = slanted
        }
        return font
    }

    /// Extra space between lines for a CSS line-height (a font's natural line is about 1.2em).
    func lineSpacing(size: CGFloat, lineHeight: CGFloat) -> CGFloat { max(0, size * (lineHeight - 1.2)) }
}

#endif

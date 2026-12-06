import AppKit
import SwiftUI
import VesperCore

/// Native Markdown table card: renders GFM tables inside a horizontally scrollable
/// `MarkdownTableLayout` with clamped per-column width bounds so wide tables never collide or crush
/// when the inspector narrows the reading column.
struct MarkdownTableCard: View {
    @Environment(\.vesperTheme) private var theme

    let table: MarkdownTable
    let textStyle: ThemeTokens.TextStyle
    let linkStates: [String: MarkdownLinkState]
    let onLink: (MarkdownLinkTarget, Bool) -> Void

    var body: some View {
        let p = theme.palette
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)
        let columnCount = max(table.header.count, table.rows.map(\.count).max() ?? 0)
        if columnCount > 0 {
            ScrollView(.horizontal, showsIndicators: true) {
                MarkdownTableLayout(columnCount: columnCount) {
                    ForEach(0..<columnCount, id: \.self) { col in
                        let cell = col < table.header.count ? table.header[col] : []
                        Text(inlineAttributed(cell, isHeader: true))
                            .font(.system(size: cellFontSize, weight: .semibold))
                            .foregroundStyle(p.text)
                            .multilineTextAlignment(textAlignment(for: col))
                            .fixedSize(horizontal: false, vertical: true)
                            .tableCell(alignment: Alignment(horizontal: horizontalAlignment(for: col), vertical: .center))
                            .background(sunken)
                            .overlay(alignment: .bottom) { Rectangle().fill(p.border).frame(height: 1) }
                    }

                    ForEach(Array(table.rows.enumerated()), id: \.offset) { rIdx, row in
                        ForEach(0..<columnCount, id: \.self) { col in
                            let cell = col < row.count ? row[col] : []
                            Text(inlineAttributed(cell, isHeader: false))
                                .font(.system(size: cellFontSize))
                                .foregroundStyle(p.text)
                                .multilineTextAlignment(textAlignment(for: col))
                                .fixedSize(horizontal: false, vertical: true)
                                .textSelection(.enabled)
                                .tableCell(alignment: Alignment(horizontal: horizontalAlignment(for: col), vertical: .top))
                                .overlay(alignment: .bottom) {
                                    if rIdx + 1 < table.rows.count {
                                        Rectangle().fill(p.rowBorder).frame(height: 1)
                                    }
                                }
                        }
                    }
                }
                .frame(minWidth: 1, maxWidth: .infinity, alignment: .leading)
            }
            .clipShape(RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border, lineWidth: 1))
            .environment(\.openURL, OpenURLAction { url in
                guard let target = MarkdownLinkTarget(url: url) else { return .systemAction }
                let newTab = NSApp.currentEvent?.modifierFlags.contains(.command) == true
                onLink(target, newTab)
                return .handled
            })
        }
    }

    private var cellFontSize: CGFloat {
        theme.contentPointSize(textStyle) * 0.92
    }

    private func horizontalAlignment(for col: Int) -> HorizontalAlignment {
        guard col < table.alignments.count else { return .leading }
        switch table.alignments[col] {
        case .center?: return .center
        case .right?: return .trailing
        default: return .leading
        }
    }

    private func textAlignment(for col: Int) -> TextAlignment {
        guard col < table.alignments.count else { return .leading }
        switch table.alignments[col] {
        case .center?: return .center
        case .right?: return .trailing
        default: return .leading
        }
    }

    private func inlineAttributed(_ inlines: [MarkdownInline], isHeader: Bool) -> AttributedString {
        var out = AttributedString()
        for item in inlines {
            out.append(renderInline(item, isHeader: isHeader))
        }
        return out
    }

    private func renderInline(_ inline: MarkdownInline, isHeader: Bool) -> AttributedString {
        let p = theme.palette
        switch inline {
        case .text(let s):
            return AttributedString(s.replacingOccurrences(of: "\n", with: " "))
        case .emphasis(let children):
            var s = inlineAttributed(children, isHeader: isHeader)
            s.font = .system(size: cellFontSize, weight: isHeader ? .semibold : .regular).italic()
            return s
        case .strong(let children):
            var s = inlineAttributed(children, isHeader: isHeader)
            s.font = .system(size: cellFontSize, weight: .bold)
            return s
        case .strikethrough(let children):
            var s = inlineAttributed(children, isHeader: isHeader)
            s.strikethroughStyle = .single
            return s
        case .code(let code):
            var s = AttributedString(" \(code) ")
            s.font = .system(size: theme.contentPointSize(.mono), design: .monospaced)
            s.backgroundColor = theme.swiftUIColor("surface-raised", fallback: p.surface)
            return s
        case .math(let tex):
            var s = AttributedString(tex)
            s.font = .system(size: cellFontSize * 0.95, design: .monospaced)
            return s
        case .html(let html):
            return AttributedString(html)
        case .lineBreak:
            return AttributedString("\n")
        case .footnoteReference(let n):
            var s = AttributedString("[\(n)]")
            s.foregroundColor = p.accent
            return s
        case .image(_, let alt, _):
            var s = AttributedString(alt.isEmpty ? "[image]" : alt)
            s.foregroundColor = p.tertiaryText
            return s
        case .link(let url, _, let children):
            if url.hasPrefix(MarkdownSource.citeScheme), let n = Int(url.dropFirst(MarkdownSource.citeScheme.count)) {
                var s = AttributedString("\u{202F}\(n)\u{202F}")
                s.font = .system(size: theme.contentPointSize(.micro) + 1, weight: .semibold, design: .monospaced)
                s.foregroundColor = p.accent
                s.backgroundColor = theme.swiftUIColor("accent-soft", fallback: p.selected)
                if let parsed = URL(string: url) { s.link = parsed }
                return s
            }
            if url.hasPrefix(MarkdownSource.wikiLinkScheme) {
                let ref = String(url.dropFirst(MarkdownSource.wikiLinkScheme.count)).removingPercentEncoding ?? ""
                var s = inlineAttributed(children, isHeader: isHeader)
                switch linkStates[ref] {
                case .resolved(let href, _)?:
                    s.foregroundColor = p.accent
                    if let parsed = URL(string: href) { s.link = parsed }
                case .unresolved?:
                    s.foregroundColor = p.tertiaryText
                    s.underlineStyle = .single
                    if let parsed = URL(string: url) { s.link = parsed }
                case nil:
                    s.foregroundColor = p.accent
                }
                return s
            }
            var s = inlineAttributed(children, isHeader: isHeader)
            s.foregroundColor = p.accent
            if let parsed = URL(string: url) { s.link = parsed }
            return s
        }
    }
}

private extension View {
    /// A table cell's padding, filling the column width and row height `MarkdownTableLayout`
    /// gives it so its background and row border span the whole cell.
    func tableCell(alignment: Alignment) -> some View {
        padding(.horizontal, 12)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: alignment)
    }
}

/// Lays out a table's cells, given row by row, `columnCount` to a row. Each column is as wide as
/// its widest cell's one-line text, within `columnWidthRange`; each row is as tall as its tallest
/// cell wrapped to that width.
///
/// SwiftUI's `Grid` can't do this in a horizontal `ScrollView`: it sizes rows from each cell's
/// unconstrained one-line height, then places the cells at their capped column width, where long
/// text wraps onto more lines and spills over the rows below.
struct MarkdownTableLayout: Layout {
    let columnCount: Int
    /// Column bounds, cell padding included.
    var columnWidthRange: ClosedRange<CGFloat> = 88...344

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let (widths, heights) = measure(subviews)
        return CGSize(width: widths.reduce(0, +), height: heights.reduce(0, +))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let (widths, heights) = measure(subviews)
        var y = bounds.minY
        for (row, height) in heights.enumerated() {
            var x = bounds.minX
            for (col, width) in widths.enumerated() {
                let index = row * columnCount + col
                guard index < subviews.count else { return }
                subviews[index].place(
                    at: CGPoint(x: x, y: y),
                    anchor: .topLeading,
                    proposal: ProposedViewSize(width: width, height: height)
                )
                x += width
            }
            y += height
        }
    }

    private func measure(_ subviews: Subviews) -> (widths: [CGFloat], heights: [CGFloat]) {
        guard columnCount > 0 else { return ([], []) }
        let rowCount = (subviews.count + columnCount - 1) / columnCount
        var widths = Array(repeating: columnWidthRange.lowerBound, count: columnCount)
        for (index, subview) in subviews.enumerated() {
            let ideal = subview.sizeThatFits(.unspecified).width
            let col = index % columnCount
            widths[col] = min(max(widths[col], ideal), columnWidthRange.upperBound)
        }
        var heights = Array(repeating: CGFloat(0), count: rowCount)
        for (index, subview) in subviews.enumerated() {
            let size = subview.sizeThatFits(ProposedViewSize(width: widths[index % columnCount], height: nil))
            heights[index / columnCount] = max(heights[index / columnCount], size.height)
        }
        return (widths, heights)
    }
}

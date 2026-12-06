import AppKit
import SwiftUI
import VesperCore

/// A GFM table in chat and other markdown: a card with a toolbar (Copy, CSV, Open in Sheets) and
/// a pinned first column, or, when the columns can't fit the reading width, one card per row with
/// each column's name above its value. A cell that opens with ✅, ⚠️ or ❌ shows a status pill.
struct MarkdownTableCard: View {
    enum Presentation { case table, cards }

    @Environment(\.vesperTheme) private var theme

    let table: MarkdownTable
    let textStyle: ThemeTokens.TextStyle
    let linkStates: [String: MarkdownLinkState]
    let onLink: (MarkdownLinkTarget, Bool) -> Void
    /// Opens the table as a new workbook in Sheets; nil hides the button.
    var onOpenInSheets: ((MarkdownTable) -> Void)?
    /// Switches the table into inline grid editing (used by Knowledge and Docs); nil hides Edit.
    var onEdit: (() -> Void)?
    /// Opens inline grid editing focused on a specific cell when double-clicked (nil in read-only hosts).
    var onDoubleClickCell: ((TableCellCoordinate) -> Void)?
    /// Number of `⌘F` matches inside this table while rendered as a card (0 hides the badge).
    var findMatchCount: Int
    /// Highlights the card border when the active `⌘F` match is inside this table.
    var hasActiveFindMatch: Bool

    /// The person's pick from the toolbar; nil shows the table when it fits and cards otherwise.
    @State private var chosen: Presentation?
    @State private var copied: CopyFormat?
    /// How far the table has scrolled sideways, so the first column can stay in view.
    @State private var scrollOffset: CGFloat = 0

    private enum CopyFormat { case markdown, csv }
    private static let scrollSpace = "markdown-table-scroll"

    init(
        table: MarkdownTable,
        textStyle: ThemeTokens.TextStyle,
        linkStates: [String: MarkdownLinkState],
        onLink: @escaping (MarkdownLinkTarget, Bool) -> Void,
        onOpenInSheets: ((MarkdownTable) -> Void)? = nil,
        onEdit: (() -> Void)? = nil,
        onDoubleClickCell: ((TableCellCoordinate) -> Void)? = nil,
        findMatchCount: Int = 0,
        hasActiveFindMatch: Bool = false,
        presentation: Presentation? = nil
    ) {
        self.table = table
        self.textStyle = textStyle
        self.linkStates = linkStates
        self.onLink = onLink
        self.onOpenInSheets = onOpenInSheets
        self.onEdit = onEdit
        self.onDoubleClickCell = onDoubleClickCell
        self.findMatchCount = findMatchCount
        self.hasActiveFindMatch = hasActiveFindMatch
        _chosen = State(initialValue: presentation)
    }

    var body: some View {
        if columnCount > 0 {
            Group {
                switch chosen {
                case .table?:
                    ViewThatFits(in: .horizontal) {
                        tableCard(scrolls: false)
                        tableCard(scrolls: true)
                    }
                case .cards?:
                    rowCards
                case nil:
                    ViewThatFits(in: .horizontal) {
                        tableCard(scrolls: false)
                        rowCards
                    }
                }
            }
            .environment(\.openURL, OpenURLAction { url in
                guard let target = MarkdownLinkTarget(url: url) else { return .systemAction }
                let newTab = NSApp.currentEvent?.modifierFlags.contains(.command) == true
                onLink(target, newTab)
                return .handled
            })
        }
    }

    private var columnCount: Int { MarkdownTableExport.columnCount(table) }

    // MARK: Table

    private func tableCard(scrolls: Bool) -> some View {
        let p = theme.palette
        return Group {
            if scrolls {
                ScrollView(.horizontal, showsIndicators: true) {
                    grid(unboundedWidth: .natural)
                        .background(GeometryReader { proxy in
                            Color.clear.preference(
                                key: MarkdownTableScrollOffsetKey.self,
                                value: -proxy.frame(in: .named(Self.scrollSpace)).minX
                            )
                        })
                }
                .coordinateSpace(name: Self.scrollSpace)
                .onPreferenceChange(MarkdownTableScrollOffsetKey.self) { scrollOffset = max(0, $0) }
            } else {
                grid(unboundedWidth: .minimum)
                    .onAppear { scrollOffset = 0 }
            }
        }
        // The toolbar overlays reserved space so its width never decides whether the table fits.
        .padding(.top, Self.toolbarHeight)
        .overlay(alignment: .top) {
            toolbar(current: .table)
                .padding(.horizontal, 12)
                .frame(height: Self.toolbarHeight)
                .overlay(alignment: .bottom) { Rectangle().fill(p.border).frame(height: 1) }
        }
        .background(p.surface)
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(hasActiveFindMatch ? p.accent : p.border, lineWidth: hasActiveFindMatch ? 2 : 1)
        )
    }

    private func grid(unboundedWidth: MarkdownTableLayout.UnboundedWidth) -> some View {
        let pin = scrollOffset
        return MarkdownTableLayout(columnCount: columnCount, unboundedWidth: unboundedWidth) {
            // Later subviews draw on top: the pinned first column goes last so it covers the
            // cells scrolling under it.
            ForEach(Array(cellOrder.enumerated()), id: \.offset) { _, position in
                cellView(row: position.row, col: position.col)
                    .offset(x: position.col == 0 ? pin : 0)
                    .layoutValue(key: MarkdownTableCellPosition.self, value: position)
            }
        }
    }

    /// Header first, then body rows; within each, the pinned first column last.
    private var cellOrder: [MarkdownTableCellPosition] {
        (0...table.rows.count).flatMap { row in
            (1..<max(columnCount, 1)).map { MarkdownTableCellPosition(row: row, col: $0) }
                + [MarkdownTableCellPosition(row: row, col: 0)]
        }
    }

    @ViewBuilder
    private func cellView(row: Int, col: Int) -> some View {
        let p = theme.palette
        let isHeader = row == 0
        let cells = isHeader ? table.header : table.rows[row - 1]
        let cell = col < cells.count ? cells[col] : []
        let split = isHeader ? nil : MarkdownTableCellStatus.split(cell)
        let align = horizontalAlignment(for: col)
        VStack(alignment: align, spacing: 5) {
            if let split { statusPill(split.status) }
            if !(split?.rest ?? cell).isEmpty || split == nil {
                Text(inlineAttributed(split?.rest ?? cell, isHeader: isHeader))
                    .font(.system(size: cellFontSize, weight: isHeader || col == 0 ? .semibold : .regular))
                    .foregroundStyle(p.text)
                    .multilineTextAlignment(textAlignment(for: col))
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
        }
        .tableCell(alignment: Alignment(horizontal: align, vertical: isHeader ? .center : .top))
        .background(cellBackground(row: row, col: col))
        .overlay(alignment: .bottom) {
            if isHeader {
                Rectangle().fill(p.accent.opacity(0.7)).frame(height: 1.5)
            } else if row < table.rows.count {
                Rectangle().fill(p.rowBorder).frame(height: 1)
            }
        }
        .overlay(alignment: .trailing) {
            if col == 0 { Rectangle().fill(p.border).frame(width: 1) }
        }
        .contentShape(Rectangle())
        .modifier(TableCellDoubleClickModifier(coord: TableCellCoordinate(row: row, column: col), onDoubleClick: onDoubleClickCell))
    }

    /// Opaque, so the pinned column hides what scrolls beneath it.
    private func cellBackground(row: Int, col: Int) -> some View {
        let p = theme.palette
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)
        return ZStack {
            p.surface
            if row == 0 {
                sunken
            } else if col == 0 {
                sunken.opacity(0.55)
            }
            if row > 0, row.isMultiple(of: 2) { p.text.opacity(0.045) }
        }
    }

    // MARK: Cards

    private var rowCards: some View {
        VStack(alignment: .leading, spacing: 8) {
            toolbar(current: .cards)
            ForEach(Array(table.rows.enumerated()), id: \.offset) { rowIndex, row in
                rowCard(row, rowIndex: rowIndex)
            }
        }
    }

    private func rowCard(_ row: [[MarkdownInline]], rowIndex: Int) -> some View {
        let p = theme.palette
        let title = row.first ?? []
        let titleSplit = MarkdownTableCellStatus.split(title)
        let fields = Array(1..<max(columnCount, 1))
        let statuses = row.compactMap { MarkdownTableCellStatus.split($0)?.status }
        return VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(inlineAttributed(titleSplit?.rest ?? title, isHeader: true))
                    .font(.system(size: cellFontSize + 1, weight: .semibold))
                    .foregroundStyle(p.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
                if let titleSplit { statusPill(titleSplit.status) }
            }
            .padding(.horizontal, 16)
            .padding(.top, 12)
            .padding(.bottom, fields.isEmpty ? 12 : 10)

            if !fields.isEmpty {
                Rectangle().fill(p.rowBorder).frame(height: 1).padding(.horizontal, 16)
                VStack(alignment: .leading, spacing: 12) {
                    ForEach(Array(stride(from: 0, to: fields.count, by: 2)), id: \.self) { start in
                        HStack(alignment: .top, spacing: 16) {
                            field(col: fields[start], in: row)
                            if start + 1 < fields.count {
                                field(col: fields[start + 1], in: row)
                            } else if fields.count > 1 {
                                Color.clear.frame(maxWidth: .infinity, maxHeight: 0)
                            }
                        }
                    }
                }
                .padding(.horizontal, 16)
                .padding(.top, 10)
                .padding(.bottom, 14)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(p.surface)
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(hasActiveFindMatch ? p.accent : p.border, lineWidth: hasActiveFindMatch ? 2 : 1)
        )
        .overlay(alignment: .leading) {
            // The row's worst status, at a glance.
            if let worst = statuses.max() {
                RoundedRectangle(cornerRadius: 1.5)
                    .fill(statusColor(worst))
                    .frame(width: 3)
                    .padding(.vertical, 10)
            }
        }
        .modifier(TableCellDoubleClickModifier(coord: TableCellCoordinate(row: rowIndex + 1, column: 0), onDoubleClick: onDoubleClickCell))
    }

    private func field(col: Int, in row: [[MarkdownInline]]) -> some View {
        let p = theme.palette
        let cell = col < row.count ? row[col] : []
        let split = MarkdownTableCellStatus.split(cell)
        let label = col < table.header.count ? MarkdownTableExport.plainText(table.header[col]) : ""
        return VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Text(label.uppercased())
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .tracking(0.6)
                    .foregroundStyle(p.tertiaryText)
                if let split {
                    Circle().fill(statusColor(split.status)).frame(width: 7, height: 7)
                        .help(split.status.label)
                }
            }
            let body = split?.rest ?? cell
            Text(body.isEmpty ? AttributedString("\u{2014}") : inlineAttributed(body, isHeader: false))
                .font(.system(size: cellFontSize))
                .foregroundStyle(body.isEmpty ? p.tertiaryText : p.text)
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: Toolbar

    private static let toolbarHeight: CGFloat = 32

    private func toolbar(current: Presentation) -> some View {
        let p = theme.palette
        let rows = table.rows.count
        return HStack(spacing: 6) {
            Text("\(rows) \(rows == 1 ? "row" : "rows") \u{00B7} \(columnCount) \(columnCount == 1 ? "column" : "columns")")
                .font(.system(size: theme.pointSize(.micro)))
                .foregroundStyle(p.tertiaryText)
                .lineLimit(1)
                .layoutPriority(-1)
            if findMatchCount > 0 {
                Text(findMatchCount == 1 ? "1 match" : "\(findMatchCount) matches")
                    .font(.system(size: max(10, theme.pointSize(.micro)), weight: .semibold))
                    .monospacedDigit()
                    .foregroundStyle(hasActiveFindMatch ? p.accent : p.secondaryText)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 1)
                    .background(
                        hasActiveFindMatch ? p.accent.opacity(0.14) : p.surface,
                        in: Capsule()
                    )
                    .overlay(Capsule().stroke(hasActiveFindMatch ? p.accent.opacity(0.4) : p.border))
                    .fixedSize()
            }
            Spacer(minLength: 8)
            if let onEdit {
                Button(action: onEdit) {
                    Label("Edit", systemImage: "pencil")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .foregroundStyle(p.accent)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(theme.swiftUIColor("accent-soft", fallback: p.selected).opacity(0.7), in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.accent.opacity(0.35), lineWidth: 1))
                }
                .buttonStyle(.plain)
                .help("Edit table cells (or double-click any cell)")
                .fixedSize()
            }
            toolbarButton(copied == .markdown ? "Copied" : "Copy", systemImage: "doc.on.doc", help: "Copy as Markdown") {
                copy(MarkdownTableExport.markdown(table), as: .markdown)
            }
            toolbarButton(copied == .csv ? "Copied" : "CSV", systemImage: "tablecells", help: "Copy as CSV") {
                copy(MarkdownTableExport.csv(table), as: .csv)
            }
            if let onOpenInSheets {
                toolbarButton("Open in Sheets", systemImage: "arrow.up.right.square", help: "Make a new workbook from this table") {
                    onOpenInSheets(table)
                }
            }
            Picker("Show as", selection: Binding(get: { current }, set: { chosen = $0 })) {
                Image(systemName: "tablecells").help("Table").tag(Presentation.table)
                Image(systemName: "rectangle.grid.1x2").help("Cards").tag(Presentation.cards)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .controlSize(.small)
            .fixedSize()
        }
    }

    private func toolbarButton(_ title: String, systemImage: String, help: String, action: @escaping () -> Void) -> some View {
        let p = theme.palette
        return Button(action: action) {
            Label(title, systemImage: systemImage)
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .foregroundStyle(p.secondaryText)
                .padding(.horizontal, 7)
                .padding(.vertical, 3)
                .background(theme.swiftUIColor("surface-raised", fallback: p.surface), in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border, lineWidth: 1))
        }
        .buttonStyle(.plain)
        .help(help)
        .fixedSize()
    }

    private func copy(_ text: String, as format: CopyFormat) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        copied = format
        Task {
            try? await Task.sleep(for: .milliseconds(1500))
            if copied == format { copied = nil }
        }
    }

    // MARK: Status

    private func statusPill(_ status: MarkdownTableCellStatus) -> some View {
        TonePill(label: status.label, tone: statusTone(status))
    }

    private func statusTone(_ status: MarkdownTableCellStatus) -> String {
        switch status {
        case .yes: "done"
        case .partial: "human"
        case .no: "blocked"
        }
    }

    private func statusColor(_ status: MarkdownTableCellStatus) -> Color {
        theme.swiftUIColor("pill-\(statusTone(status))-fg", fallback: theme.palette.accent)
    }

    // MARK: Text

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

private struct MarkdownTableScrollOffsetKey: PreferenceKey {
    static let defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = nextValue() }
}

private struct TableCellDoubleClickModifier: ViewModifier {
    let coord: TableCellCoordinate
    let onDoubleClick: ((TableCellCoordinate) -> Void)?

    func body(content: Content) -> some View {
        if let onDoubleClick {
            content.onTapGesture(count: 2) { onDoubleClick(coord) }
        } else {
            content
        }
    }
}

/// Where a cell sits in the table: row 0 is the header.
struct MarkdownTableCellPosition: LayoutValueKey, Hashable {
    static let defaultValue = MarkdownTableCellPosition(row: 0, col: 0)
    var row: Int
    var col: Int
}

private extension View {
    /// A table cell's padding, filling the column width and row height `MarkdownTableLayout`
    /// gives it so its background and rules span the whole cell.
    func tableCell(alignment: Alignment) -> some View {
        padding(.horizontal, 12)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: alignment)
    }
}

/// Lays out a table's cells by their `MarkdownTableCellPosition`. Columns get
/// `MarkdownTableColumnWidths` for the width on offer; each row is as tall as its tallest cell
/// wrapped to those widths.
///
/// SwiftUI's `Grid` can't do this in a horizontal `ScrollView`: it sizes rows from each cell's
/// unconstrained one-line height, then places the cells at their capped column width, where long
/// text wraps onto more lines and spills over the rows below.
struct MarkdownTableLayout: Layout {
    /// What an unbounded width proposal (an ideal-size query, or a horizontal `ScrollView`) gets.
    enum UnboundedWidth {
        /// Every column at its natural width: the table scrolls if that's too wide.
        case natural
        /// The narrowest the table still reads as one, so `ViewThatFits` picks it only when the
        /// columns can fit.
        case minimum
    }

    let columnCount: Int
    var unboundedWidth: UnboundedWidth = .natural
    /// Column bounds and the width a wrapping column may shrink to, cell padding included.
    var columnWidthRange: ClosedRange<Double> = 88...344
    var comfortableWidth: Double = 174

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let (widths, heights) = measure(subviews, width: proposal.width)
        return CGSize(width: widths.reduce(0, +), height: heights.reduce(0, +))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let (widths, heights) = measure(subviews, width: bounds.width)
        let xs = widths.indices.map { widths[..<$0].reduce(0, +) }
        let ys = heights.indices.map { heights[..<$0].reduce(0, +) }
        for subview in subviews {
            let position = subview[MarkdownTableCellPosition.self]
            guard position.col < widths.count, position.row < heights.count else { continue }
            subview.place(
                at: CGPoint(x: bounds.minX + xs[position.col], y: bounds.minY + ys[position.row]),
                anchor: .topLeading,
                proposal: ProposedViewSize(width: widths[position.col], height: heights[position.row])
            )
        }
    }

    private func measure(_ subviews: Subviews, width: CGFloat?) -> (widths: [CGFloat], heights: [CGFloat]) {
        guard columnCount > 0 else { return ([], []) }
        var ideal = Array(repeating: 0.0, count: columnCount)
        var rowCount = 0
        for subview in subviews {
            let position = subview[MarkdownTableCellPosition.self]
            guard position.col < columnCount else { continue }
            ideal[position.col] = max(ideal[position.col], subview.sizeThatFits(.unspecified).width)
            rowCount = max(rowCount, position.row + 1)
        }
        let fitting = MarkdownTableColumnWidths(idealWidths: ideal, range: columnWidthRange, comfortable: comfortableWidth)
        let resolved: [Double] = if let width {
            fitting.resolve(available: Double(width))
        } else {
            unboundedWidth == .natural ? fitting.natural : fitting.minimum
        }
        let widths = resolved.map { CGFloat($0) }
        var heights = Array(repeating: CGFloat(0), count: rowCount)
        for subview in subviews {
            let position = subview[MarkdownTableCellPosition.self]
            guard position.col < columnCount else { continue }
            let size = subview.sizeThatFits(ProposedViewSize(width: widths[position.col], height: nil))
            heights[position.row] = max(heights[position.row], size.height)
        }
        return (widths, heights)
    }
}

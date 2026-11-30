import AppKit
import SwiftUI
import VesperCore

/// Interactive pan/zoom Entity-Relationship Diagram canvas with FK Bezier curves,
/// hover/selection highlighting, filtering, and a right-side table inspector.
struct DBStudioERDView: View {
    enum FilterMode: String, CaseIterable, Identifiable {
        case all = "All Tables"
        case fkConnected = "FK-Connected"
        case focused = "Selected + Neighbors"

        var id: String { rawValue }
    }

    @Environment(\.vesperTheme) private var theme

    let schema: DBSchemaGraph
    @Binding var selectedTableId: String?
    let onBrowseTable: (DBTableSchema) -> Void
    let onGenerateSelect: (DBTableSchema) -> Void
    let onCopyDDL: (DBTableSchema) -> Void

    @State private var searchText = ""
    @State private var filterMode: FilterMode = .all
    @State private var zoom: CGFloat = 1.0
    @State private var panOffset: CGSize = .zero
    @State private var dragDelta: CGSize = .zero
    @State private var hoveredTableId: String?

    private var activeHighlightId: String? {
        hoveredTableId ?? selectedTableId
    }

    private var filteredTablesAndEdges: (tables: [DBTableSchema], edges: [DBForeignKeyEdge]) {
        let needle = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let allTables = schema.tables
        let allEdges = schema.foreignKeys

        // Map short names -> qualified names for edge resolution
        var tableByQualified: [String: DBTableSchema] = [:]
        var shortToQualified: [String: String] = [:]
        for t in allTables {
            tableByQualified[t.qualifiedName] = t
            if shortToQualified[t.name] == nil {
                shortToQualified[t.name] = t.qualifiedName
            }
        }
        func resolve(_ s: String, _ n: String) -> String? {
            let q = s.isEmpty ? n : "\(s).\(n)"
            if tableByQualified[q] != nil { return q }
            if tableByQualified[n] != nil { return n }
            return shortToQualified[n]
        }

        var fkParticipants: Set<String> = []
        var neighborsOfSelected: Set<String> = []
        for e in allEdges {
            guard let f = resolve(e.fromSchema, e.fromTable),
                  let t = resolve(e.toSchema, e.toTable)
            else { continue }
            fkParticipants.insert(f)
            fkParticipants.insert(t)
            if let sel = selectedTableId {
                if f == sel { neighborsOfSelected.insert(t) }
                if t == sel { neighborsOfSelected.insert(f) }
            }
        }

        let baseTables: [DBTableSchema] = allTables.filter { table in
            let id = table.qualifiedName
            switch filterMode {
            case .all:
                break
            case .fkConnected:
                if !fkParticipants.contains(id) { return false }
            case .focused:
                if let sel = selectedTableId {
                    if id != sel && !neighborsOfSelected.contains(id) { return false }
                }
            }
            if !needle.isEmpty {
                let matchesName = table.name.lowercased().contains(needle)
                    || table.qualifiedName.lowercased().contains(needle)
                let matchesCol = table.columns.contains { $0.name.lowercased().contains(needle) }
                if !matchesName && !matchesCol { return false }
            }
            return true
        }

        let allowedIds = Set(baseTables.map(\.qualifiedName))
        let visibleEdges = allEdges.filter { e in
            guard let f = resolve(e.fromSchema, e.fromTable),
                  let t = resolve(e.toSchema, e.toTable)
            else { return false }
            return allowedIds.contains(f) && allowedIds.contains(t)
        }
        return (baseTables, visibleEdges)
    }

    private var selectedTable: DBTableSchema? {
        guard let selectedTableId else { return nil }
        return schema.tables.first { $0.qualifiedName == selectedTableId }
    }

    var body: some View {
        let filtered = filteredTablesAndEdges
        let layout = DBStudioLogic.layoutERD(tables: filtered.tables, foreignKeys: filtered.edges)

        VStack(spacing: 0) {
            erdToolbar(tableCount: filtered.tables.count, edgeCount: filtered.edges.count, layout: layout)
            Divider().overlay(theme.palette.border)

            HStack(spacing: 0) {
                if filtered.tables.isEmpty {
                    emptyERDState
                } else {
                    erdCanvasArea(layout: layout, edges: filtered.edges)
                }

                if let table = selectedTable {
                    Divider().overlay(theme.palette.border)
                    tableInspector(table)
                        .frame(width: 310)
                        .background(theme.palette.surface)
                }
            }
        }
        .background(theme.palette.background)
    }

    // MARK: - Top Controls

    private func erdToolbar(tableCount: Int, edgeCount: Int, layout: ERDLayoutResult) -> some View {
        HStack(spacing: 10) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.tertiaryText)
                TextField("Filter tables or columns\u{2026}", text: $searchText)
                    .textFieldStyle(.plain)
                    .vesperText(.small, theme)
                    .frame(width: 180)
                if !searchText.isEmpty {
                    Button {
                        searchText = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))

            Picker("Scope", selection: $filterMode) {
                ForEach(FilterMode.allCases) { mode in
                    Text(mode.rawValue).tag(mode)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(maxWidth: 320)

            TonePill(label: "\(tableCount) tables", tone: "neutral")
            TonePill(label: "\(edgeCount) FKs", tone: "review")

            Spacer()

            HStack(spacing: 4) {
                Button {
                    zoom = max(0.35, (zoom - 0.15).roundedToTwoDecimals)
                } label: {
                    Image(systemName: "minus")
                        .frame(width: 22, height: 22)
                }
                .buttonStyle(.vesper(.outline))

                Text("\(Int(round(zoom * 100)))%")
                    .font(.system(size: theme.pointSize(.micro) + 1, weight: .medium, design: .monospaced))
                    .foregroundStyle(theme.palette.secondaryText)
                    .frame(width: 44)

                Button {
                    zoom = min(2.0, (zoom + 0.15).roundedToTwoDecimals)
                } label: {
                    Image(systemName: "plus")
                        .frame(width: 22, height: 22)
                }
                .buttonStyle(.vesper(.outline))

                Button("Reset") {
                    withAnimation(.easeOut(duration: 0.18)) {
                        zoom = 1.0
                        panOffset = .zero
                        dragDelta = .zero
                    }
                }
                .buttonStyle(.vesper(.outline))
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(theme.palette.surface.opacity(0.6))
    }

    // MARK: - Interactive Canvas

    private func erdCanvasArea(layout: ERDLayoutResult, edges: [DBForeignKeyEdge]) -> some View {
        let currentOffset = CGSize(
            width: panOffset.width + dragDelta.width,
            height: panOffset.height + dragDelta.height
        )

        // Connected tables & edges for active highlight
        let highlightId = activeHighlightId
        let connectedTableIds: Set<String> = {
            guard let highlightId else { return [] }
            var set: Set<String> = [highlightId]
            for e in edges {
                let f = resolveEdgeTable(e.fromSchema, e.fromTable, in: layout)
                let t = resolveEdgeTable(e.toSchema, e.toTable, in: layout)
                if f == highlightId, let t { set.insert(t) }
                if t == highlightId, let f { set.insert(f) }
            }
            return set
        }()

        let palette = theme.palette
        let isDark = theme.mode == .dark
        let gridColor = palette.border.opacity(isDark ? 0.28 : 0.45)
        let cardBg = palette.surface
        let cardHeaderBg = isDark ? Color.white.opacity(0.05) : Color.black.opacity(0.035)
        let pkColor = Color(red: 0.85, green: 0.62, blue: 0.12)
        let fkColor = Color(red: 0.39, green: 0.40, blue: 0.95)
        let edgeMuted = palette.secondaryText.opacity(isDark ? 0.38 : 0.32)

        return GeometryReader { geo in
            Canvas { ctx, size in
                // Subtle dot/line grid background
                let step: CGFloat = max(16, 28 * zoom)
                let startX = currentOffset.width.truncatingRemainder(dividingBy: step)
                let startY = currentOffset.height.truncatingRemainder(dividingBy: step)
                var gridPath = Path()
                var gx = startX
                while gx < size.width {
                    var gy = startY
                    while gy < size.height {
                        gridPath.addEllipse(in: CGRect(x: gx - 0.8, y: gy - 0.8, width: 1.6, height: 1.6))
                        gy += step
                    }
                    gx += step
                }
                ctx.fill(gridPath, with: .color(gridColor))

                ctx.concatenate(CGAffineTransform(translationX: currentOffset.width, y: currentOffset.height))
                ctx.concatenate(CGAffineTransform(scaleX: zoom, y: zoom))

                // 1. Draw FK Bezier edges first (behind cards)
                for edge in edges {
                    guard let fromId = resolveEdgeTable(edge.fromSchema, edge.fromTable, in: layout),
                          let toId = resolveEdgeTable(edge.toSchema, edge.toTable, in: layout),
                          let fromFrame = layout.framesById[fromId],
                          let toFrame = layout.framesById[toId]
                    else { continue }

                    let isHighlighted = highlightId != nil && (fromId == highlightId || toId == highlightId)
                    let isDimmed = highlightId != nil && !isHighlighted

                    let fromColIndex = fromFrame.table.columns.firstIndex { $0.name == edge.fromColumn } ?? 0
                    let toColIndex = toFrame.table.columns.firstIndex { $0.name == edge.toColumn } ?? 0

                    let clampedFromIdx = min(fromColIndex, DBStudioLogic.erdMaxVisibleColumns - 1)
                    let clampedToIdx = min(toColIndex, DBStudioLogic.erdMaxVisibleColumns - 1)

                    let fromY = fromFrame.y + DBStudioLogic.erdHeaderHeight + 6 + (Double(clampedFromIdx) + 0.5) * DBStudioLogic.erdRowHeight
                    let toY = toFrame.y + DBStudioLogic.erdHeaderHeight + 6 + (Double(clampedToIdx) + 0.5) * DBStudioLogic.erdRowHeight

                    let goingRight = toFrame.midX >= fromFrame.midX
                    let startPt = CGPoint(x: goingRight ? fromFrame.maxX : fromFrame.minX, y: fromY)
                    let endPt = CGPoint(x: goingRight ? toFrame.minX : toFrame.maxX, y: toY)

                    let dx = max(44, abs(endPt.x - startPt.x) * 0.45)
                    let ctrl1 = CGPoint(x: startPt.x + (goingRight ? dx : -dx), y: startPt.y)
                    let ctrl2 = CGPoint(x: endPt.x + (goingRight ? -dx : dx), y: endPt.y)

                    var path = Path()
                    path.move(to: startPt)
                    path.addCurve(to: endPt, control1: ctrl1, control2: ctrl2)

                    let strokeColor: Color = isHighlighted
                        ? fkColor
                        : (isDimmed ? edgeMuted.opacity(0.35) : edgeMuted)
                    let lineWidth: CGFloat = isHighlighted ? 2.2 : 1.25
                    ctx.stroke(path, with: .color(strokeColor), style: StrokeStyle(lineWidth: lineWidth, lineCap: .round))

                    // Draw arrowhead at target
                    let angle = atan2(endPt.y - ctrl2.y, endPt.x - ctrl2.x)
                    let arrowLen: CGFloat = isHighlighted ? 7.5 : 6.0
                    var arrow = Path()
                    arrow.move(to: endPt)
                    arrow.addLine(to: CGPoint(
                        x: endPt.x - arrowLen * cos(angle - .pi / 6),
                        y: endPt.y - arrowLen * sin(angle - .pi / 6)
                    ))
                    arrow.addLine(to: CGPoint(
                        x: endPt.x - arrowLen * cos(angle + .pi / 6),
                        y: endPt.y - arrowLen * sin(angle + .pi / 6)
                    ))
                    arrow.closeSubpath()
                    ctx.fill(arrow, with: .color(strokeColor))
                }

                // 2. Draw Table Cards
                for frame in layout.frames {
                    let rect = CGRect(x: frame.x, y: frame.y, width: frame.width, height: frame.height)
                    let isSelected = frame.id == selectedTableId
                    let isHovered = frame.id == hoveredTableId
                    let isNeighbor = connectedTableIds.contains(frame.id)
                    let isDimmed = highlightId != nil && !isNeighbor

                    let cardOpacity: Double = isDimmed ? 0.35 : 1.0
                    ctx.opacity = cardOpacity

                    let rounded = Path(roundedRect: rect, cornerRadius: 8)
                    ctx.fill(rounded, with: .color(cardBg))

                    // Header bar
                    let headerRect = CGRect(x: frame.x, y: frame.y, width: frame.width, height: DBStudioLogic.erdHeaderHeight)
                    ctx.fill(
                        Path(roundedRect: headerRect, cornerRadii: RectangleCornerRadii(topLeading: 8, topTrailing: 8)),
                        with: .color(isSelected ? palette.accent.opacity(0.16) : cardHeaderBg)
                    )

                    // Header bottom divider
                    var divider = Path()
                    divider.move(to: CGPoint(x: frame.x, y: frame.y + DBStudioLogic.erdHeaderHeight))
                    divider.addLine(to: CGPoint(x: frame.maxX, y: frame.y + DBStudioLogic.erdHeaderHeight))
                    ctx.stroke(divider, with: .color(palette.border), lineWidth: 1)

                    // Table name
                    let titleText = Text(frame.table.name)
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(isSelected ? palette.accent : palette.text)
                    ctx.draw(
                        titleText,
                        in: CGRect(x: frame.x + 10, y: frame.y + 9, width: frame.width - 68, height: 18)
                    )

                    // Row estimate pill
                    if frame.table.rowEstimate > 0 {
                        let est = DBStudioLogic.formatRowEstimate(frame.table.rowEstimate)
                        let estText = Text(est)
                            .font(.system(size: 10, weight: .medium, design: .monospaced))
                            .foregroundStyle(palette.secondaryText)
                        ctx.draw(
                            estText,
                            at: CGPoint(x: frame.maxX - 10, y: frame.y + DBStudioLogic.erdHeaderHeight / 2),
                            anchor: .trailing
                        )
                    }

                    // Columns (up to 10 visible)
                    let visibleCols = Array(frame.table.columns.prefix(DBStudioLogic.erdMaxVisibleColumns))
                    for (idx, col) in visibleCols.enumerated() {
                        let rowY = frame.y + DBStudioLogic.erdHeaderHeight + 6 + Double(idx) * DBStudioLogic.erdRowHeight
                        var nameX = frame.x + 10

                        if col.isPrimaryKey {
                            let pkTag = Text("PK")
                                .font(.system(size: 9, weight: .bold, design: .monospaced))
                                .foregroundStyle(pkColor)
                            ctx.draw(pkTag, at: CGPoint(x: nameX, y: rowY + 10), anchor: .leading)
                            nameX += 20
                        } else if col.isForeignKey {
                            let fkTag = Text("FK")
                                .font(.system(size: 9, weight: .bold, design: .monospaced))
                                .foregroundStyle(fkColor)
                            ctx.draw(fkTag, at: CGPoint(x: nameX, y: rowY + 10), anchor: .leading)
                            nameX += 20
                        }

                        let colNameText = Text(col.name)
                            .font(.system(size: 11, weight: col.isPrimaryKey ? .semibold : .regular))
                            .foregroundStyle(palette.text)
                        ctx.draw(
                            colNameText,
                            in: CGRect(x: nameX, y: rowY + 3, width: max(40, (frame.maxX - 78) - nameX), height: 16)
                        )

                        let shortType = Self.abbreviateType(col.dataType)
                        let typeText = Text(shortType)
                            .font(.system(size: 10, weight: .regular, design: .monospaced))
                            .foregroundStyle(palette.tertiaryText)
                        ctx.draw(
                            typeText,
                            at: CGPoint(x: frame.maxX - 10, y: rowY + 10),
                            anchor: .trailing
                        )
                    }

                    if frame.table.columns.count > DBStudioLogic.erdMaxVisibleColumns {
                        let remaining = frame.table.columns.count - DBStudioLogic.erdMaxVisibleColumns
                        let footerY = frame.maxY - DBStudioLogic.erdFooterHeight + 4
                        let moreText = Text("+\(remaining) more columns")
                            .font(.system(size: 10, weight: .medium))
                            .foregroundStyle(palette.tertiaryText)
                        ctx.draw(moreText, at: CGPoint(x: frame.x + 10, y: footerY + 6), anchor: .leading)
                    }

                    // Card border
                    let borderColor: Color = isSelected
                        ? palette.accent
                        : (isHovered ? fkColor : palette.border)
                    let borderWidth: CGFloat = (isSelected || isHovered) ? 2.0 : 1.0
                    ctx.stroke(rounded, with: .color(borderColor), lineWidth: borderWidth)
                    ctx.opacity = 1.0
                }
            }
            .contentShape(Rectangle())
            .gesture(
                DragGesture(minimumDistance: 3)
                    .onChanged { value in
                        dragDelta = value.translation
                    }
                    .onEnded { value in
                        panOffset.width += value.translation.width
                        panOffset.height += value.translation.height
                        dragDelta = .zero
                    }
            )
            .simultaneousGesture(
                MagnifyGesture()
                    .onChanged { value in
                        let next = max(0.35, min(2.0, zoom * value.magnification))
                        zoom = next
                    }
            )
            .onTapGesture { location in
                let canvasPt = CGPoint(
                    x: (location.x - currentOffset.width) / zoom,
                    y: (location.y - currentOffset.height) / zoom
                )
                if let hit = hitTestFrame(at: canvasPt, in: layout) {
                    selectedTableId = hit.id
                } else {
                    selectedTableId = nil
                }
            }
            .onContinuousHover { phase in
                switch phase {
                case .active(let location):
                    let canvasPt = CGPoint(
                        x: (location.x - currentOffset.width) / zoom,
                        y: (location.y - currentOffset.height) / zoom
                    )
                    hoveredTableId = hitTestFrame(at: canvasPt, in: layout)?.id
                case .ended:
                    hoveredTableId = nil
                }
            }
        }
    }

    // MARK: - Right-Side Table Inspector

    private func tableInspector(_ table: DBTableSchema) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 8) {
                HStack(alignment: .top) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(table.name)
                            .vesperText(.heading, theme)
                            .foregroundStyle(theme.palette.text)
                            .lineLimit(1)
                        Text(table.qualifiedName)
                            .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    Spacer()
                    Button {
                        selectedTableId = nil
                    } label: {
                        Image(systemName: "xmark")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                    .buttonStyle(.plain)
                }

                HStack(spacing: 6) {
                    TonePill(label: table.kind.uppercased(), tone: "neutral")
                    TonePill(label: "\(table.columns.count) cols", tone: "neutral")
                    if table.rowEstimate > 0 {
                        TonePill(label: "~\(DBStudioLogic.formatRowEstimate(table.rowEstimate)) rows", tone: "done")
                    }
                }

                HStack(spacing: 6) {
                    Button {
                        onBrowseTable(table)
                    } label: {
                        Label("Browse Table", systemImage: "tablecells")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.vesper(.primary))

                    Button {
                        onGenerateSelect(table)
                    } label: {
                        Image(systemName: "chevron.left.forwardslash.chevron.right")
                    }
                    .buttonStyle(.vesper(.outline))
                    .help("Generate SELECT in SQL Editor")

                    Button {
                        onCopyDDL(table)
                    } label: {
                        Image(systemName: "doc.on.doc")
                    }
                    .buttonStyle(.vesper(.outline))
                    .help("Copy DDL")
                }
            }
            .padding(14)

            Divider().overlay(theme.palette.border)

            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    // Columns
                    VStack(alignment: .leading, spacing: 6) {
                        Text("COLUMNS")
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(theme.palette.tertiaryText)

                        ForEach(table.columns) { col in
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 6) {
                                    if col.isPrimaryKey {
                                        Text("PK")
                                            .font(.system(size: 9, weight: .bold, design: .monospaced))
                                            .foregroundStyle(Color(red: 0.85, green: 0.62, blue: 0.12))
                                    }
                                    if col.isForeignKey {
                                        Text("FK")
                                            .font(.system(size: 9, weight: .bold, design: .monospaced))
                                            .foregroundStyle(Color(red: 0.39, green: 0.40, blue: 0.95))
                                    }
                                    Text(col.name)
                                        .vesperText(.small, theme)
                                        .foregroundStyle(theme.palette.text)
                                        .lineLimit(1)
                                    Spacer()
                                    Text(col.dataType)
                                        .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                                        .foregroundStyle(theme.palette.secondaryText)
                                        .lineLimit(1)
                                }
                                if col.isForeignKey && !col.referencesTable.isEmpty {
                                    Text("\u{2192} \(col.referencesTable).\(col.referencesColumn)")
                                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                        .foregroundStyle(Color(red: 0.39, green: 0.40, blue: 0.95))
                                }
                            }
                            .padding(.vertical, 3)
                            Divider().overlay(theme.palette.rowBorder.opacity(0.6))
                        }
                    }

                    // Indexes
                    if !table.indexes.isEmpty {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("INDEXES (\(table.indexes.count))")
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(theme.palette.tertiaryText)

                            ForEach(table.indexes) { idx in
                                VStack(alignment: .leading, spacing: 3) {
                                    HStack(spacing: 6) {
                                        Text(idx.name)
                                            .font(.system(size: theme.pointSize(.small), weight: .medium, design: .monospaced))
                                            .foregroundStyle(theme.palette.text)
                                            .lineLimit(1)
                                        Spacer()
                                        if idx.primary {
                                            TonePill(label: "PK", tone: "human")
                                        } else if idx.unique {
                                            TonePill(label: "UNIQUE", tone: "review")
                                        }
                                    }
                                    if !idx.columns.isEmpty {
                                        Text(idx.columns.joined(separator: ", "))
                                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                            .foregroundStyle(theme.palette.secondaryText)
                                    }
                                }
                                .padding(8)
                                .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 6))
                                .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                            }
                        }
                    }

                    // DDL Preview
                    if !table.ddl.isEmpty {
                        VStack(alignment: .leading, spacing: 6) {
                            HStack {
                                Text("DDL")
                                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                    .foregroundStyle(theme.palette.tertiaryText)
                                Spacer()
                                Button("Copy") {
                                    onCopyDDL(table)
                                }
                                .buttonStyle(.plain)
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.accent)
                            }
                            Text(table.ddl)
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(theme.palette.secondaryText)
                                .textSelection(.enabled)
                                .padding(8)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 6))
                                .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                        }
                    }
                }
                .padding(14)
            }
        }
    }

    private var emptyERDState: some View {
        VStack(spacing: 10) {
            Image(systemName: "point.3.connected.trianglepath.dotted")
                .font(.system(size: 28))
                .foregroundStyle(theme.palette.tertiaryText)
            Text("No tables match this filter")
                .vesperText(.heading, theme)
                .foregroundStyle(theme.palette.text)
            Text("Try switching to All Tables or clearing the search filter.")
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    // MARK: - Helpers

    private func resolveEdgeTable(_ schemaName: String, _ tableName: String, in layout: ERDLayoutResult) -> String? {
        let q = schemaName.isEmpty ? tableName : "\(schemaName).\(tableName)"
        if layout.framesById[q] != nil { return q }
        if layout.framesById[tableName] != nil { return tableName }
        return layout.frames.first { $0.table.name == tableName }?.id
    }

    private func hitTestFrame(at point: CGPoint, in layout: ERDLayoutResult) -> ERDCardFrame? {
        for frame in layout.frames.reversed() {
            let rect = CGRect(x: frame.x, y: frame.y, width: frame.width, height: frame.height)
            if rect.contains(point) { return frame }
        }
        return nil
    }

    private static func abbreviateType(_ dataType: String) -> String {
        let lower = dataType.lowercased()
        if lower.hasPrefix("timestamp") { return "timestamptz" }
        if lower.hasPrefix("character varying") { return "varchar" }
        if lower == "double precision" { return "float8" }
        if lower.count > 12 { return String(lower.prefix(11)) + "\u{2026}" }
        return lower
    }
}

private extension CGFloat {
    var roundedToTwoDecimals: CGFloat {
        (self * 100).rounded() / 100
    }
}

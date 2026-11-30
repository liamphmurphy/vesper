import Charts
import SwiftUI
import VesperCore

// MARK: - Native SwiftUI Charts Renderer

/// Pure native SwiftUI `Charts` renderer for `SheetEvaluatedChart`, supporting
/// `line`, `bar`, `stacked_bar`, `area`, `waterfall`, and `pie` (donut).
struct SheetNativeChartView: View {
    @Environment(\.vesperTheme) private var theme

    let evaluated: SheetEvaluatedChart
    var height: CGFloat = 220
    var showLegend: Bool = true

    private var viz: ChatVizPalette { ChatVizPalette(theme: theme) }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if isEmptyData {
                emptyState
            } else {
                if showLegend && evaluated.chart.chartType != .pie && evaluated.chart.chartType != .waterfall && evaluated.series.count > 1 {
                    seriesLegend
                }

                switch evaluated.chart.chartType {
                case .line:
                    axisDecorated(lineChart)
                case .bar:
                    axisDecorated(barChart)
                case .stackedBar:
                    axisDecorated(stackedBarChart)
                case .area:
                    axisDecorated(areaChart)
                case .waterfall:
                    axisDecorated(waterfallChart)
                case .pie:
                    pieChartView
                }
            }
        }
    }

    private var isEmptyData: Bool {
        switch evaluated.chart.chartType {
        case .waterfall:
            return evaluated.waterfall.isEmpty && evaluated.categories.isEmpty
        case .pie:
            return evaluated.slices.isEmpty && evaluated.categories.isEmpty
        default:
            return evaluated.categories.isEmpty || evaluated.series.isEmpty
        }
    }

    private var emptyState: some View {
        VStack(spacing: 6) {
            Image(systemName: evaluated.chart.chartType.sfSymbol)
                .font(.system(size: 20, weight: .light))
                .foregroundStyle(theme.palette.tertiaryText)
            Text("No numeric data in range")
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
        }
        .frame(maxWidth: .infinity)
        .frame(height: max(120, height * 0.7))
    }

    private func seriesColor(for series: SheetChartSeries, index: Int) -> Color {
        if let hint = Color(cssHex: series.colorHint) {
            return hint
        }
        return viz.seriesColor(at: index)
    }

    private func sliceColor(for slice: SheetPieSlice, index: Int) -> Color {
        if let hint = Color(cssHex: slice.colorHint) {
            return hint
        }
        return viz.seriesColor(at: index)
    }

    private var seriesLegend: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 10) {
                ForEach(Array(evaluated.series.enumerated()), id: \.offset) { idx, series in
                    HStack(spacing: 5) {
                        Circle()
                            .fill(seriesColor(for: series, index: idx))
                            .frame(width: 8, height: 8)
                        Text(series.name.isEmpty ? "Series \(idx + 1)" : series.name)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(theme.palette.secondaryText)
                            .lineLimit(1)
                    }
                }
            }
        }
    }

    private func axisDecorated<C: View>(_ chart: C) -> some View {
        chart
            .frame(height: height)
            .chartLegend(.hidden)
            .chartYAxis {
                AxisMarks(position: .leading) { value in
                    AxisGridLine()
                        .foregroundStyle(theme.palette.rowBorder)
                    AxisValueLabel {
                        if let v = value.as(Double.self) {
                            Text(SheetNumberFormatter.compact(v))
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .foregroundStyle(theme.palette.tertiaryText)
                        }
                    }
                }
            }
            .chartXAxis {
                AxisMarks { _ in
                    AxisValueLabel()
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(theme.palette.secondaryText)
                }
            }
    }

    // MARK: - Series Data Points

    private struct ChartPoint: Identifiable {
        let id: String
        let category: String
        let seriesName: String
        let seriesIndex: Int
        let value: Double
    }

    private var chartPoints: [ChartPoint] {
        var points: [ChartPoint] = []
        for (sIdx, series) in evaluated.series.enumerated() {
            let sName = series.name.isEmpty ? "Series \(sIdx + 1)" : series.name
            for (cIdx, cat) in evaluated.categories.enumerated() where cIdx < series.values.count {
                points.append(ChartPoint(
                    id: "\(sIdx)-\(cIdx)",
                    category: cat,
                    seriesName: sName,
                    seriesIndex: sIdx,
                    value: series.values[cIdx]
                ))
            }
        }
        return points
    }

    private var lineChart: some View {
        Chart(chartPoints) { item in
            let color = seriesColor(for: evaluated.series[item.seriesIndex], index: item.seriesIndex)
            LineMark(
                x: .value("Category", item.category),
                y: .value("Value", item.value),
                series: .value("Series", item.seriesName)
            )
            .foregroundStyle(color)
            .lineStyle(StrokeStyle(lineWidth: 2))

            PointMark(
                x: .value("Category", item.category),
                y: .value("Value", item.value)
            )
            .foregroundStyle(color)
            .symbolSize(26)
        }
    }

    private var barChart: some View {
        Chart(chartPoints) { item in
            let color = seriesColor(for: evaluated.series[item.seriesIndex], index: item.seriesIndex)
            if evaluated.series.count > 1 {
                BarMark(
                    x: .value("Category", item.category),
                    y: .value("Value", item.value)
                )
                .foregroundStyle(color)
                .position(by: .value("Series", item.seriesName))
                .cornerRadius(3)
            } else {
                BarMark(
                    x: .value("Category", item.category),
                    y: .value("Value", item.value)
                )
                .foregroundStyle(color)
                .cornerRadius(3)
            }
        }
    }

    private var stackedBarChart: some View {
        Chart(chartPoints) { item in
            let color = seriesColor(for: evaluated.series[item.seriesIndex], index: item.seriesIndex)
            BarMark(
                x: .value("Category", item.category),
                y: .value("Value", item.value),
                stacking: .standard
            )
            .foregroundStyle(color)
        }
    }

    private var areaChart: some View {
        Chart(chartPoints) { item in
            let color = seriesColor(for: evaluated.series[item.seriesIndex], index: item.seriesIndex)
            AreaMark(
                x: .value("Category", item.category),
                y: .value("Value", item.value),
                series: .value("Series", item.seriesName),
                stacking: .unstacked
            )
            .foregroundStyle(color.opacity(0.24))

            LineMark(
                x: .value("Category", item.category),
                y: .value("Value", item.value),
                series: .value("Series", item.seriesName)
            )
            .foregroundStyle(color)
            .lineStyle(StrokeStyle(lineWidth: 2))
        }
    }

    // MARK: - Waterfall

    private var waterfallChart: some View {
        let posColor = theme.swiftUIColor("state-done", fallback: .green)
        let negColor = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        let totalColor = theme.palette.accent

        return Chart(Array(evaluated.waterfall.enumerated()), id: \.offset) { _, step in
            let lo = min(step.start, step.end)
            let hi = max(step.start, step.end)
            let barColor: Color = step.isTotal ? totalColor : (step.delta >= 0 ? posColor : negColor)
            BarMark(
                x: .value("Step", step.label),
                yStart: .value("Start", lo),
                yEnd: .value("End", hi)
            )
            .foregroundStyle(barColor)
            .cornerRadius(3)
        }
    }

    // MARK: - Pie / Donut

    private var pieChartView: some View {
        HStack(alignment: .center, spacing: 16) {
            Chart(Array(evaluated.slices.enumerated()), id: \.offset) { idx, slice in
                SectorMark(
                    angle: .value("Value", max(0, slice.value)),
                    innerRadius: .ratio(0.56),
                    angularInset: 1.5
                )
                .foregroundStyle(sliceColor(for: slice, index: idx))
                .cornerRadius(3)
            }
            .chartLegend(.hidden)
            .frame(width: min(height, 190), height: min(height, 190))
            .overlay {
                VStack(spacing: 1) {
                    Text("Total")
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text(SheetNumberFormatter.compact(evaluated.total))
                        .font(.system(size: theme.pointSize(.body), weight: .semibold, design: .monospaced))
                        .foregroundStyle(theme.palette.text)
                }
            }

            if showLegend {
                ScrollView(.vertical, showsIndicators: false) {
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(Array(evaluated.slices.enumerated()), id: \.offset) { idx, slice in
                            HStack(spacing: 6) {
                                Circle()
                                    .fill(sliceColor(for: slice, index: idx))
                                    .frame(width: 8, height: 8)
                                Text(slice.label)
                                    .font(.system(size: theme.pointSize(.small)))
                                    .foregroundStyle(theme.palette.text)
                                    .lineLimit(1)
                                Spacer(minLength: 6)
                                Text("\(String(format: "%.1f", slice.percent))%")
                                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                    .foregroundStyle(theme.palette.secondaryText)
                            }
                        }
                    }
                }
                .frame(maxHeight: min(height, 190))
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

// MARK: - Chart Builder Modal Sheet

/// Modal for creating or editing a native chart bound to a worksheet range, with live preview.
struct SheetsChartBuilderSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let workbookId: String
    let sheets: [SheetTab]
    let evaluatedWorkbook: EvaluatedSheetWorkbook
    let defaultSheetName: String
    let existingChart: SheetChartRecord?
    let onSaved: (SheetChartRecord) -> Void

    @State private var title = ""
    @State private var chartType: SheetChartType = .bar
    @State private var sheetName = ""
    @State private var rangeA1 = ""
    @State private var categoryCol = ""
    @State private var selectedValueCols: Set<String> = []
    @State private var saving = false
    @State private var errorMessage: String?

    private var activeEvalSheet: EvaluatedSheetTab? {
        evaluatedWorkbook.sheets.first(where: { $0.name.caseInsensitiveCompare(sheetName) == .orderedSame })
            ?? evaluatedWorkbook.sheets.first
    }

    private var sheetHeaders: [String] {
        SheetHeaderExtractor.headers(from: activeEvalSheet)
    }

    private var localPreview: SheetEvaluatedChart {
        SheetLocalChartPreview.build(
            sheet: activeEvalSheet,
            title: title.isEmpty ? "Preview" : title,
            chartType: chartType,
            categoryCol: categoryCol,
            valueCols: sheetHeaders.filter { selectedValueCols.contains($0) }
        )
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(existingChart == nil ? "New Chart" : "Edit Chart")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack(alignment: .top, spacing: 16) {
                // Left: configuration form
                VStack(alignment: .leading, spacing: 10) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Title")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        TextField("Monthly Spend by Category", text: $title)
                            .textFieldStyle(.roundedBorder)
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Text("Chart Type")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        LazyVGrid(columns: [GridItem(.adaptive(minimum: 94), spacing: 6)], spacing: 6) {
                            ForEach(SheetChartType.allCases) { type in
                                let active = chartType == type
                                Button {
                                    chartType = type
                                } label: {
                                    HStack(spacing: 5) {
                                        Image(systemName: type.sfSymbol)
                                            .font(.system(size: 11))
                                        Text(type.label)
                                            .font(.system(size: theme.pointSize(.small), weight: active ? .semibold : .regular))
                                            .lineLimit(1)
                                    }
                                    .frame(maxWidth: .infinity)
                                    .padding(.vertical, 6)
                                    .padding(.horizontal, 6)
                                    .foregroundStyle(active ? theme.palette.accent : theme.palette.secondaryText)
                                    .background(active ? theme.palette.selected : theme.palette.background, in: RoundedRectangle(cornerRadius: 6))
                                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(active ? theme.palette.accent : theme.palette.border))
                                }
                                .buttonStyle(.plain)
                            }
                        }
                    }

                    HStack(spacing: 10) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Sheet Tab")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            Picker("Sheet", selection: $sheetName) {
                                ForEach(sheets) { sh in
                                    Text(sh.name).tag(sh.name)
                                }
                            }
                            .labelsHidden()
                        }

                        VStack(alignment: .leading, spacing: 4) {
                            Text("A1 Range (optional)")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            TextField("Full sheet (e.g. A1:D20)", text: $rangeA1)
                                .textFieldStyle(.roundedBorder)
                        }
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Text("Category / X-Axis Column")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        if !sheetHeaders.isEmpty {
                            Picker("Category Column", selection: $categoryCol) {
                                Text("Auto (First Column)").tag("")
                                ForEach(sheetHeaders, id: \.self) { hdr in
                                    Text(hdr).tag(hdr)
                                }
                            }
                            .labelsHidden()
                        } else {
                            TextField("e.g. Month or A", text: $categoryCol)
                                .textFieldStyle(.roundedBorder)
                        }
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Text("Value Columns (leave empty for all numeric)")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        if sheetHeaders.isEmpty {
                            Text("No header row detected yet.")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.tertiaryText)
                        } else {
                            ScrollView(.horizontal, showsIndicators: false) {
                                HStack(spacing: 6) {
                                    ForEach(sheetHeaders, id: \.self) { hdr in
                                        let selected = selectedValueCols.contains(hdr)
                                        Button {
                                            if selected {
                                                selectedValueCols.remove(hdr)
                                            } else {
                                                selectedValueCols.insert(hdr)
                                            }
                                        } label: {
                                            Text(hdr)
                                                .font(.system(size: theme.pointSize(.small), weight: selected ? .semibold : .regular))
                                                .foregroundStyle(selected ? theme.palette.accent : theme.palette.secondaryText)
                                                .padding(.horizontal, 8)
                                                .padding(.vertical, 4)
                                                .background(selected ? theme.palette.selected : theme.palette.background, in: Capsule())
                                                .overlay(Capsule().stroke(selected ? theme.palette.accent : theme.palette.border))
                                        }
                                        .buttonStyle(.plain)
                                    }
                                }
                            }
                        }
                    }
                }
                .frame(width: 310)

                // Right: live preview card
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text("Live Preview")
                            .vesperText(.small, theme)
                            .fontWeight(.semibold)
                            .foregroundStyle(theme.palette.secondaryText)
                        Spacer()
                        TonePill(label: chartType.label, tone: "accent")
                    }

                    SheetNativeChartView(evaluated: localPreview, height: 220, showLegend: true)
                        .padding(12)
                        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
                }
                .frame(maxWidth: .infinity)
            }

            HStack {
                Spacer()
                Button(existingChart == nil ? "Create Chart" : "Save Changes") {
                    Task { await saveChart() }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || sheetName.isEmpty)
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 720)
        .background(theme.palette.surface)
        .onAppear {
            if let existing = existingChart {
                title = existing.title
                chartType = existing.chartType
                sheetName = existing.sheetName
                rangeA1 = existing.rangeA1
                categoryCol = existing.categoryCol
                selectedValueCols = Set(existing.valueCols)
            } else {
                sheetName = defaultSheetName.isEmpty ? (sheets.first?.name ?? "") : defaultSheetName
                if let firstHeader = sheetHeaders.first {
                    categoryCol = firstHeader
                }
            }
        }
    }

    private func saveChart() async {
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            return
        }
        saving = true
        errorMessage = nil
        defer { saving = false }

        let cleanTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanRange = rangeA1.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanCat = categoryCol.trimmingCharacters(in: .whitespacesAndNewlines)
        let orderedValCols = sheetHeaders.filter { selectedValueCols.contains($0) }

        do {
            let saved: SheetChartRecord
            if let existing = existingChart {
                saved = try await client.send(
                    SheetsDataAPI.updateChart(
                        workbookId: workbookId,
                        chartId: existing.id,
                        sheetName: sheetName,
                        title: cleanTitle,
                        chartType: chartType,
                        rangeA1: cleanRange,
                        categoryCol: cleanCat,
                        valueCols: orderedValCols
                    )
                )
            } else {
                saved = try await client.send(
                    SheetsDataAPI.createChart(
                        workbookId: workbookId,
                        sheetName: sheetName,
                        title: cleanTitle,
                        chartType: chartType,
                        rangeA1: cleanRange.isEmpty ? nil : cleanRange,
                        categoryCol: cleanCat.isEmpty ? nil : cleanCat,
                        valueCols: orderedValCols.isEmpty ? nil : orderedValCols
                    )
                )
            }
            onSaved(saved)
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

// MARK: - Interactive Pivot Summary Drawer

/// Interactive Pivot Summary panel: pick row field, optional column field, value field,
/// and aggregation (`sum`, `avg`, `count`, `min`, `max`), then run to view grouped totals.
struct SheetsPivotDrawerView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let workbookId: String
    let activeSheetName: String
    let evaluatedSheet: EvaluatedSheetTab?

    @State private var rowField = ""
    @State private var colField = ""
    @State private var valueField = ""
    @State private var agg = "sum"
    @State private var sortBy = "total"
    @State private var sortDir = "desc"
    @State private var running = false
    @State private var errorMessage: String?
    @State private var result: SheetPivotResult?

    private let aggregations = ["sum", "avg", "count", "min", "max"]

    private var headers: [String] {
        SheetHeaderExtractor.headers(from: evaluatedSheet)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            // Controls
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text("Rows")
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(theme.palette.tertiaryText)
                        fieldPicker(selection: $rowField, placeholder: "Row field", allowNone: false)
                    }
                    VStack(alignment: .leading, spacing: 3) {
                        Text("Columns (opt)")
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(theme.palette.tertiaryText)
                        fieldPicker(selection: $colField, placeholder: "None", allowNone: true)
                    }
                }

                HStack(spacing: 8) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text("Values")
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(theme.palette.tertiaryText)
                        fieldPicker(selection: $valueField, placeholder: "Value field", allowNone: agg == "count")
                    }

                    VStack(alignment: .leading, spacing: 3) {
                        Text("Aggregate")
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(theme.palette.tertiaryText)
                        Picker("Aggregation", selection: $agg) {
                            ForEach(aggregations, id: \.self) { op in
                                Text(op.uppercased()).tag(op)
                            }
                        }
                        .labelsHidden()
                        .frame(width: 84)
                    }

                    VStack(alignment: .leading, spacing: 3) {
                        Text(" ")
                            .font(.system(size: theme.pointSize(.micro)))
                        Button {
                            Task { await runPivot() }
                        } label: {
                            if running {
                                ProgressView().controlSize(.small)
                            } else {
                                Label("Run Pivot", systemImage: "play.fill")
                            }
                        }
                        .buttonStyle(.vesper(.primary))
                        .disabled(running || rowField.trimmingCharacters(in: .whitespaces).isEmpty || (agg != "count" && valueField.trimmingCharacters(in: .whitespaces).isEmpty))
                    }
                }
            }
            .padding(10)
            .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            if let result {
                pivotGrid(result)
            } else {
                VStack(spacing: 6) {
                    Image(systemName: "tablecells.badge.ellipsis")
                        .font(.system(size: 22, weight: .light))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text("Configure fields above and click Run Pivot to summarize \"\(activeSheetName)\".")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .multilineTextAlignment(.center)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 28)
            }
        }
        .onAppear { seedDefaultsIfNeeded() }
        .onChange(of: activeSheetName) { _, _ in
            result = nil
            seedDefaultsIfNeeded()
        }
    }

    @ViewBuilder
    private func fieldPicker(selection: Binding<String>, placeholder: String, allowNone: Bool) -> some View {
        if !headers.isEmpty {
            Picker(placeholder, selection: selection) {
                if allowNone {
                    Text("None").tag("")
                } else if selection.wrappedValue.isEmpty {
                    Text("Select\u{2026}").tag("")
                }
                ForEach(headers, id: \.self) { hdr in
                    Text(hdr).tag(hdr)
                }
            }
            .labelsHidden()
        } else {
            TextField(placeholder, text: selection)
                .textFieldStyle(.roundedBorder)
        }
    }

    private func pivotGrid(_ res: SheetPivotResult) -> some View {
        let p = theme.palette
        let showRowTotalCol = res.colKeys.count > 1

        return VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("\(res.rows.count) groups \u{00B7} \(res.totalRows) rows")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                Spacer()
                TonePill(label: "\(res.agg.uppercased())(\(res.valueField.isEmpty ? "*" : res.valueField))", tone: "accent")
            }

            ScrollView([.horizontal, .vertical]) {
                Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 6) {
                    // Header row
                    GridRow {
                        Text(res.rowField)
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(p.secondaryText)
                            .gridColumnAlignment(.leading)

                        ForEach(res.colKeys, id: \.self) { ck in
                            Text(ck)
                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                .foregroundStyle(p.secondaryText)
                                .gridColumnAlignment(.trailing)
                        }

                        if showRowTotalCol {
                            Text("Total")
                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                .foregroundStyle(p.accent)
                                .gridColumnAlignment(.trailing)
                        }
                    }

                    Divider()

                    // Data rows
                    ForEach(res.rows) { row in
                        GridRow {
                            HStack(spacing: 4) {
                                Text(row.key)
                                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                Text("(\(row.count))")
                                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                    .foregroundStyle(p.tertiaryText)
                            }

                            ForEach(res.colKeys, id: \.self) { ck in
                                Text(SheetNumberFormatter.standard(row.values[ck] ?? 0))
                                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                    .foregroundStyle(p.text)
                                    .textSelection(.enabled)
                            }

                            if showRowTotalCol {
                                Text(SheetNumberFormatter.standard(row.total))
                                    .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                                    .foregroundStyle(p.text)
                                    .textSelection(.enabled)
                            }
                        }
                    }

                    Divider()

                    // Grand total row
                    GridRow {
                        Text("Grand Total")
                            .font(.system(size: theme.pointSize(.small), weight: .bold))
                            .foregroundStyle(p.accent)

                        ForEach(res.colKeys, id: \.self) { ck in
                            Text(SheetNumberFormatter.standard(res.colTotals[ck] ?? 0))
                                .font(.system(size: theme.pointSize(.small), weight: .bold, design: .monospaced))
                                .foregroundStyle(p.accent)
                        }

                        if showRowTotalCol {
                            Text(SheetNumberFormatter.standard(res.grandTotal))
                                .font(.system(size: theme.pointSize(.small), weight: .bold, design: .monospaced))
                                .foregroundStyle(p.accent)
                        }
                    }
                }
                .padding(10)
            }
            .background(p.background, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
        }
    }

    private func seedDefaultsIfNeeded() {
        let hdrs = headers
        guard !hdrs.isEmpty else { return }
        if rowField.isEmpty || !hdrs.contains(rowField) {
            rowField = hdrs.first(where: { $0.lowercased().contains("cat") || $0.lowercased().contains("status") }) ?? hdrs[0]
        }
        if valueField.isEmpty || !hdrs.contains(valueField) {
            valueField = hdrs.first(where: { $0.lowercased().contains("amount") || $0.lowercased().contains("total") || $0.lowercased().contains("price") })
                ?? (hdrs.count > 1 ? hdrs[1] : hdrs[0])
        }
    }

    private func runPivot() async {
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            return
        }
        running = true
        errorMessage = nil
        defer { running = false }

        let query = SheetPivotQuery(
            sheetName: activeSheetName,
            rowField: rowField.trimmingCharacters(in: .whitespacesAndNewlines),
            colField: colField.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : colField.trimmingCharacters(in: .whitespacesAndNewlines),
            valueField: valueField.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : valueField.trimmingCharacters(in: .whitespacesAndNewlines),
            agg: agg,
            sortBy: sortBy,
            sortDir: sortDir
        )

        do {
            result = try await client.send(SheetsDataAPI.queryPivot(workbookId: workbookId, query: query))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

// MARK: - Shared Formatting & Local Preview Helpers

enum SheetNumberFormatter {
    static func compact(_ value: Double) -> String {
        guard value.isFinite else { return "0" }
        let absVal = abs(value)
        if absVal >= 1_000_000_000 {
            return String(format: "%.1fB", value / 1_000_000_000)
        }
        if absVal >= 1_000_000 {
            return String(format: "%.1fM", value / 1_000_000)
        }
        if absVal >= 10_000 {
            return String(format: "%.1fk", value / 1_000)
        }
        if value == value.rounded() && absVal < 1_000_000 {
            return String(Int(value))
        }
        return String(format: "%.2f", value)
    }

    static func standard(_ value: Double) -> String {
        guard value.isFinite else { return "0" }
        let formatter = NumberFormatter()
        formatter.numberStyle = .decimal
        formatter.maximumFractionDigits = 2
        formatter.minimumFractionDigits = value == value.rounded() ? 0 : 2
        return formatter.string(from: NSNumber(value: value)) ?? String(format: "%.2f", value)
    }
}

enum SheetHeaderExtractor {
    static func headers(from evaluated: EvaluatedSheetTab?) -> [String] {
        guard let evaluated else { return [] }
        var byCol: [(Int, String)] = []
        for (ref, cell) in evaluated.cells {
            guard let parsed = SheetsLogic.parseCellRef(ref), parsed.row == 1 else { continue }
            let label = cell.display.trimmingCharacters(in: .whitespacesAndNewlines)
            if !label.isEmpty {
                byCol.append((parsed.col, label))
            }
        }
        byCol.sort { $0.0 < $1.0 }
        return byCol.map(\.1)
    }
}

private enum SheetLocalChartPreview {
    private static let palette = [
        "#6366f1", "#10b981", "#f59e0b", "#ef4444", "#06b6d4", "#8b5cf6", "#ec4899", "#14b8a6",
    ]

    static func build(
        sheet: EvaluatedSheetTab?,
        title: String,
        chartType: SheetChartType,
        categoryCol: String,
        valueCols: [String]
    ) -> SheetEvaluatedChart {
        let record = SheetChartRecord(
            id: "preview",
            sheetName: sheet?.name ?? "",
            title: title,
            chartType: chartType,
            categoryCol: categoryCol,
            valueCols: valueCols
        )
        guard let sheet else {
            return SheetEvaluatedChart(chart: record)
        }

        var maxCol = -1
        var maxRow = 0
        for ref in sheet.cells.keys {
            if let parsed = SheetsLogic.parseCellRef(ref) {
                maxCol = max(maxCol, parsed.col)
                maxRow = max(maxRow, parsed.row)
            }
        }
        guard maxCol >= 0, maxRow >= 2 else {
            return SheetEvaluatedChart(chart: record)
        }

        var headerByCol: [Int: String] = [:]
        for c in 0...maxCol {
            let h = sheet.cells[SheetsLogic.cellRef(col: c, row: 1)]?.display.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            headerByCol[c] = h.isEmpty ? SheetsLogic.columnLabel(for: c) : h
        }

        func resolveCol(_ spec: String) -> Int? {
            let clean = spec.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !clean.isEmpty else { return nil }
            if let found = headerByCol.first(where: { $0.value.caseInsensitiveCompare(clean) == .orderedSame })?.key {
                return found
            }
            if let idx = SheetsLogic.columnIndex(for: clean), idx <= maxCol {
                return idx
            }
            return nil
        }

        let catIdx = resolveCol(categoryCol) ?? 0
        var valIndices: [Int] = valueCols.compactMap { resolveCol($0) }
        if valIndices.isEmpty {
            valIndices = (0...maxCol).filter { $0 != catIdx }
            if valIndices.isEmpty { valIndices = [catIdx] }
        }

        var categories: [String] = []
        var series = valIndices.enumerated().map { idx, c in
            SheetChartSeries(name: headerByCol[c] ?? SheetsLogic.columnLabel(for: c), values: [], colorHint: palette[idx % palette.count])
        }

        let rowLimit = min(maxRow, 50)
        for r in 2...rowLimit {
            let catLabel = sheet.cells[SheetsLogic.cellRef(col: catIdx, row: r)]?.display.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            var vals: [Double] = []
            var hasAny = !catLabel.isEmpty
            for c in valIndices {
                let cell = sheet.cells[SheetsLogic.cellRef(col: c, row: r)]
                if let disp = cell?.display.trimmingCharacters(in: .whitespacesAndNewlines), !disp.isEmpty {
                    hasAny = true
                }
                vals.append(numericVal(cell))
            }
            guard hasAny else { continue }
            categories.append(catLabel.isEmpty ? "Row \(r)" : catLabel)
            for i in series.indices {
                series[i].values.append(vals[i])
            }
        }

        var evaluated = SheetEvaluatedChart(chart: record, categories: categories, series: series)
        if let first = series.first {
            evaluated.total = first.values.reduce(0, +)
            if chartType == .waterfall {
                var running = 0.0
                var steps: [SheetWaterfallStep] = []
                for (i, label) in categories.enumerated() {
                    let delta = first.values[i]
                    let next = running + delta
                    steps.append(SheetWaterfallStep(label: label, delta: delta, start: running, end: next))
                    running = next
                }
                steps.append(SheetWaterfallStep(label: "Total", delta: running, start: 0, end: running, isTotal: true))
                evaluated.waterfall = steps
                evaluated.total = running
            } else if chartType == .pie {
                let absSum = first.values.reduce(0) { $0 + abs($1) }
                evaluated.slices = categories.enumerated().map { i, label in
                    let v = abs(first.values[i])
                    let pct = absSum > 0 ? (v / absSum) * 100.0 : 0
                    return SheetPieSlice(label: label, value: v, percent: pct, colorHint: palette[i % palette.count])
                }
                evaluated.total = absSum
            }
        }
        return evaluated
    }

    private static func numericVal(_ cell: EvaluatedSheetCell?) -> Double {
        guard let cell else { return 0 }
        switch cell.value {
        case .int(let i): return Double(i)
        case .double(let d): return d
        case .string(let s):
            let cleaned = s.replacingOccurrences(of: "$", with: "").replacingOccurrences(of: ",", with: "").trimmingCharacters(in: .whitespaces)
            return Double(cleaned) ?? 0
        default:
            let cleaned = cell.display.replacingOccurrences(of: "$", with: "").replacingOccurrences(of: ",", with: "").trimmingCharacters(in: .whitespaces)
            return Double(cleaned) ?? 0
        }
    }
}

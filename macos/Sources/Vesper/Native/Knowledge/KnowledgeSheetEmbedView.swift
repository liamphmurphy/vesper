import Charts
import SwiftUI
import VesperCore

// MARK: - Inline Markdown ```sheet-range Block View

/// Compact live spreadsheet range table card rendered inside Knowledge `MarkdownView`
/// for ```` ```sheet-range ```` fenced blocks.
struct InlineSheetRangeBlockView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let rawSpec: String

    @State private var result: SheetRangeResult?
    @State private var isLoading = false
    @State private var loadError: String?

    private var parsedSpec: SheetEmbedSpec? {
        SheetEmbedSpec.parse(rawSpec)
    }

    var body: some View {
        let p = theme.palette
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)

        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: "tablecells")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(p.accent)

                Text(headerTitle)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)

                if let rangeLabel = result?.range, !rangeLabel.isEmpty {
                    Text(rangeLabel)
                        .font(.system(size: theme.pointSize(.micro), weight: .medium, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1)
                        .background(p.surface, in: Capsule())
                }

                Spacer(minLength: 6)

                Button {
                    Task { await load() }
                } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(p.tertiaryText)
                }
                .buttonStyle(.plain)
                .help("Refresh sheet range")
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .background(sunken)

            Rectangle()
                .fill(p.rowBorder)
                .frame(height: 1)

            if parsedSpec == nil {
                errorRow("Invalid sheet-range block: provide workbook_id (and optional sheet, range).")
            } else if isLoading && result == nil {
                VStack(spacing: 6) {
                    ForEach(0..<3, id: \.self) { _ in SkeletonBar(height: 22) }
                }
                .padding(12)
            } else if let loadError, result == nil {
                errorRow(loadError)
            } else if let result {
                if result.rows.isEmpty {
                    Text("No cells in range.")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.tertiaryText)
                        .padding(12)
                } else {
                    rangeTable(result)
                }
            }
        }
        .background(p.background, in: RoundedRectangle(cornerRadius: 8))
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border, lineWidth: 1))
        .task(id: rawSpec) {
            await load()
        }
    }

    private var headerTitle: String {
        if let custom = parsedSpec?.title, !custom.isEmpty {
            return custom
        }
        if let result {
            if !result.workbookTitle.isEmpty && !result.sheetName.isEmpty {
                return "\(result.workbookTitle) \u{00B7} \(result.sheetName)"
            }
            if !result.sheetName.isEmpty {
                return result.sheetName
            }
        }
        return "Sheet Range"
    }

    private func errorRow(_ message: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle")
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            Text(message)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(theme.palette.secondaryText)
            Spacer()
            if parsedSpec != nil {
                Button("Retry") { Task { await load() } }
                    .buttonStyle(.vesper())
            }
        }
        .padding(12)
    }

    private func rangeTable(_ res: SheetRangeResult) -> some View {
        let p = theme.palette
        let firstRowIsHeader = res.rows.count > 1
        let dataRows = firstRowIsHeader ? Array(res.rows.dropFirst()) : res.rows

        return ScrollView([.horizontal, .vertical]) {
            Grid(alignment: .leading, horizontalSpacing: 14, verticalSpacing: 6) {
                if !res.headers.isEmpty {
                    GridRow {
                        ForEach(Array(res.headers.enumerated()), id: \.offset) { _, hdr in
                            Text(hdr)
                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                .foregroundStyle(p.secondaryText)
                                .lineLimit(1)
                        }
                    }
                    Divider()
                }

                ForEach(Array(dataRows.enumerated()), id: \.offset) { _, row in
                    GridRow {
                        ForEach(Array(row.enumerated()), id: \.offset) { _, cell in
                            let hasErr = cell.error?.isEmpty == false
                            let text = hasErr ? (cell.error ?? "") : (cell.display.isEmpty ? cell.raw : cell.display)
                            Text(text)
                                .font(
                                    .system(
                                        size: theme.pointSize(.small),
                                        weight: (cell.format?.bold ?? false) ? .semibold : .regular,
                                        design: cell.isNumeric ? .monospaced : .default
                                    )
                                )
                                .foregroundStyle(hasErr ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : p.text)
                                .lineLimit(1)
                                .textSelection(.enabled)
                                .gridColumnAlignment(cell.isNumeric ? .trailing : .leading)
                        }
                    }
                }
            }
            .padding(12)
        }
        .frame(maxHeight: 360)
    }

    private func load() async {
        guard let spec = parsedSpec else { return }
        guard let client = context.store.client else {
            loadError = APIError.unauthorized.userMessage
            return
        }
        isLoading = true
        loadError = nil
        defer { isLoading = false }

        do {
            result = try await SheetsDataAPI.queryRange(
                workbookId: spec.workbookId,
                sheet: spec.sheet,
                range: spec.range,
                using: client
            )
        } catch is CancellationError {
            return
        } catch {
            loadError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

// MARK: - Inline Markdown ```sheet-chart Block View

/// Live native SwiftUI chart card rendered inside Knowledge `MarkdownView`
/// for ```` ```sheet-chart ```` fenced blocks.
struct InlineSheetChartBlockView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let rawSpec: String

    @State private var evaluated: SheetEvaluatedChart?
    @State private var isLoading = false
    @State private var loadError: String?

    private var parsedSpec: SheetEmbedSpec? {
        SheetEmbedSpec.parse(rawSpec)
    }

    private var chartHeight: CGFloat {
        if let h = parsedSpec?.height {
            return CGFloat(max(140, min(460, h)))
        }
        return 220
    }

    var body: some View {
        let p = theme.palette
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)

        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: evaluated?.chart.resolvedChartType.sfSymbol ?? "chart.bar")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(p.accent)

                Text(headerTitle)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)

                if let sheetName = evaluated?.chart.sheetName, !sheetName.isEmpty {
                    Text(sheetName)
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.tertiaryText)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1)
                        .background(p.surface, in: Capsule())
                }

                Spacer(minLength: 6)

                Button {
                    Task { await load() }
                } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(p.tertiaryText)
                }
                .buttonStyle(.plain)
                .help("Refresh chart")
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .background(sunken)

            Rectangle()
                .fill(p.rowBorder)
                .frame(height: 1)

            if parsedSpec == nil || parsedSpec?.chartId == nil {
                errorRow("Invalid sheet-chart block: provide workbook_id and chart_id.")
            } else if isLoading && evaluated == nil {
                VStack(spacing: 8) {
                    SkeletonBar(height: chartHeight * 0.85)
                }
                .padding(12)
            } else if let loadError, evaluated == nil {
                errorRow(loadError)
            } else if let evaluated {
                SheetNativeChartView(evaluated: evaluated, height: chartHeight, showLegend: true)
                    .padding(14)
            }
        }
        .background(p.background, in: RoundedRectangle(cornerRadius: 8))
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border, lineWidth: 1))
        .task(id: rawSpec) {
            await load()
        }
    }

    private var headerTitle: String {
        if let custom = parsedSpec?.title, !custom.isEmpty {
            return custom
        }
        if let title = evaluated?.chart.title, !title.isEmpty {
            return title
        }
        return "Sheet Chart"
    }

    private func errorRow(_ message: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle")
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            Text(message)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(theme.palette.secondaryText)
            Spacer()
            if parsedSpec?.chartId != nil {
                Button("Retry") { Task { await load() } }
                    .buttonStyle(.vesper())
            }
        }
        .padding(12)
    }

    private func load() async {
        guard let spec = parsedSpec, let chartId = spec.chartId else { return }
        guard let client = context.store.client else {
            loadError = APIError.unauthorized.userMessage
            return
        }
        isLoading = true
        loadError = nil
        defer { isLoading = false }

        do {
            evaluated = try await SheetsDataAPI.evaluateChart(
                workbookId: spec.workbookId,
                chartId: chartId,
                using: client
            )
        } catch is CancellationError {
            return
        } catch {
            loadError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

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
                if showLegend && evaluated.chart.resolvedChartType != .pie && evaluated.chart.resolvedChartType != .waterfall && evaluated.series.count > 1 {
                    seriesLegend
                }

                switch evaluated.chart.resolvedChartType {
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
        switch evaluated.chart.resolvedChartType {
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
            Image(systemName: evaluated.chart.resolvedChartType.sfSymbol)
                .font(.system(size: 20, weight: .light))
                .foregroundStyle(theme.palette.tertiaryText)
            Text("No numeric data in range")
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
        }
        .frame(maxWidth: .infinity)
        .frame(height: max(120, height * 0.7))
    }

    private func seriesColor(for series: ApiSheetChartSeries, index: Int) -> Color {
        if let hint = Color(cssHex: series.colorHint) {
            return hint
        }
        return viz.seriesColor(at: index)
    }

    private func sliceColor(for slice: ApiSheetPieSlice, index: Int) -> Color {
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

private enum SheetNumberFormatter {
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
}

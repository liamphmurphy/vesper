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

                if let spec = parsedSpec {
                    Button {
                        context.navigate("/sheets/\(spec.workbookId)")
                    } label: {
                        HStack(spacing: 3) {
                            Text("Open in Sheets")
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            Image(systemName: "arrow.up.right.square")
                                .font(.system(size: 10))
                        }
                        .foregroundStyle(p.accent)
                    }
                    .buttonStyle(.plain)
                    .help("Open source workbook in Sheets")
                }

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
            result = try await client.send(
                SheetsDataAPI.queryRange(
                    workbookId: spec.workbookId,
                    sheet: spec.sheet,
                    range: spec.range
                )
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
                Image(systemName: evaluated?.chart.chartType.sfSymbol ?? "chart.bar")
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

                if let spec = parsedSpec {
                    Button {
                        context.navigate("/sheets/\(spec.workbookId)")
                    } label: {
                        HStack(spacing: 3) {
                            Text("Open in Sheets")
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            Image(systemName: "arrow.up.right.square")
                                .font(.system(size: 10))
                        }
                        .foregroundStyle(p.accent)
                    }
                    .buttonStyle(.plain)
                    .help("Open source workbook in Sheets")
                }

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
            evaluated = try await client.send(
                SheetsDataAPI.evaluateChart(workbookId: spec.workbookId, chartId: chartId)
            )
        } catch is CancellationError {
            return
        } catch {
            loadError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

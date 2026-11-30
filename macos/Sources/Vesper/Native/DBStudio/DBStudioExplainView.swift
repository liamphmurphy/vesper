import AppKit
import SwiftUI
import VesperCore

/// Visual `EXPLAIN ANALYZE` / `EXPLAIN QUERY PLAN` tree with proportional share bars,
/// row estimation skew badges, buffer I/O counters, optimization hints, and raw output disclosure.
struct DBStudioExplainView: View {
    @Environment(\.vesperTheme) private var theme

    let plan: DBExplainPlan
    @State private var showRawPlan = false
    @State private var copiedRaw = false

    private var rows: [ExplainFlatRow] {
        DBStudioLogic.flattenExplainTree(root: plan.root)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                summaryBar

                if !plan.hints.isEmpty {
                    hintsStrip
                }

                if !rows.isEmpty {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("EXECUTION TREE")
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(theme.palette.tertiaryText)

                        ForEach(rows) { row in
                            explainNodeCard(row)
                        }
                    }
                } else if !plan.rawText.isEmpty {
                    Text("No structured plan nodes returned; inspect raw plan below.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }

                if !plan.rawText.isEmpty {
                    rawPlanDisclosure
                }
            }
            .padding(18)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background(theme.palette.background)
    }

    // MARK: - Top Summary Bar

    private var summaryBar: some View {
        HStack(spacing: 12) {
            TonePill(
                label: plan.driver.lowercased() == "sqlite" ? "SQLite" : "PostgreSQL",
                tone: "review"
            )
            TonePill(
                label: plan.analyze ? "EXPLAIN ANALYZE" : "ESTIMATE ONLY",
                tone: plan.analyze ? "done" : "neutral"
            )

            Divider().frame(height: 18).overlay(theme.palette.border)

            if plan.analyze || plan.totalTimeMs > 0 {
                metricBlock(label: "Total Time", value: DBStudioLogic.formatDuration(ms: plan.totalTimeMs))
            }

            if plan.totalCost > 0 {
                metricBlock(label: "Total Cost", value: String(format: "%.2f", plan.totalCost))
            }

            metricBlock(label: "Operators", value: "\(rows.count)")

            Spacer()

            if !plan.hints.isEmpty {
                TonePill(label: "\(plan.hints.count) hint\(plan.hints.count == 1 ? "" : "s")", tone: "human")
            }
        }
        .padding(12)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
    }

    private func metricBlock(label: String, value: String) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(label)
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .foregroundStyle(theme.palette.tertiaryText)
            Text(value)
                .font(.system(size: theme.pointSize(.body), weight: .semibold, design: .monospaced))
                .foregroundStyle(theme.palette.text)
        }
    }

    // MARK: - Optimization Hints Strip

    private var hintsStrip: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.system(size: 12))
                    .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                Text("Optimization Hints")
                    .vesperText(.small, theme)
                    .fontWeight(.semibold)
                    .foregroundStyle(theme.palette.text)
            }

            ForEach(Array(plan.hints.enumerated()), id: \.offset) { _, hint in
                HStack(alignment: .top, spacing: 6) {
                    Text("\u{2022}")
                        .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                    Text(hint)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.text)
                }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.12)),
            in: RoundedRectangle(cornerRadius: 8)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(theme.swiftUIColor("pill-human-fg", fallback: .orange).opacity(0.35))
        )
    }

    // MARK: - Recursive Tree Card

    private func explainNodeCard(_ row: ExplainFlatRow) -> some View {
        let node = row.node
        let shareClamped = max(0, min(100, node.sharePct))
        let severityColor = colorForSeverity(row.severity)

        return HStack(alignment: .top, spacing: 0) {
            // Indentation guide lines
            if row.depth > 0 {
                HStack(spacing: 0) {
                    ForEach(0..<row.depth, id: \.self) { level in
                        ZStack(alignment: .topLeading) {
                            let isConnectorLevel = level == row.depth - 1
                            if isConnectorLevel {
                                // L-shaped connector
                                Path { p in
                                    p.move(to: CGPoint(x: 10, y: 0))
                                    p.addLine(to: CGPoint(x: 10, y: 18))
                                    p.addLine(to: CGPoint(x: 20, y: 18))
                                }
                                .stroke(theme.palette.border, lineWidth: 1.2)
                            } else if level < row.ancestorHasMoreSiblings.count && row.ancestorHasMoreSiblings[level] {
                                Path { p in
                                    p.move(to: CGPoint(x: 10, y: 0))
                                    p.addLine(to: CGPoint(x: 10, y: 64))
                                }
                                .stroke(theme.palette.border.opacity(0.6), lineWidth: 1)
                            }
                        }
                        .frame(width: 22)
                    }
                }
            }

            // Node content card
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    Text(node.nodeType.isEmpty ? "Operator" : node.nodeType)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(severityColor)

                    if !node.relationName.isEmpty {
                        TonePill(label: node.relationName, tone: "neutral")
                    }

                    if !node.indexName.isEmpty {
                        TonePill(label: "idx: \(node.indexName)", tone: "review")
                    }

                    if let skew = row.rowSkewRatio {
                        TonePill(
                            label: String(format: "%.1fx row skew", skew),
                            tone: skew >= 10 ? "blocked" : "human"
                        )
                    }

                    Spacer()

                    if node.actualTotalTimeMs > 0 {
                        Text(DBStudioLogic.formatDuration(ms: node.actualTotalTimeMs))
                            .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                            .foregroundStyle(theme.palette.text)
                    }
                    if node.sharePct > 0 {
                        Text(String(format: "%.1f%%", shareClamped))
                            .font(.system(size: theme.pointSize(.micro) + 1, weight: .semibold, design: .monospaced))
                            .foregroundStyle(severityColor)
                    }
                }

                // Proportional horizontal share bar
                if shareClamped > 0 {
                    GeometryReader { geo in
                        ZStack(alignment: .leading) {
                            Capsule()
                                .fill(theme.palette.border.opacity(0.35))
                                .frame(height: 5)
                            Capsule()
                                .fill(severityColor)
                                .frame(width: max(4, geo.size.width * CGFloat(shareClamped / 100.0)), height: 5)
                        }
                    }
                    .frame(height: 5)
                }

                // Metrics row
                HStack(spacing: 14) {
                    if node.totalCost > 0 {
                        statChip("Cost", String(format: "%.1f..%.1f", node.startupCost, node.totalCost))
                    }
                    if node.planRows > 0 || node.actualRows > 0 {
                        let actualStr = plan.analyze ? "\(Int(node.actualRows))" : "—"
                        statChip("Rows", "actual \(actualStr) / plan \(Int(node.planRows))")
                    }
                    if node.actualLoops > 1 {
                        statChip("Loops", "\(Int(node.actualLoops))x")
                    }
                    if node.sharedHitBlocks > 0 || node.sharedReadBlocks > 0 {
                        statChip("Buffers", "hit \(node.sharedHitBlocks) · read \(node.sharedReadBlocks)")
                    }
                }

                if !node.filter.isEmpty {
                    Text("Filter: \(node.filter)")
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(theme.palette.secondaryText)
                        .lineLimit(2)
                        .textSelection(.enabled)
                }

                if !node.detail.isEmpty {
                    Text(node.detail)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(theme.palette.secondaryText)
                        .lineLimit(3)
                        .textSelection(.enabled)
                }

                if !node.warnings.isEmpty {
                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(Array(node.warnings.enumerated()), id: \.offset) { _, warn in
                            HStack(spacing: 5) {
                                Image(systemName: "exclamationmark.circle.fill")
                                    .font(.system(size: 10))
                                    .foregroundStyle(severityColor)
                                Text(warn)
                                    .vesperText(.small, theme)
                                    .foregroundStyle(severityColor)
                            }
                        }
                    }
                }
            }
            .padding(11)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
            .overlay(
                RoundedRectangle(cornerRadius: 8)
                    .stroke(row.severity == .normal ? theme.palette.border : severityColor.opacity(0.45))
            )
        }
    }

    private func statChip(_ label: String, _ value: String) -> some View {
        HStack(spacing: 4) {
            Text(label)
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .foregroundStyle(theme.palette.tertiaryText)
            Text(value)
                .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                .foregroundStyle(theme.palette.secondaryText)
        }
    }

    private func colorForSeverity(_ severity: ExplainSeverity) -> Color {
        switch severity {
        case .normal:
            return theme.palette.text
        case .warning:
            return theme.swiftUIColor("pill-human-fg", fallback: .orange)
        case .critical:
            return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        }
    }

    // MARK: - Raw Plan Disclosure

    private var rawPlanDisclosure: some View {
        DisclosureGroup(isExpanded: $showRawPlan) {
            VStack(alignment: .trailing, spacing: 8) {
                Button(copiedRaw ? "Copied" : "Copy Raw Plan") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(plan.rawText, forType: .string)
                    copiedRaw = true
                    Task {
                        try? await Task.sleep(for: .seconds(1.5))
                        copiedRaw = false
                    }
                }
                .buttonStyle(.vesper(.outline))

                ScrollView(.horizontal) {
                    Text(plan.rawText)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(theme.palette.secondaryText)
                        .textSelection(.enabled)
                        .padding(10)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
            }
            .padding(.top, 8)
        } label: {
            Text("Raw Execution Plan Output")
                .vesperText(.small, theme)
                .fontWeight(.medium)
                .foregroundStyle(theme.palette.secondaryText)
        }
        .padding(10)
        .background(theme.palette.surface.opacity(0.6), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
    }
}

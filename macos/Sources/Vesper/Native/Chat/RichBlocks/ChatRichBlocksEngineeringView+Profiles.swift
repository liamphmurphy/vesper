import SwiftUI
import VesperCore

// MARK: - flame

struct ChatFlameCardView: View {
    @Environment(\.vesperTheme) private var theme

    let spec: ChatFlameSpec
    let env: ChatRichBlockEnv

    @State private var showLightbox = false

    private var title: String { spec.title ?? ChatRichBlockKind.flame.displayName }
    private var subtitle: String {
        "Total \(spec.formatValue(value: spec.total())) · \(spec.nodes.count) \(spec.nodes.count == 1 ? "frame" : "frames")"
    }

    var body: some View {
        ChatVizCard(
            icon: ChatRichBlockKind.flame.symbol,
            title: title,
            subtitle: subtitle,
            supportsLightbox: true,
            isLightboxPresented: $showLightbox
        ) {
            EngFlameBody(spec: spec, env: env)
        }
        .sheet(isPresented: $showLightbox) {
            ChatLightboxSheet(title: title, subtitle: subtitle) {
                EngFlameBody(spec: spec, env: env)
            }
        }
    }
}

private struct EngFlameBody: View {
    @Environment(\.vesperTheme) private var theme

    let spec: ChatFlameSpec
    let env: ChatRichBlockEnv

    @State private var hover: Hover?

    private struct Hover: Equatable {
        var id: Int
        var point: CGPoint
    }

    private static let rowHeight: CGFloat = 20
    private static let labelSize: CGFloat = 10.5
    /// A monospaced character's advance at `labelSize`, for fitting labels without measuring.
    private static let charWidth: CGFloat = labelSize * 0.62

    var body: some View {
        let zoom = ChatRichBlockStateStore.shared.int(env, "zoom", default: 0)
        let target = spec.zoomTarget(id: Int64(zoom.wrappedValue))
        VStack(alignment: .leading, spacing: 12) {
            if target.id != 0 { breadcrumb(zoom: zoom, target: target) }
            chart(zoom: zoom, target: target)
            topSelfTime
        }
        .padding(12)
    }

    // MARK: Breadcrumb

    private func breadcrumb(zoom: Binding<Int>, target: RbFlameNode) -> some View {
        let p = theme.palette
        let path = spec.breadcrumb(zoom: target.id)
        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 4) {
                ForEach(path, id: \.id) { node in
                    if node.id != path.first?.id {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 8, weight: .semibold))
                            .foregroundStyle(p.tertiaryText)
                    }
                    if node.id == target.id {
                        Text(node.name)
                            .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                            .foregroundStyle(p.text)
                    } else {
                        Button(node.name) { zoom.wrappedValue = Int(node.id) }
                            .buttonStyle(.plain)
                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                            .foregroundStyle(p.accent)
                            .help("Zoom out to \(node.name)")
                    }
                }
                Button("Reset zoom") { zoom.wrappedValue = 0 }
                    .buttonStyle(.plain)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                    .padding(.leading, 8)
            }
        }
    }

    // MARK: Chart

    private func chart(zoom: Binding<Int>, target: RbFlameNode) -> some View {
        let p = theme.palette
        let viz = ChatVizPalette(theme: theme)
        let rowHeight = Self.rowHeight
        let height = CGFloat(spec.maxDepth() + 1) * rowHeight
        let isDark = theme.mode == .dark
        return GeometryReader { geo in
            let width = max(1, geo.size.width)
            // Frames under a point wide can't be seen or clicked; skipping them keeps big profiles smooth.
            let placements = spec.placements(zoom: target.id, minWidth: 1 / Double(width))
            Canvas { ctx, size in
                for placement in placements {
                    let node = spec.nodes[Int(placement.id)]
                    let rect = CGRect(
                        x: placement.x * size.width,
                        y: CGFloat(placement.depth) * rowHeight,
                        width: max(1, placement.width * size.width - 1),
                        height: rowHeight - 1
                    )
                    let color = viz.seriesColor(at: Int(rbFlameColorIndex(name: node.name, count: Int64(viz.series.count))))
                    let isAncestor = placement.depth < target.depth
                    let alpha: Double = hover?.id == Int(placement.id) ? 0.95 : (isAncestor ? 0.22 : (isDark ? 0.5 : 0.42))
                    ctx.fill(Path(roundedRect: rect, cornerRadius: 2), with: .color(color.opacity(alpha)))
                    let maxChars = Int((rect.width - 8) / Self.charWidth)
                    if let label = ChatFlameSpec.label(node.name, maxChars: maxChars) {
                        ctx.draw(
                            Text(label)
                                .font(.system(size: Self.labelSize, design: .monospaced))
                                .foregroundStyle(p.text),
                            at: CGPoint(x: rect.minX + 4, y: rect.midY),
                            anchor: .leading
                        )
                    }
                }
            }
            .contentShape(Rectangle())
            .onContinuousHover { phase in
                switch phase {
                case .active(let point):
                    hover = hit(point, placements: placements, width: width).map { Hover(id: $0, point: point) }
                case .ended:
                    hover = nil
                }
            }
            .onTapGesture { point in
                guard let id = hit(point, placements: placements, width: width) else { return }
                withAnimation(.easeOut(duration: 0.15)) { zoom.wrappedValue = id }
            }
            .overlay(alignment: .topLeading) {
                if let hover { tooltip(hover, width: width) }
            }
        }
        .frame(height: height)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Flame graph of \(spec.nodes.count) frames, total \(spec.formatValue(value: spec.total())). Click a frame to zoom into it.")
    }

    private func hit(_ point: CGPoint, placements: [RbFlamePlacement], width: CGFloat) -> Int? {
        let depth = Int(point.y / Self.rowHeight)
        let fraction = Double(point.x / width)
        return placements.first { $0.depth == depth && fraction >= $0.x && fraction <= $0.x + $0.width }.map { Int($0.id) }
    }

    private func tooltip(_ hover: Hover, width: CGFloat) -> some View {
        let p = theme.palette
        let node = spec.nodes[hover.id]
        let tipWidth: CGFloat = 240
        return VStack(alignment: .leading, spacing: 2) {
            Text(node.name)
                .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                .foregroundStyle(p.text)
                .lineLimit(3)
            Text("\(spec.formatValue(value: node.value)) · \(spec.percentText(value: node.value)) of total")
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.secondaryText)
            if node.selfValue > 0, node.selfValue < node.value {
                Text("self \(spec.formatValue(value: node.selfValue))")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.tertiaryText)
            }
        }
        .padding(8)
        .frame(maxWidth: tipWidth, alignment: .leading)
        .background(theme.swiftUIColor("surface-raised", fallback: p.surface), in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
        .shadow(color: .black.opacity(0.12), radius: 6, y: 2)
        .offset(x: min(hover.point.x + 12, max(0, width - tipWidth)), y: hover.point.y + 16)
        .allowsHitTesting(false)
    }

    // MARK: Top self time

    @ViewBuilder
    private var topSelfTime: some View {
        let p = theme.palette
        let viz = ChatVizPalette(theme: theme)
        let top = spec.topSelfTime()
        if !top.isEmpty {
            VStack(alignment: .leading, spacing: 5) {
                Text("Top self time")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                ForEach(top, id: \.name) { item in
                    HStack(spacing: 8) {
                        RoundedRectangle(cornerRadius: 2)
                            .fill(viz.seriesColor(at: Int(rbFlameColorIndex(name: item.name, count: Int64(viz.series.count)))))
                            .frame(width: 8, height: 8)
                            .accessibilityHidden(true)
                        Text(item.name)
                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .textSelection(.enabled)
                        Spacer(minLength: 8)
                        Text(spec.formatValue(value: item.value))
                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                            .foregroundStyle(p.text)
                        Text(spec.percentText(value: item.value))
                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                            .foregroundStyle(p.secondaryText)
                            .frame(width: 48, alignment: .trailing)
                    }
                }
            }
        }
    }
}

// MARK: - logs

struct ChatLogsCardView: View {
    @Environment(NativeScreenContext.self) private var context

    let spec: ChatLogsSpec
    let env: ChatRichBlockEnv

    @State private var showLightbox = false

    private var title: String { spec.title ?? ChatRichBlockKind.logs.displayName }
    private var subtitle: String { "\(spec.lines.count) \(spec.lines.count == 1 ? "line" : "lines")" }

    var body: some View {
        ChatVizCard(
            icon: ChatRichBlockKind.logs.symbol,
            title: title,
            subtitle: subtitle,
            supportsLightbox: true,
            isLightboxPresented: $showLightbox
        ) {
            EngHeaderIconButton(symbol: "doc.on.doc", help: "Copy logs") {
                context.copyToClipboard(spec.plainText(indices: spec.lines.indices.map(Int64.init)))
                context.showToast(ToastItemModel(id: "logs.copy", title: "Copied logs", tone: .success))
            }
        } content: {
            EngLogsBody(spec: spec, env: env, scrollHeight: 320)
        }
        .sheet(isPresented: $showLightbox) {
            ChatLightboxSheet(title: title, subtitle: subtitle) {
                EngLogsBody(spec: spec, env: env, scrollHeight: nil)
            }
        }
    }
}

private struct EngLogsBody: View {
    @Environment(\.vesperTheme) private var theme

    let spec: ChatLogsSpec
    let env: ChatRichBlockEnv
    /// The height rows scroll at in the card; nil in the lightbox, which scrolls itself.
    let scrollHeight: CGFloat?

    private var store: ChatRichBlockStateStore { .shared }

    private var hidden: Set<String> {
        guard case .array(let items)? = store.value(env, "hidden") else { return [] }
        return Set(items.compactMap(\.stringValue))
    }

    var body: some View {
        let p = theme.palette
        let query = store.string(env, "query")
        let visible = spec.visibleIndices(hidden: hidden, query: query.wrappedValue)
        VStack(alignment: .leading, spacing: 0) {
            toolbar(query: query)
            Rectangle().fill(p.rowBorder).frame(height: 1)
            if visible.isEmpty {
                Text("No lines match.")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.tertiaryText)
                    .padding(12)
            } else if let scrollHeight, visible.count > 14 {
                ScrollView(.vertical) {
                    LazyVStack(alignment: .leading, spacing: 0) { rows(visible) }
                        .padding(.vertical, 4)
                }
                .frame(height: scrollHeight)
            } else if scrollHeight == nil {
                // The lightbox's own scroll view holds these; lazy rows keep a long log quick to
                // open and to search.
                LazyVStack(alignment: .leading, spacing: 0) { rows(visible) }
                    .padding(.vertical, 4)
            } else {
                VStack(alignment: .leading, spacing: 0) { rows(visible) }
                    .padding(.vertical, 4)
            }
        }
    }

    private func toolbar(query: Binding<String>) -> some View {
        let p = theme.palette
        let hidden = hidden
        return HStack(spacing: 8) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 5) {
                    ForEach(spec.levelCounts(), id: \.key) { item in
                        let isHidden = hidden.contains(item.key)
                        let color = levelColor(item.level)
                        Button {
                            var next = hidden
                            if isHidden { next.remove(item.key) } else { next.insert(item.key) }
                            store.set(env, "hidden", .array(next.sorted().map { .string($0) }))
                        } label: {
                            HStack(spacing: 4) {
                                Text(item.label)
                                    .font(.system(size: theme.pointSize(.micro), weight: .bold, design: .monospaced))
                                Text("\(item.count)")
                                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            }
                            .foregroundStyle(isHidden ? p.tertiaryText : color)
                            .strikethrough(isHidden)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 3)
                            .background(isHidden ? Color.clear : color.opacity(theme.mode == .dark ? 0.2 : 0.12), in: Capsule())
                            .overlay(Capsule().stroke(isHidden ? p.border : .clear))
                        }
                        .buttonStyle(.plain)
                        .help(isHidden ? "Show \(item.label) lines" : "Hide \(item.label) lines")
                        .accessibilityLabel("\(item.label), \(item.count) lines")
                        .accessibilityValue(isHidden ? "hidden" : "shown")
                    }
                }
            }
            HStack(spacing: 4) {
                Image(systemName: "magnifyingglass")
                    .imageScale(.small)
                    .foregroundStyle(p.tertiaryText)
                TextField("Search", text: query)
                    .textFieldStyle(.plain)
                    .font(.system(size: theme.pointSize(.small)))
                    .frame(width: 130)
                if !query.wrappedValue.isEmpty {
                    Button { query.wrappedValue = "" } label: {
                        Image(systemName: "xmark.circle.fill")
                            .imageScale(.small)
                            .foregroundStyle(p.tertiaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Clear search")
                    .accessibilityLabel("Clear search")
                }
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
    }

    @ViewBuilder
    private func rows(_ visible: [Int]) -> some View {
        let p = theme.palette
        let mono = theme.pointSize(.mono) - 1
        let timeChars = spec.lines.compactMap { $0.time?.count }.max() ?? 0
        let timeWidth = CGFloat(timeChars) * mono * 0.62 + 2
        let hasSource = spec.lines.contains { $0.source != nil }
        ForEach(visible, id: \.self) { index in
            let line = spec.lines[index]
            let isError = line.level == .error || line.level == .fatal
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                if timeChars > 0 {
                    Text(line.time ?? "")
                        .font(.system(size: mono, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                        .frame(width: timeWidth, alignment: .leading)
                }
                Group {
                    if let level = line.level {
                        let color = levelColor(level)
                        Text(level.label())
                            .font(.system(size: theme.pointSize(.micro), weight: .bold, design: .monospaced))
                            .foregroundStyle(color)
                            .padding(.vertical, 1)
                            .frame(width: 46)
                            .background(color.opacity(theme.mode == .dark ? 0.2 : 0.12), in: RoundedRectangle(cornerRadius: 3))
                    } else {
                        Color.clear.frame(width: 46, height: 1)
                    }
                }
                if hasSource {
                    Text(line.source ?? "")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                        .frame(maxWidth: 90, alignment: .leading)
                }
                Text(line.message)
                    .font(.system(size: mono, design: .monospaced))
                    .foregroundStyle(p.text)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 3)
            .background(isError ? EngColors.fail(theme).opacity(theme.mode == .dark ? 0.1 : 0.06) : .clear)
        }
    }

    private func levelColor(_ level: RbLogLevel?) -> Color {
        switch level {
        case .error, .fatal: EngColors.fail(theme)
        case .warn: EngColors.warn(theme)
        case .info: theme.palette.accent
        case .debug: theme.palette.secondaryText
        case .trace, nil: theme.palette.tertiaryText
        }
    }
}

// MARK: - cron

struct ChatCronCardView: View {
    @Environment(\.vesperTheme) private var theme

    let spec: ChatCronSpec
    let env: ChatRichBlockEnv

    private var subtitle: String {
        if let name = spec.timezone {
            if spec.hasUnknownTimeZone { return "Unknown time zone \(name); times in \(TimeZone.current.identifier)" }
            return "Times in \(name)"
        }
        return "Times in \(TimeZone.current.identifier) (your time zone)"
    }

    var body: some View {
        let p = theme.palette
        let zone = spec.timeZone()
        ChatVizCard(
            icon: ChatRichBlockKind.cron.symbol,
            title: spec.title ?? ChatRichBlockKind.cron.displayName,
            subtitle: subtitle
        ) {
            // Relative times ("in 3 h") stay true while the chat stays open.
            TimelineView(.periodic(from: .now, by: 30)) { timeline in
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(spec.entries.enumerated()), id: \.offset) { index, entry in
                        if index > 0 { Rectangle().fill(p.rowBorder).frame(height: 1) }
                        // Computed here, once per tick: the row's body also reruns on every
                        // write to the shared state store.
                        let runs = entry.parsed?.nextRuns(after: timeline.date, count: 5, timeZone: zone) ?? []
                        EngCronRow(entry: entry, index: index, env: env, now: timeline.date, zone: zone, runs: runs)
                    }
                }
            }
        }
    }
}

private struct EngCronRow: View {
    @Environment(\.vesperTheme) private var theme

    let entry: RbCronEntry
    let index: Int
    let env: ChatRichBlockEnv
    let now: Date
    let zone: TimeZone
    /// The schedule's next runs after `now`.
    let runs: [Date]

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 5) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(entry.heading())
                    .font(.system(size: theme.pointSize(.body), weight: .semibold, design: entry.label == nil && entry.command != nil ? .monospaced : .default))
                    .foregroundStyle(p.text)
                    .lineLimit(2)
                Spacer(minLength: 8)
                Text(entry.schedule)
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(p.secondaryText)
                    .textSelection(.enabled)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 4))
                    .overlay(RoundedRectangle(cornerRadius: 4).stroke(p.rowBorder))
            }
            if let error = entry.error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(EngColors.fail(theme))
            } else if let description = entry.description() {
                Text(description)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            }
            if entry.label != nil, let command = entry.command {
                Text(command)
                    .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                    .foregroundStyle(p.text)
                    .textSelection(.enabled)
                    .lineLimit(3)
            }
            if let schedule = entry.parsed {
                nextRuns(schedule)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func nextRuns(_ schedule: RbCronSchedule) -> some View {
        let p = theme.palette
        let expanded = ChatRichBlockStateStore.shared.bool(env, "cron.\(index).runs")
        if schedule.isReboot {
            Text("Runs once each time the machine starts.")
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.tertiaryText)
        } else if let first = runs.first {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Image(systemName: "clock")
                    .imageScale(.small)
                    .foregroundStyle(p.tertiaryText)
                    .accessibilityHidden(true)
                Text("Next run \(rbCronRelativeText(seconds: first.timeIntervalSince(now)))")
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.text)
                Text(ChatCronSpec.absoluteText(first, timeZone: zone, now: now))
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(p.secondaryText)
                Spacer(minLength: 8)
                if runs.count > 1 {
                    Button {
                        expanded.wrappedValue.toggle()
                    } label: {
                        HStack(spacing: 3) {
                            Text("Next \(runs.count)")
                            Image(systemName: expanded.wrappedValue ? "chevron.up" : "chevron.down")
                                .font(.system(size: 8, weight: .semibold))
                        }
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                    }
                    .buttonStyle(.plain)
                    .help(expanded.wrappedValue ? "Hide the next runs" : "Show the next \(runs.count) runs")
                }
            }
            if expanded.wrappedValue {
                VStack(alignment: .leading, spacing: 3) {
                    ForEach(runs, id: \.self) { run in
                        HStack(spacing: 10) {
                            Text(ChatCronSpec.absoluteText(run, timeZone: zone, now: now))
                                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                .foregroundStyle(p.text)
                            Text(rbCronRelativeText(seconds: run.timeIntervalSince(now)))
                                .font(.system(size: theme.pointSize(.small)))
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                }
                .padding(.leading, 20)
            }
        } else {
            Text("No upcoming runs: this schedule never matches a real date.")
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.tertiaryText)
        }
    }
}

// MARK: - code-tour

struct ChatCodeTourCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatCodeTourSpec
    let env: ChatRichBlockEnv

    @State private var tokens: [[CodeToken]]?

    /// Taller code than this scrolls, following the current step.
    private static let maxCodeHeight: CGFloat = 360

    var body: some View {
        let p = theme.palette
        let stepBinding = ChatRichBlockStateStore.shared.int(env, "step", default: 0)
        let current = min(max(0, stepBinding.wrappedValue), spec.steps.count - 1)
        let step = spec.steps[current]
        ChatVizCard(
            icon: ChatRichBlockKind.codeTour.symbol,
            title: spec.title ?? ChatRichBlockKind.codeTour.displayName
        ) {
            EngHeaderIconButton(symbol: "doc.on.doc", help: "Copy code") {
                context.copyToClipboard(spec.code)
                context.showToast(ToastItemModel(id: "codetour.copy", title: "Copied code", tone: .success))
            }
        } content: {
            VStack(alignment: .leading, spacing: 0) {
                if spec.file != nil || spec.language != nil {
                    HStack(spacing: 8) {
                        if let file = spec.file {
                            Text(file)
                                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                .foregroundStyle(p.secondaryText)
                                .lineLimit(1)
                                .truncationMode(.head)
                                .textSelection(.enabled)
                        }
                        Spacer(minLength: 8)
                        if let language = spec.language {
                            EngTagPill(text: language, color: p.secondaryText)
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 6)
                    Rectangle().fill(p.rowBorder).frame(height: 1)
                }
                code(step: step, current: current)
                Rectangle().fill(p.rowBorder).frame(height: 1)
                MarkdownView(markdown: step.note, textStyle: .chat, chat: true)
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Rectangle().fill(p.rowBorder).frame(height: 1)
                controls(step: stepBinding, current: current)
            }
        }
        .task(id: spec.code) {
            guard tokens == nil, let language = spec.language else { return }
            tokens = await CodeHighlighter.shared.highlight(spec.code, language: language)
        }
    }

    @ViewBuilder
    private func code(step: RbCodeTourStep, current: Int) -> some View {
        let lines = spec.codeLines()
        let lineHeight = theme.pointSize(.mono) * 1.45 + 2
        if CGFloat(lines.count) * lineHeight > Self.maxCodeHeight {
            ScrollViewReader { proxy in
                ScrollView(.vertical) {
                    codeLines(lines, step: step)
                }
                .frame(height: Self.maxCodeHeight)
                .onAppear { proxy.scrollTo(step.lines.lowerBound, anchor: UnitPoint(x: 0, y: 0.3)) }
                .onChange(of: current) {
                    withAnimation(.easeInOut(duration: 0.25)) {
                        proxy.scrollTo(spec.steps[current].lines.lowerBound, anchor: UnitPoint(x: 0, y: 0.3))
                    }
                }
            }
        } else {
            codeLines(lines, step: step)
        }
    }

    private func codeLines(_ lines: [String], step: RbCodeTourStep) -> some View {
        let p = theme.palette
        let gutter = CGFloat(String(spec.endLine()).count) * theme.pointSize(.micro) * 0.65 + 4
        return VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(lines.enumerated()), id: \.offset) { offset, line in
                let number = Int(spec.startLine) + offset
                let inStep = step.lines.contains(number)
                HStack(alignment: .firstTextBaseline, spacing: 10) {
                    Text("\(number)")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(inStep ? p.accent : p.tertiaryText)
                        .frame(width: gutter, alignment: .trailing)
                    Text(lineText(line, offset: offset))
                        .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                        .opacity(inStep ? 1 : 0.5)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 1)
                .background(inStep ? p.accent.opacity(theme.mode == .dark ? 0.16 : 0.1) : .clear)
                .overlay(alignment: .leading) {
                    if inStep { Rectangle().fill(p.accent).frame(width: 2) }
                }
                .id(number)
            }
        }
        .padding(.vertical, 8)
        .animation(.easeOut(duration: 0.15), value: step)
    }

    /// A line in the highlighter's colors once they arrive, plain until then.
    private func lineText(_ line: String, offset: Int) -> AttributedString {
        let isDark = theme.mode == .dark
        guard let tokens, offset < tokens.count, !tokens[offset].isEmpty else {
            var plain = AttributedString(line.isEmpty ? " " : line)
            plain.foregroundColor = theme.palette.text
            return plain
        }
        var out = AttributedString()
        for token in tokens[offset] {
            var part = AttributedString(token.content)
            part.foregroundColor = (isDark ? token.dark : token.light).flatMap(Color.init(hex:)) ?? theme.palette.text
            out += part
        }
        return out
    }

    private func controls(step: Binding<Int>, current: Int) -> some View {
        let p = theme.palette
        return HStack(spacing: 10) {
            Button {
                step.wrappedValue = current - 1
            } label: {
                Label("Previous", systemImage: "chevron.left")
            }
            .buttonStyle(.vesper(.outline))
            .disabled(current == 0)
            .help("Previous step")
            HStack(spacing: 5) {
                ForEach(spec.steps.indices, id: \.self) { index in
                    Button {
                        step.wrappedValue = index
                    } label: {
                        Circle()
                            .fill(index == current ? p.accent : p.border)
                            .frame(width: 7, height: 7)
                            .padding(2)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .help("Step \(index + 1)")
                    .accessibilityLabel("Step \(index + 1)")
                    .accessibilityAddTraits(index == current ? .isSelected : [])
                }
            }
            Text(spec.stepCaption(index: Int64(current)))
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.secondaryText)
            Spacer(minLength: 8)
            Button {
                step.wrappedValue = current + 1
            } label: {
                Label("Next", systemImage: "chevron.right")
                    .labelStyle(.titleAndIcon)
            }
            .buttonStyle(.vesper(.outline))
            .disabled(current >= spec.steps.count - 1)
            .help("Next step")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
    }
}

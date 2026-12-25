import Charts
import SwiftUI
import VesperCore

// MARK: - Composed Layout (` ```ui ` replies)

/// A ` ```ui ` reply. Rust lowers the layout (`rbUiLower`) and decides everything about what
/// shows; this view only draws the parts and hands control changes back as new values, which
/// lowers the layout again. Pictures load through the reply's link previews
/// (`ChatLinkPreviewStore`), never from the URLs a reply names.
struct ChatComposedLayoutView: View {
    let source: String
    /// Whether a layout that doesn't parse yet may be a reply still arriving.
    var mayBeStreaming: Bool = false

    @State private var values: [String: Double] = [:]

    var body: some View {
        switch lowered {
        case .success(let tree) where !tree.nodes.isEmpty:
            ComposedNodeView(tree: tree, index: 0, actions: actions)
                .frame(maxWidth: .infinity, alignment: .leading)
        case .success:
            EmptyView()
        case .failure(let error):
            ChatInvalidBlockCardView(kind: "ui", error: error.description, source: source)
        }
    }

    private var lowered: Result<RbUiTree, ComposedLayoutError> {
        let changes = values.map { RbUiValue(name: $0.key, value: $0.value) }
        do {
            return .success(try rbUiLower(source: source, values: changes, streaming: false))
        } catch {
            if mayBeStreaming,
               let partial = try? rbUiLower(source: source, values: changes, streaming: true) {
                return .success(partial)
            }
            return .failure(ComposedLayoutError(error))
        }
    }

    private var actions: ComposedActions {
        ComposedActions(
            set: { name, value in values[name] = value },
            reset: { values.removeAll() }
        )
    }
}

struct ComposedLayoutError: Error, CustomStringConvertible {
    let description: String

    init(_ error: Error) {
        if case RbError.Invalid(let message) = error {
            description = message
        } else {
            description = "This layout couldn't be shown."
        }
    }
}

/// How a part reports a control change back to its layout.
struct ComposedActions {
    let set: (String, Double) -> Void
    let reset: () -> Void
}

/// Text styling a `Text`, `Caption` or `Quote` part applies to the prose inside it.
struct ComposedTextStyle {
    var font: Font = .body
    var color: Color = .primary
    var alignment: TextAlignment = .leading
    var italic = false
}

extension EnvironmentValues {
    @Entry var composedTextStyle: ComposedTextStyle? = nil
}

// MARK: - Palette

extension RbUiTone {
    var color: Color {
        switch self {
        case .neutral: .secondary
        case .accent: .purple
        case .info: .blue
        case .success: .green
        case .warning: .orange
        case .danger: .red
        }
    }
}

private extension RbUiAlign {
    var horizontal: HorizontalAlignment {
        switch self {
        case .center: .center
        case .end: .trailing
        case .fill, .start: .leading
        }
    }

    var frame: Alignment {
        switch self {
        case .center: .center
        case .end: .trailing
        case .fill, .start: .leading
        }
    }

    var text: TextAlignment {
        switch self {
        case .center: .center
        case .end: .trailing
        case .fill, .start: .leading
        }
    }
}

private struct ComposedSurface: ViewModifier {
    let surface: RbUiSurface
    let tone: RbUiTone?

    func body(content: Content) -> some View {
        let line = tone?.color ?? Color(.separator)
        switch surface {
        case .plain:
            content
        case .sunken:
            content.background(Color.secondary.opacity(0.1), in: RoundedRectangle(cornerRadius: 10))
        case .outline:
            content.overlay(RoundedRectangle(cornerRadius: 10).stroke(line, lineWidth: 1))
        case .raised:
            content
                .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(line.opacity(tone == nil ? 0.5 : 1), lineWidth: 1))
        }
    }
}

// MARK: - Columns

/// Up to `maxColumns` equal columns, as many as fit at `minColumnWidth`, wrapping into rows.
private struct ComposedColumns: Layout {
    let maxColumns: Int
    let minColumnWidth: CGFloat
    let spacing: CGFloat

    private func columns(for width: CGFloat, count: Int) -> Int {
        let fit = Int(((width + spacing) / (minColumnWidth + spacing)).rounded(.down))
        return max(1, min(maxColumns, fit, max(count, 1)))
    }

    private func metrics(_ proposal: ProposedViewSize, _ subviews: Subviews) -> (width: CGFloat, column: CGFloat, rows: [[Int]], heights: [CGFloat]) {
        let width = proposal.width ?? 320
        let cols = columns(for: width, count: subviews.count)
        let column = max(1, (width - spacing * CGFloat(cols - 1)) / CGFloat(cols))
        let rows = stride(from: 0, to: subviews.count, by: cols).map { Array($0..<min($0 + cols, subviews.count)) }
        let heights = rows.map { row in
            row.map { subviews[$0].sizeThatFits(ProposedViewSize(width: column, height: nil)).height }.max() ?? 0
        }
        return (width, column, rows, heights)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let m = metrics(proposal, subviews)
        let height = m.heights.reduce(0, +) + spacing * CGFloat(max(m.rows.count - 1, 0))
        return CGSize(width: m.width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let m = metrics(ProposedViewSize(width: bounds.width, height: nil), subviews)
        var y = bounds.minY
        for (row, height) in zip(m.rows, m.heights) {
            var x = bounds.minX
            for index in row {
                subviews[index].place(
                    at: CGPoint(x: x, y: y),
                    proposal: ProposedViewSize(width: m.column, height: nil)
                )
                x += m.column + spacing
            }
            y += height + spacing
        }
    }
}

// MARK: - Node

private struct ComposedNodeView: View {
    let tree: RbUiTree
    let index: Int
    let actions: ComposedActions

    @Environment(\.composedTextStyle) private var textStyle
    @Environment(\.horizontalSizeClass) private var sizeClass

    private var node: RbUiNode { tree.nodes[index] }

    private var children: some View {
        ForEach(Array(node.children.enumerated()), id: \.offset) { _, child in
            AnyView(ComposedNodeView(tree: tree, index: Int(child), actions: actions))
        }
    }

    var body: some View {
        switch node.part {
        case .column(let gap, let padding, let surface, let tone, let align, _):
            VStack(alignment: align.horizontal, spacing: CGFloat(gap)) { children }
                .frame(maxWidth: .infinity, alignment: align.frame)
                .padding(CGFloat(padding))
                .modifier(ComposedSurface(surface: surface, tone: tone))

        case .flow(let maxColumns, let minColumnWidth, let gap, let padding, let surface, let tone, _, _):
            // The minimum is set for desktop type; a phone's narrower type fits a little more.
            let minimum = CGFloat(minColumnWidth) * (sizeClass == .compact ? 0.82 : 1)
            ComposedColumns(maxColumns: Int(maxColumns), minColumnWidth: minimum, spacing: CGFloat(gap)) {
                children
            }
            .padding(CGFloat(padding))
            .modifier(ComposedSurface(surface: surface, tone: tone))

        case .card(let title, let surface, let tone):
            VStack(alignment: .leading, spacing: 8) {
                if let title {
                    Text(title).font(.system(size: 15, weight: .semibold))
                }
                children
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(12)
            .modifier(ComposedSurface(surface: surface, tone: tone))

        case .section(let title, let subtitle):
            VStack(alignment: .leading, spacing: 8) {
                if let title {
                    Text(title).font(.headline)
                }
                if let subtitle {
                    Text(subtitle).font(.subheadline).foregroundStyle(.secondary)
                }
                children
            }
            .frame(maxWidth: .infinity, alignment: .leading)

        case .text(let size, let weight, let align, let tone):
            VStack(alignment: align.horizontal, spacing: 4) { children }
                .frame(maxWidth: .infinity, alignment: align.frame)
                .environment(\.composedTextStyle, ComposedTextStyle(
                    font: font(size, weight),
                    color: tone?.color ?? .primary,
                    alignment: align.text
                ))

        case .quote(let cite, let tone):
            HStack(alignment: .top, spacing: 10) {
                RoundedRectangle(cornerRadius: 1.5)
                    .fill(tone?.color ?? .purple)
                    .frame(width: 3)
                VStack(alignment: .leading, spacing: 4) {
                    children
                    if let cite {
                        Text("— \(cite)").font(.footnote).foregroundStyle(.secondary)
                    }
                }
                .environment(\.composedTextStyle, ComposedTextStyle(italic: true))
            }
            .fixedSize(horizontal: false, vertical: true)

        case .caption:
            VStack(alignment: .leading, spacing: 4) { children }
                .environment(\.composedTextStyle, ComposedTextStyle(font: .footnote, color: .secondary))

        case .callout(let icon, let tone):
            HStack(alignment: .top, spacing: 10) {
                Image(systemName: symbol(icon))
                    .foregroundStyle(tone.color)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 4) { children }
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(10)
            .background(tone.color.opacity(0.1), in: RoundedRectangle(cornerRadius: 10))

        case .prose(let markdown):
            ComposedProseView(markdown: markdown, style: textStyle)

        case .badge(let label, let tone):
            Text(label)
                .font(.caption2.weight(.semibold))
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .foregroundStyle(tone?.color ?? .secondary)
                .background((tone?.color ?? .secondary).opacity(0.15), in: Capsule())

        case .divider:
            Divider()

        case .tabs(let labels):
            ComposedTabsView(labels: labels, tree: tree, tabs: node.children.map(Int.init), actions: actions)

        case .picture(let picture, let caption, let shared):
            VStack(alignment: .leading, spacing: 4) {
                if shared {
                    ChatFramedPicture(picture)
                } else if picture.frame.ratio < 1 {
                    // Tall frames never grow past a portrait card.
                    ChatFramedPicture(picture)
                        .frame(maxWidth: CGFloat(picture.frame.ratio) * 280)
                } else {
                    ChatFramedPicture(picture)
                        .frame(maxWidth: 480)
                }
                if let caption {
                    Text(caption).font(.caption).foregroundStyle(.secondary)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)

        case .template(let template):
            ComposedTemplateView(template: template)

        case .metric(let label, let value):
            VStack(alignment: .leading, spacing: 2) {
                Text(label).font(.footnote).foregroundStyle(.secondary)
                Text(value ?? "Unavailable")
                    .font(value == nil ? .body : .title.weight(.semibold))
                    .foregroundStyle(value == nil ? .secondary : .primary)
                    .monospacedDigit()
            }
            .accessibilityElement(children: .combine)

        case .rating(let label, let value, let max):
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text(label).font(.footnote).foregroundStyle(.secondary)
                    Spacer()
                    Text("\(rbFormatNumber(value: value)) / \(rbFormatNumber(value: max))")
                        .font(.subheadline.weight(.semibold))
                }
                ProgressView(value: Swift.min(Swift.max(value / max, 0), 1))
                    .tint(.purple)
            }
            .accessibilityElement(children: .combine)

        case .slider(let control):
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text(control.label).font(.footnote).foregroundStyle(.secondary)
                    Spacer()
                    Text(control.display).font(.subheadline.weight(.semibold)).monospacedDigit()
                }
                Slider(
                    value: Binding(get: { control.value }, set: { actions.set(control.bind, $0) }),
                    in: control.min...control.max,
                    step: control.step
                )
                .tint(.purple)
                .accessibilityLabel(control.label)
                .accessibilityValue(control.display)
            }

        case .stepper(let control):
            HStack {
                Text(control.label).font(.footnote).foregroundStyle(.secondary)
                Spacer()
                Button {
                    if let next = control.decrement { actions.set(control.bind, next) }
                } label: {
                    Image(systemName: "minus.circle")
                }
                .disabled(control.decrement == nil)
                .accessibilityLabel("Decrease \(control.label)")
                Text(control.display)
                    .font(.subheadline.weight(.semibold))
                    .monospacedDigit()
                    .frame(minWidth: 36)
                Button {
                    if let next = control.increment { actions.set(control.bind, next) }
                } label: {
                    Image(systemName: "plus.circle")
                }
                .disabled(control.increment == nil)
                .accessibilityLabel("Increase \(control.label)")
            }
            .buttonStyle(.borderless)

        case .toggle(let label, let bind, let on):
            Toggle(isOn: Binding(get: { on }, set: { actions.set(bind, $0 ? 1 : 0) })) {
                Text(label).font(.footnote).foregroundStyle(.secondary)
            }
            .tint(.purple)

        case .choice(let label, let bind, let options, let selected):
            VStack(alignment: .leading, spacing: 6) {
                Text(label).font(.footnote).foregroundStyle(.secondary)
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(Array(options.enumerated()), id: \.offset) { _, option in
                            let isSelected = option.value == selected
                            Button {
                                actions.set(bind, option.value)
                            } label: {
                                Text(option.label)
                                    .font(.subheadline)
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 6)
                                    .background(
                                        isSelected ? Color.purple.opacity(0.18) : Color.secondary.opacity(0.1),
                                        in: Capsule()
                                    )
                            }
                            .buttonStyle(.plain)
                            .accessibilityAddTraits(isSelected ? .isSelected : [])
                        }
                    }
                }
            }

        case .reset(let label):
            Button(label, action: actions.reset)
                .font(.subheadline)
                .buttonStyle(.borderless)

        case .visual(let fence, let source):
            ComposedVisualView(fence: fence, source: source)

        case .weather(let weather):
            ComposedWeatherView(weather: weather)

        case .tracks(let title, let tracks, let link):
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.subheadline.weight(.semibold))
                if tracks.isEmpty {
                    Text("Track list unavailable").font(.footnote).foregroundStyle(.secondary)
                }
                ForEach(Array(tracks.enumerated()), id: \.offset) { number, track in
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text("\(number + 1)").font(.footnote.monospacedDigit()).foregroundStyle(.secondary)
                        Text(track).font(.subheadline)
                    }
                }
                if let link, let url = URL(string: link) {
                    Link("Apple Music ↗", destination: url).font(.footnote)
                }
            }

        case .notice(let text):
            Text(text)
                .font(.footnote)
                .foregroundStyle(.secondary)
        }
    }

    private func font(_ size: RbUiTextSize, _ weight: RbUiTextWeight) -> Font {
        let base: Font = switch size {
        case .title: .title2
        case .headline: .headline
        case .body: .body
        case .small: .footnote
        case .caption: .caption
        }
        return switch weight {
        case .regular: base
        case .medium: base.weight(.medium)
        case .semibold: base.weight(.semibold)
        case .bold: base.weight(.bold)
        }
    }

    private func symbol(_ icon: RbUiCalloutIcon) -> String {
        switch icon {
        case .info: "info.circle.fill"
        case .tip: "sparkles"
        case .warning: "exclamationmark.triangle.fill"
        case .success: "checkmark.circle.fill"
        case .umbrella: "umbrella.fill"
        }
    }
}

private struct ComposedProseView: View {
    let markdown: String
    let style: ComposedTextStyle?

    var body: some View {
        if let style {
            ChatRichMarkdownView(markdown: markdown, foreground: style.color, bodyFont: style.font)
                .italic(style.italic)
                .multilineTextAlignment(style.alignment)
        } else {
            ChatRichMarkdownView(markdown: markdown)
        }
    }
}

private struct ComposedTabsView: View {
    let labels: [String]
    let tree: RbUiTree
    let tabs: [Int]
    let actions: ComposedActions

    @State private var selection = 0

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Picker("Tab", selection: $selection) {
                ForEach(Array(labels.enumerated()), id: \.offset) { index, label in
                    Text(label).tag(index)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            if tabs.indices.contains(selection) {
                AnyView(ComposedNodeView(tree: tree, index: tabs[selection], actions: actions))
            }
        }
    }
}

/// A Chart, Timeline, Diagram, Map or Itinerary, drawn by the card the matching fence uses.
private struct ComposedVisualView: View {
    let fence: String
    let source: String

    var body: some View {
        switch ChatTranscriptLogic.visualSegment(fence: fence, source: source) {
        case .chart(let spec): ChatChartCardView(spec: spec)
        case .timeline(let spec): ChatTimelineCardView(spec: spec)
        case .graph(let spec): ChatGraphCardView(spec: spec)
        case .map(let spec): ChatMapCardView(spec: spec)
        case .richBlock(let block, _, _): ChatRichBlockFallbackView(block: block)
        case .invalidBlock(let kind, let error, let source): ChatInvalidBlockCardView(kind: kind, error: error, source: source)
        default: EmptyView()
        }
    }
}

// MARK: - Picture Templates

private struct ComposedTemplateView: View {
    let template: RbUiTemplate

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if template.style != .subject, let title = template.title {
                Text(title).font(.headline)
            }
            switch template.style {
            case .subject: subject
            case .gallery: gallery
            case .list: list
            case .shelf: shelf
            case .people: people
            case .compare: compare
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var frame: RbUiFrame { template.frame }
    private var tall: Bool { frame.ratio < 1 }

    @ViewBuilder
    private var subject: some View {
        if let item = template.items.first {
            let hasPicture = !item.pictures.isEmpty
            if hasPicture && tall {
                HStack(alignment: .top, spacing: 14) {
                    ChatFramedPicture(spares: item.pictures, frame: frame).frame(width: 118)
                    details(item, prominent: true)
                }
            } else {
                VStack(alignment: .leading, spacing: 10) {
                    if hasPicture {
                        ChatFramedPicture(spares: item.pictures, frame: frame).frame(maxWidth: 420)
                    }
                    details(item, prominent: true)
                }
            }
        }
    }

    @ViewBuilder
    private var gallery: some View {
        let pictures = template.items.first?.pictures.filter { $0.url != nil || $0.pending } ?? []
        let shown = Array(pictures.prefix(4))
        let extra = pictures.count - shown.count
        if shown.count == 1, let only = shown.first {
            ChatFramedPicture(only, frame: frame)
        } else if !shown.isEmpty {
            LazyVGrid(columns: [GridItem(.flexible(), spacing: 6), GridItem(.flexible(), spacing: 6)], spacing: 6) {
                ForEach(Array(shown.enumerated()), id: \.offset) { index, picture in
                    ChatFramedPicture(picture, frame: frame, cornerRadius: 8)
                        .overlay {
                            if index == shown.count - 1 && extra > 0 {
                                ZStack {
                                    Color.black.opacity(0.45)
                                    Text("+\(extra)").font(.title3.weight(.semibold)).foregroundStyle(.white)
                                }
                                .clipShape(RoundedRectangle(cornerRadius: 8))
                                .allowsHitTesting(false)
                            }
                        }
                }
            }
        }
    }

    private var list: some View {
        VStack(alignment: .leading, spacing: 12) {
            ForEach(Array(template.items.enumerated()), id: \.offset) { _, item in
                HStack(alignment: .top, spacing: 12) {
                    if !item.pictures.isEmpty {
                        ChatFramedPicture(spares: item.pictures, frame: frame, cornerRadius: 8)
                            .frame(width: tall ? 56 : min(80 * CGFloat(frame.ratio), 112))
                    }
                    details(item, prominent: false)
                }
            }
        }
    }

    private var shelf: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(alignment: .top, spacing: 12) {
                ForEach(Array(template.items.enumerated()), id: \.offset) { _, item in
                    VStack(alignment: .leading, spacing: 4) {
                        ChatFramedPicture(spares: item.pictures, frame: frame, cornerRadius: 8)
                        Text(item.title).font(.footnote.weight(.semibold)).lineLimit(2)
                        if let subtitle = item.subtitle {
                            Text(subtitle).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                    }
                    .frame(width: tall ? 110 : 150)
                }
            }
        }
    }

    private var people: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(alignment: .top, spacing: 14) {
                ForEach(Array(template.items.enumerated()), id: \.offset) { _, item in
                    VStack(spacing: 4) {
                        ChatFramedPicture(spares: item.pictures, frame: frame, circular: true)
                            .frame(width: 72, height: 72)
                        Text(item.title).font(.footnote.weight(.semibold)).multilineTextAlignment(.center).lineLimit(2)
                        if let subtitle = item.subtitle {
                            Text(subtitle).font(.caption).foregroundStyle(.secondary).multilineTextAlignment(.center).lineLimit(2)
                        }
                    }
                    .frame(width: 92)
                }
            }
        }
    }

    private var compare: some View {
        let labels = template.items.flatMap { $0.facts.map(\.label) }.reduce(into: [String]()) { seen, label in
            if !seen.contains(label) { seen.append(label) }
        }
        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(alignment: .top, spacing: 12) {
                ForEach(Array(template.items.enumerated()), id: \.offset) { _, item in
                    VStack(alignment: .leading, spacing: 6) {
                        if !item.pictures.isEmpty {
                            ChatFramedPicture(spares: item.pictures, frame: frame, cornerRadius: 8)
                        }
                        Text(item.title).font(.subheadline.weight(.semibold))
                        if let subtitle = item.subtitle {
                            Text(subtitle).font(.caption).foregroundStyle(.secondary)
                        }
                        if let badge = item.badge { badgeView(badge) }
                        ForEach(labels, id: \.self) { label in
                            VStack(alignment: .leading, spacing: 1) {
                                Text(label).font(.caption2).foregroundStyle(.secondary)
                                Text(item.facts.first { $0.label == label }?.value ?? "—").font(.footnote)
                            }
                        }
                        if !item.markdown.isEmpty {
                            ChatRichMarkdownView(markdown: item.markdown, bodyFont: .footnote)
                        }
                    }
                    .frame(width: 160, alignment: .leading)
                    .padding(10)
                    .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
                }
            }
        }
    }

    private func details(_ item: RbUiItem, prominent: Bool) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            if !item.title.isEmpty {
                Text(item.title).font(prominent ? .title2.bold() : .subheadline.weight(.semibold))
            }
            if let subtitle = item.subtitle {
                Text(subtitle).font(prominent ? .subheadline : .footnote).foregroundStyle(.secondary)
            }
            if let badge = item.badge {
                badgeView(badge).padding(.vertical, 2)
            }
            if !item.facts.isEmpty {
                Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 4) {
                    ForEach(Array(item.facts.enumerated()), id: \.offset) { _, fact in
                        GridRow {
                            Text(fact.label).foregroundStyle(.secondary)
                            Text(fact.value)
                        }
                        .font(prominent ? .subheadline : .footnote)
                    }
                }
            }
            if !item.markdown.isEmpty {
                ChatRichMarkdownView(markdown: item.markdown, bodyFont: prominent ? .body : .footnote)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func badgeView(_ label: String) -> some View {
        Text(label)
            .font(.caption2.weight(.semibold))
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .foregroundStyle(.purple)
            .background(Color.purple.opacity(0.15), in: Capsule())
    }
}

// MARK: - Weather

private struct ComposedWeatherView: View {
    let weather: RbUiWeather

    @State private var metric: RbUiWeatherMetric?
    @State private var fahrenheit: Bool?
    @State private var selected: Int?

    private var shownMetric: RbUiWeatherMetric { metric ?? weather.metrics.first ?? .temperature }
    private var useFahrenheit: Bool { fahrenheit ?? weather.fahrenheit }
    private var highlight: ClosedRange<Int>? {
        guard let start = weather.highlightStart, let end = weather.highlightEnd else { return nil }
        return Int(start)...Int(end)
    }

    private var current: Int {
        let fallback = highlight.map { ($0.lowerBound + $0.upperBound) / 2 } ?? 0
        return min(max(selected ?? fallback, 0), weather.hours.count - 1)
    }

    private func temperature(_ celsius: Double) -> Double {
        useFahrenheit ? celsius * 1.8 + 32 : celsius
    }

    var body: some View {
        let hour = weather.hours[current]
        VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(weather.place).font(.headline)
                Text([hour.day, hour.time].filter { !$0.isEmpty }.joined(separator: " · "))
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                Text("\(Int(temperature(hour.celsius).rounded()))°").font(.largeTitle.weight(.semibold))
                Text(hour.rain.map { "\(hour.condition) · \($0)% rain" } ?? hour.condition).font(.footnote)
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.blue.opacity(0.1), in: RoundedRectangle(cornerRadius: 12))
            .accessibilityElement(children: .combine)

            HStack {
                if weather.metrics.count > 1 {
                    Picker("Chart", selection: Binding(get: { shownMetric }, set: { metric = $0 })) {
                        ForEach(weather.metrics, id: \.self) { metric in
                            Text(metric == .temperature ? "Temperature" : "Rain chance").tag(metric)
                        }
                    }
                    .pickerStyle(.segmented)
                }
                Picker("Units", selection: Binding(get: { useFahrenheit }, set: { fahrenheit = $0 })) {
                    Text("°F").tag(true)
                    Text("°C").tag(false)
                }
                .pickerStyle(.segmented)
                .frame(maxWidth: 110)
            }

            Chart {
                if let highlight {
                    RectangleMark(
                        xStart: .value("Hour", Double(highlight.lowerBound) - 0.5),
                        xEnd: .value("Hour", Double(highlight.upperBound) + 0.5)
                    )
                    .foregroundStyle(Color.green.opacity(0.12))
                }
                ForEach(Array(weather.hours.enumerated()), id: \.offset) { index, hour in
                    if shownMetric == .precipitation {
                        BarMark(x: .value("Hour", Double(index)), y: .value("Rain chance", Double(hour.rain ?? 0)), width: .ratio(0.7))
                            .foregroundStyle(Color.blue)
                    } else {
                        LineMark(x: .value("Hour", Double(index)), y: .value("Temperature", temperature(hour.celsius).rounded()))
                            .interpolationMethod(.monotone)
                            .foregroundStyle(Color.orange)
                    }
                }
                RuleMark(x: .value("Hour", Double(current)))
                    .foregroundStyle(Color.secondary.opacity(0.4))
            }
            .chartXAxis {
                AxisMarks(values: Array(stride(from: 0, to: weather.hours.count, by: 3)).map(Double.init)) { value in
                    AxisGridLine()
                    AxisValueLabel {
                        if let raw = value.as(Double.self), weather.hours.indices.contains(Int(raw)) {
                            Text(weather.hours[Int(raw)].time)
                        }
                    }
                }
            }
            .chartYAxisLabel(shownMetric == .precipitation ? "%" : (useFahrenheit ? "°F" : "°C"))
            .chartXSelection(value: Binding(
                get: { selected.map(Double.init) },
                set: { selected = $0.map { Int($0.rounded()) } }
            ))
            .frame(height: 150)

            if let highlight {
                Text("\(weather.hours[highlight.lowerBound].time) – \(weather.hours[highlight.upperBound].time) · highlighted")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(.green)
            }
            HStack {
                Text("Local time · \(weather.zone)").font(.caption).foregroundStyle(.secondary)
                Spacer()
                Link("Open-Meteo ↗", destination: URL(string: "https://open-meteo.com/")!).font(.caption)
            }
        }
    }
}

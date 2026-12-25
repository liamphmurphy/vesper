import SwiftUI
import UIKit
import VesperCore

// MARK: - Rich Markdown Segment Renderer (Headings, Code Blocks, Blockquotes, Lists, Inline)

struct ChatRichMarkdownView: View {
    let markdown: String
    var foreground: Color = .primary
    var bodyFont: Font = .body

    /// Inside an assistant reply, Markdown images draw from the reply's link previews; elsewhere
    /// (a user bubble, a Knowledge page) they stay as their alt text.
    @Environment(\.chatReplyMessageId) private var replyMessageId

    var body: some View {
        let blocks = MarkdownParser.parse(markdown, chat: true).blocks
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in
                renderBlock(block)
            }
        }
    }

    private func renderBlock(_ block: MarkdownBlock, inBlockquote: Bool = false) -> AnyView {
        switch block {
        case .code(let info, let code):
            let lang = info.split(whereSeparator: \.isWhitespace).first.map(String.init) ?? ""
            return AnyView(
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text(lang.isEmpty ? "code" : lang)
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                        Spacer()
                        Button {
                            UIPasteboard.general.string = code
                        } label: {
                            Label("Copy", systemImage: "doc.on.doc")
                                .font(.caption2)
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(.secondary)
                    }
                    ScrollView(.horizontal, showsIndicators: false) {
                        Text(code)
                            .font(.caption.monospaced())
                            .foregroundStyle(.primary)
                            .textSelection(.enabled)
                    }
                }
                .padding(10)
                .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
            )

        case .heading(let level, let inlines):
            return AnyView(
                inlineText(inlines)
                    .font(level <= 1 ? .title3.bold() : (level == 2 ? .headline : .subheadline.bold()))
                    .foregroundStyle(inBlockquote ? Color.secondary : foreground)
                    .padding(.top, 2)
            )

        case .blockquote(let blocks):
            return AnyView(
                HStack(spacing: 8) {
                    RoundedRectangle(cornerRadius: 2)
                        .fill(Color.secondary.opacity(0.45))
                        .frame(width: 3)
                    VStack(alignment: .leading, spacing: 4) {
                        ForEach(Array(blocks.enumerated()), id: \.offset) { _, child in
                            renderBlock(child, inBlockquote: true)
                        }
                    }
                    .font(.callout)
                    .foregroundStyle(.secondary)
                }
                .padding(.vertical, 2)
            )

        case .paragraph(let inlines):
            let pictures = replyMessageId == nil ? [] : Self.images(in: inlines)
            let text = inlineText(pictures.isEmpty ? inlines : Self.withoutImages(inlines))
                .font(inBlockquote ? .callout : bodyFont)
                .foregroundStyle(inBlockquote ? Color.secondary : foreground)
                .textSelection(.enabled)
            if pictures.isEmpty {
                return AnyView(text)
            }
            let hasText = Self.withoutImages(inlines).contains { inline in
                if case .text(let raw) = inline { return !raw.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
                if case .lineBreak = inline { return false }
                return true
            }
            return AnyView(
                VStack(alignment: .leading, spacing: 6) {
                    if hasText { text }
                    ForEach(Array(pictures.enumerated()), id: \.offset) { _, picture in
                        ChatFramedPicture(urls: [picture.url], link: picture.url, title: picture.alt)
                            .frame(maxWidth: 480)
                    }
                }
            )

        case .list(let list):
            return AnyView(
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(Array(list.items.enumerated()), id: \.offset) { idx, item in
                        HStack(alignment: .firstTextBaseline, spacing: 6) {
                            Text(listMarker(for: item, ordered: list.ordered, index: list.start + idx))
                                .font(inBlockquote ? .callout : bodyFont)
                                .foregroundStyle(.secondary)
                            VStack(alignment: .leading, spacing: 4) {
                                ForEach(Array(item.blocks.enumerated()), id: \.offset) { _, child in
                                    renderBlock(child, inBlockquote: inBlockquote)
                                }
                            }
                        }
                    }
                }
            )

        case .table(let table):
            return AnyView(
                ScrollView(.horizontal, showsIndicators: false) {
                    Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 6) {
                        if !table.header.isEmpty {
                            GridRow {
                                ForEach(Array(table.header.enumerated()), id: \.offset) { colIdx, cell in
                                    Text(MarkdownTableExport.plainText(cell))
                                        .font(.caption.bold())
                                        .foregroundStyle(foreground)
                                        .gridColumnAlignment(tableAlignment(for: colIdx, in: table))
                                }
                            }
                            Divider()
                        }
                        ForEach(Array(table.rows.enumerated()), id: \.offset) { _, row in
                            GridRow {
                                ForEach(Array(row.enumerated()), id: \.offset) { colIdx, cell in
                                    Text(MarkdownTableExport.plainText(cell))
                                        .font(.caption)
                                        .foregroundStyle(foreground)
                                        .gridColumnAlignment(tableAlignment(for: colIdx, in: table))
                                }
                            }
                        }
                    }
                    .padding(8)
                }
                .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
            )

        case .math(let tex):
            return AnyView(
                ScrollView(.horizontal, showsIndicators: false) {
                    Text(tex)
                        .font(.callout.monospaced())
                        .foregroundStyle(foreground)
                        .textSelection(.enabled)
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
            )

        case .html(let html):
            return AnyView(
                Text(html)
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
            )

        case .thematicBreak:
            return AnyView(Divider())
        }
    }

    /// The https images a paragraph names, in order (only these can have a checked preview).
    private static func images(in inlines: [MarkdownInline]) -> [(url: String, alt: String)] {
        var found: [(url: String, alt: String)] = []
        func walk(_ inlines: [MarkdownInline]) {
            for inline in inlines {
                switch inline {
                case .image(let url, let alt, _) where url.lowercased().hasPrefix("https://"):
                    found.append((url, alt))
                case .emphasis(let children), .strong(let children), .strikethrough(let children):
                    walk(children)
                case .link(_, _, let children):
                    walk(children)
                default:
                    break
                }
            }
        }
        walk(inlines)
        return found
    }

    private static func withoutImages(_ inlines: [MarkdownInline]) -> [MarkdownInline] {
        inlines.compactMap { inline in
            switch inline {
            case .image(let url, _, _) where url.lowercased().hasPrefix("https://"):
                return nil
            case .emphasis(let children):
                return .emphasis(withoutImages(children))
            case .strong(let children):
                return .strong(withoutImages(children))
            case .strikethrough(let children):
                return .strikethrough(withoutImages(children))
            case .link(let url, let title, let children):
                return .link(url: url, title: title, withoutImages(children))
            default:
                return inline
            }
        }
    }

    private func listMarker(for item: MarkdownListItem, ordered: Bool, index: Int) -> String {
        if let checked = item.checked {
            return checked ? "☑︎" : "☐"
        }
        return ordered ? "\(index)." : "•"
    }

    private func tableAlignment(for column: Int, in table: MarkdownTable) -> HorizontalAlignment {
        guard column < table.alignments.count, let alignment = table.alignments[column] else {
            return .leading
        }
        switch alignment {
        case .left: return .leading
        case .center: return .center
        case .right: return .trailing
        }
    }

    private func inlineText(_ inlines: [MarkdownInline]) -> Text {
        var result = AttributedString()
        appendInlines(inlines, to: &result, attributes: AttributeContainer())
        return Text(result)
    }

    private func appendInlines(
        _ inlines: [MarkdownInline],
        to output: inout AttributedString,
        attributes: AttributeContainer
    ) {
        for inline in inlines {
            switch inline {
            case .text(let text):
                output.append(AttributedString(text, attributes: attributes))

            case .emphasis(let children):
                var next = attributes
                next.inlinePresentationIntent = (next.inlinePresentationIntent ?? []).union(.emphasized)
                appendInlines(children, to: &output, attributes: next)

            case .strong(let children):
                var next = attributes
                next.inlinePresentationIntent = (next.inlinePresentationIntent ?? []).union(.stronglyEmphasized)
                appendInlines(children, to: &output, attributes: next)

            case .strikethrough(let children):
                var next = attributes
                next.inlinePresentationIntent = (next.inlinePresentationIntent ?? []).union(.strikethrough)
                appendInlines(children, to: &output, attributes: next)

            case .code(let code):
                var next = attributes
                next.inlinePresentationIntent = (next.inlinePresentationIntent ?? []).union(.code)
                output.append(AttributedString(code, attributes: next))

            case .math(let tex):
                var next = attributes
                next.inlinePresentationIntent = (next.inlinePresentationIntent ?? []).union(.code)
                output.append(AttributedString(tex, attributes: next))

            case .link(let url, _, let children):
                var next = attributes
                if let safeURL = safeLinkURL(url) {
                    next.link = safeURL
                }
                if children.isEmpty {
                    output.append(AttributedString(url, attributes: next))
                } else {
                    appendInlines(children, to: &output, attributes: next)
                }

            case .image(let url, let alt, _):
                output.append(AttributedString(alt.isEmpty ? url : alt, attributes: attributes))

            case .lineBreak:
                output.append(AttributedString("\n", attributes: attributes))

            case .html(let html):
                output.append(AttributedString(html, attributes: attributes))

            case .footnoteReference(let number):
                output.append(AttributedString("[\(number)]", attributes: attributes))
            }
        }
    }

    private func safeLinkURL(_ raw: String) -> URL? {
        guard let url = URL(string: raw),
              let scheme = url.scheme?.lowercased(),
              scheme == "http" || scheme == "https" || scheme == "mailto" else {
            return nil
        }
        return url
    }
}

// MARK: - Diff Card

struct ChatDiffCardView: View {
    let spec: ChatDiffSpec

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "arrow.left.arrow.right.square")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Text(spec.title ?? spec.filename ?? "Diff")
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                Spacer()
                if spec.additions > 0 {
                    Text("+\(spec.additions)")
                        .font(.caption2.monospacedDigit().weight(.semibold))
                        .foregroundStyle(.green)
                }
                if spec.deletions > 0 {
                    Text("-\(spec.deletions)")
                        .font(.caption2.monospacedDigit().weight(.semibold))
                        .foregroundStyle(.red)
                }
            }

            ScrollView(.horizontal, showsIndicators: false) {
                VStack(alignment: .leading, spacing: 1) {
                    ForEach(spec.lines) { line in
                        HStack(spacing: 6) {
                            Text(linePrefix(line.kind))
                                .font(.caption2.monospaced())
                                .foregroundStyle(lineColor(line.kind))
                                .frame(width: 12)
                            Text(line.text)
                                .font(.caption.monospaced())
                                .foregroundStyle(line.kind == .hunkHeader ? .secondary : .primary)
                        }
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(lineBackground(line.kind))
                    }
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: 8))
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }

    private func linePrefix(_ kind: ChatDiffLineKind) -> String {
        switch kind {
        case .added: "+"
        case .removed: "-"
        case .hunkHeader: "@"
        case .context: " "
        }
    }

    private func lineColor(_ kind: ChatDiffLineKind) -> Color {
        switch kind {
        case .added: .green
        case .removed: .red
        case .hunkHeader: .blue
        case .context: .secondary
        }
    }

    private func lineBackground(_ kind: ChatDiffLineKind) -> Color {
        switch kind {
        case .added: Color.green.opacity(0.14)
        case .removed: Color.red.opacity(0.14)
        case .hunkHeader: Color.blue.opacity(0.08)
        case .context: Color.clear
        }
    }
}

// MARK: - Comparison Matrix Card

struct ChatCompareCardView: View {
    let spec: ChatCompareSpec

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let title = spec.title, !title.isEmpty {
                Text(title).font(.subheadline.weight(.semibold))
            }
            if let subtitle = spec.subtitle, !subtitle.isEmpty {
                Text(subtitle).font(.caption).foregroundStyle(.secondary)
            }

            ScrollView(.horizontal, showsIndicators: false) {
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 10) {
                        Text("Criterion")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                            .frame(width: 110, alignment: .leading)
                        ForEach(spec.options) { opt in
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 4) {
                                    Text(opt.name)
                                        .font(.caption.weight(.semibold))
                                    if opt.recommended {
                                        Image(systemName: "star.fill")
                                            .font(.caption2)
                                            .foregroundStyle(.orange)
                                    }
                                }
                                if let sub = opt.subtitle, !sub.isEmpty {
                                    Text(sub).font(.caption2).foregroundStyle(.secondary)
                                }
                            }
                            .frame(width: 120, alignment: .leading)
                        }
                    }
                    Divider()
                    ForEach(spec.criteria) { crit in
                        HStack(alignment: .top, spacing: 10) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(crit.name).font(.caption.weight(.medium))
                                if let w = crit.weight {
                                    Text("wt \(rbCompactNumber(value: w))")
                                        .font(.caption2)
                                        .foregroundStyle(.secondary)
                                }
                            }
                            .frame(width: 110, alignment: .leading)

                            ForEach(spec.options) { opt in
                                let isWinner = crit.winner == opt.id
                                let val = crit.values[opt.id] ?? "—"
                                let score = crit.scores[opt.id]
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(val)
                                        .font(.caption)
                                        .fontWeight(isWinner ? .semibold : .regular)
                                        .foregroundStyle(isWinner ? .green : .primary)
                                    if let score {
                                        Text("\(rbCompactNumber(value: score))/10")
                                            .font(.caption2.monospacedDigit())
                                            .foregroundStyle(.secondary)
                                    }
                                }
                                .frame(width: 120, alignment: .leading)
                            }
                        }
                        Divider()
                    }
                }
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }
}

// MARK: - Collapsible Tree Card

struct ChatTreeCardView: View {
    let spec: ChatTreeSpec
    @State private var expanded: Set<String> = []

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Label(spec.title ?? "Tree", systemImage: "list.bullet.indent")
                    .font(.subheadline.weight(.semibold))
                Spacer()
                Button(expanded.isEmpty ? "Expand All" : "Collapse") {
                    expanded = expanded.isEmpty ? spec.allExpandableIDs : []
                }
                .font(.caption2)
                .buttonStyle(.bordered)
                .controlSize(.mini)
            }

            VStack(alignment: .leading, spacing: 4) {
                ForEach(spec.roots) { node in
                    TreeNodeRow(node: node, depth: 0, expanded: $expanded)
                }
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        .onAppear {
            if expanded.isEmpty {
                expanded = Set(spec.roots.map(\.id))
            }
        }
    }
}

private struct TreeNodeRow: View {
    let node: ChatTreeNode
    let depth: Int
    @Binding var expanded: Set<String>

    private var isOpen: Bool { expanded.contains(node.id) }

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 5) {
                if !node.children.isEmpty {
                    Button {
                        if isOpen { expanded.remove(node.id) } else { expanded.insert(node.id) }
                    } label: {
                        Image(systemName: isOpen ? "chevron.down" : "chevron.right")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                            .frame(width: 12)
                    }
                    .buttonStyle(.plain)
                } else {
                    Spacer().frame(width: 12)
                }
                Image(systemName: node.isFolder ? "folder.fill" : "doc.text")
                    .font(.caption)
                    .foregroundStyle(node.isFolder ? .blue : .secondary)
                Text(node.label)
                    .font(.caption.monospaced())
                if let ann = node.annotation, !ann.isEmpty {
                    Text("— \(ann)")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
            .padding(.leading, CGFloat(depth) * 14)

            if isOpen {
                ForEach(node.children) { child in
                    TreeNodeRow(node: child, depth: depth + 1, expanded: $expanded)
                }
            }
        }
    }
}

// MARK: - Interactive Data Table Card

struct ChatDataTableCardView: View {
    let spec: ChatDataTableSpec

    @State private var query = ""
    @State private var sortKey: String?
    @State private var ascending = true

    var body: some View {
        let rows = spec.filteredAndSorted(query: query, sortKey: sortKey, ascending: ascending)
        VStack(alignment: .leading, spacing: 8) {
            if let title = spec.title, !title.isEmpty {
                Text(title).font(.subheadline.weight(.semibold))
            }
            if let subtitle = spec.subtitle, !subtitle.isEmpty {
                Text(subtitle).font(.caption).foregroundStyle(.secondary)
            }
            TextField("Filter rows…", text: $query)
                .font(.caption)
                .textFieldStyle(.roundedBorder)

            ScrollView(.horizontal, showsIndicators: false) {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 10) {
                        ForEach(spec.columns) { col in
                            Button {
                                if sortKey == col.key {
                                    ascending.toggle()
                                } else {
                                    sortKey = col.key
                                    ascending = true
                                }
                            } label: {
                                HStack(spacing: 3) {
                                    Text(col.label)
                                        .font(.caption.weight(.semibold))
                                    if sortKey == col.key {
                                        Image(systemName: ascending ? "chevron.up" : "chevron.down")
                                            .font(.caption2)
                                    }
                                }
                                .frame(minWidth: 84, alignment: .leading)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    Divider()
                    ForEach(Array(rows.prefix(50).enumerated()), id: \.offset) { _, row in
                        HStack(spacing: 10) {
                            ForEach(spec.columns) { col in
                                let val = row[col.key] ?? .empty
                                Text(val.formatted(for: col))
                                    .font(.caption.monospacedDigit())
                                    .frame(minWidth: 84, alignment: .leading)
                                    .lineLimit(2)
                            }
                        }
                        Divider()
                    }
                }
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }
}

// MARK: - Tabbed Code Group Card

struct ChatCodeGroupCardView: View {
    let spec: ChatCodeGroupSpec
    @State private var selectedTabId: Int?

    var body: some View {
        let active = spec.tabs.first(where: { $0.id == selectedTabId }) ?? spec.tabs.first
        VStack(alignment: .leading, spacing: 8) {
            if let title = spec.title, !title.isEmpty {
                Text(title).font(.subheadline.weight(.semibold))
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach(spec.tabs) { tab in
                        let isSelected = tab.id == active?.id
                        Button(tab.label) { selectedTabId = tab.id }
                            .font(.caption.weight(isSelected ? .semibold : .regular))
                            .buttonStyle(.bordered)
                            .tint(isSelected ? .accentColor : .secondary)
                            .controlSize(.mini)
                    }
                }
            }
            if let active {
                HStack {
                    if let lang = active.language, !lang.isEmpty {
                        Text(lang).font(.caption2.monospaced()).foregroundStyle(.secondary)
                    }
                    Spacer()
                    Button {
                        UIPasteboard.general.string = active.code
                    } label: {
                        Label("Copy", systemImage: "doc.on.doc").font(.caption2)
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(.secondary)
                }
                ScrollView(.horizontal, showsIndicators: false) {
                    VStack(alignment: .leading, spacing: 1) {
                        let lines = active.code.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
                        ForEach(Array(lines.enumerated()), id: \.offset) { idx, line in
                            let lineNo = idx + 1
                            let hi = active.highlightedLines.contains(lineNo)
                            HStack(spacing: 8) {
                                Text("\(lineNo)")
                                    .font(.caption2.monospacedDigit())
                                    .foregroundStyle(.tertiary)
                                    .frame(width: 24, alignment: .trailing)
                                Text(line)
                                    .font(.caption.monospaced())
                                    .textSelection(.enabled)
                            }
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(hi ? Color.accentColor.opacity(0.16) : Color.clear)
                        }
                    }
                }
                .padding(.vertical, 4)
                .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }
}

// MARK: - Key-Value Spec Card

struct ChatKVCardView: View {
    let spec: ChatKVSpec

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let title = spec.title, !title.isEmpty {
                Text(title).font(.subheadline.weight(.semibold))
            }
            if let subtitle = spec.subtitle, !subtitle.isEmpty {
                Text(subtitle).font(.caption).foregroundStyle(.secondary)
            }
            ForEach(spec.items) { item in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    if let tone = item.tone {
                        Circle()
                            .fill(ChatVizPalette.toneColor(tone))
                            .frame(width: 7, height: 7)
                    }
                    Text(item.key)
                        .font(.caption.weight(.medium))
                        .foregroundStyle(.secondary)
                    Spacer()
                    Text(item.value)
                        .font(item.mono ? .caption.monospaced() : .caption)
                        .multilineTextAlignment(.trailing)
                        .textSelection(.enabled)
                }
                if item.id != spec.items.last?.id {
                    Divider()
                }
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }
}

// MARK: - Collapsible JSON Tree Card

struct ChatJSONTreeCardView: View {
    let spec: ChatJSONTreeSpec

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Label(spec.title ?? "JSON", systemImage: "curlybraces")
                    .font(.subheadline.weight(.semibold))
                Spacer()
                Button {
                    UIPasteboard.general.string = spec.rawSource
                } label: {
                    Label("Copy", systemImage: "doc.on.doc").font(.caption2)
                }
                .buttonStyle(.plain)
                .foregroundStyle(.secondary)
            }
            JSONNodeView(node: spec.root, depth: 0)
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }
}

private struct JSONNodeView: View {
    let node: ChatJSONTreeNode
    let depth: Int
    @State private var expanded: Bool

    init(node: ChatJSONTreeNode, depth: Int) {
        self.node = node
        self.depth = depth
        _expanded = State(initialValue: depth < 2)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 4) {
                if node.isContainer {
                    Button {
                        expanded.toggle()
                    } label: {
                        Image(systemName: expanded ? "chevron.down" : "chevron.right")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                }
                if let key = node.key {
                    Text("\"\(key)\":")
                        .font(.caption.monospaced().weight(.medium))
                        .foregroundStyle(.indigo)
                }
                if node.isContainer {
                    Text(node.summaryBadge)
                        .font(.caption2.monospaced())
                        .foregroundStyle(.secondary)
                } else if let scalar = node.scalarDisplay {
                    Text(scalar)
                        .font(.caption.monospaced())
                        .foregroundStyle(node.kind == .string ? .green : (node.kind == .number ? .orange : .purple))
                        .textSelection(.enabled)
                }
            }
            .padding(.leading, CGFloat(depth) * 12)

            if node.isContainer && expanded {
                ForEach(node.children) { child in
                    JSONNodeView(node: child, depth: depth + 1)
                }
            }
        }
    }
}

// MARK: - HTTP Inspector Card

struct ChatHTTPCardView: View {
    let spec: ChatHTTPSpec
    @State private var showHeaders = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let title = spec.title, !title.isEmpty {
                Text(title).font(.subheadline.weight(.semibold))
            }
            HStack(spacing: 6) {
                Text(spec.method)
                    .font(.caption2.monospaced().weight(.bold))
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Color.accentColor.opacity(0.18), in: Capsule())
                    .foregroundStyle(Color.accentColor)
                if let status = spec.status {
                    let ok = (200..<300).contains(status)
                    Text("\(status)")
                        .font(.caption2.monospacedDigit().weight(.bold))
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background((ok ? Color.green : Color.red).opacity(0.18), in: Capsule())
                        .foregroundStyle(ok ? .green : .red)
                }
                if let ms = spec.durationMs {
                    Text("\(ms)ms")
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
                Spacer()
            }
            Text(spec.url)
                .font(.caption.monospaced())
                .textSelection(.enabled)

            if !spec.headers.isEmpty {
                DisclosureGroup("Headers (\(spec.headers.count))", isExpanded: $showHeaders) {
                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(spec.headers) { h in
                            Text("\(h.name): \(h.value)")
                                .font(.caption2.monospaced())
                                .foregroundStyle(.secondary)
                        }
                    }
                    .padding(.top, 4)
                }
                .font(.caption.weight(.medium))
            }

            if let json = spec.jsonBody {
                JSONNodeView(node: json, depth: 0)
                    .padding(8)
                    .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
            } else if let text = spec.textBody, !text.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    Text(text)
                        .font(.caption.monospaced())
                        .textSelection(.enabled)
                }
                .padding(8)
                .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }
}

// MARK: - Tabs & Details Cards

struct ChatTabsCardView: View {
    let spec: ChatTabsSpec
    @State private var selectedId: Int?

    var body: some View {
        let active = spec.tabs.first(where: { $0.id == selectedId }) ?? spec.tabs.first
        VStack(alignment: .leading, spacing: 8) {
            if let title = spec.title, !title.isEmpty {
                Text(title).font(.subheadline.weight(.semibold))
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach(spec.tabs) { tab in
                        let selected = tab.id == active?.id
                        Button(tab.label) { selectedId = tab.id }
                            .font(.caption.weight(selected ? .semibold : .regular))
                            .buttonStyle(.bordered)
                            .tint(selected ? .accentColor : .secondary)
                            .controlSize(.mini)
                    }
                }
            }
            if let active {
                ChatRichMarkdownView(markdown: active.body)
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }
}

struct ChatDetailsCardView: View {
    let spec: ChatDetailsSpec
    @State private var expanded: Bool

    init(spec: ChatDetailsSpec) {
        self.spec = spec
        _expanded = State(initialValue: spec.defaultOpen)
    }

    var body: some View {
        DisclosureGroup(spec.summary, isExpanded: $expanded) {
            ChatRichMarkdownView(markdown: spec.body)
                .padding(.top, 6)
        }
        .font(.subheadline.weight(.medium))
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }
}

// MARK: - Callout & Interactive Checklist Cards

struct ChatCalloutCardView: View {
    let callout: ChatCalloutBlock
    @State private var collapsed: Bool

    init(callout: ChatCalloutBlock) {
        self.callout = callout
        _collapsed = State(initialValue: callout.defaultCollapsed)
    }

    private var accent: Color {
        switch callout.kind {
        case .note: .blue
        case .tip: .green
        case .warning: .orange
        case .caveat: .yellow
        case .conflict: .red
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Image(systemName: callout.kind.systemImage)
                    .foregroundStyle(accent)
                Text(callout.title)
                    .font(.subheadline.weight(.semibold))
                Spacer()
                if callout.collapsible {
                    Button {
                        withAnimation { collapsed.toggle() }
                    } label: {
                        Image(systemName: collapsed ? "chevron.down" : "chevron.up")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                }
            }
            if !collapsed {
                ChatRichMarkdownView(markdown: callout.body)
            }
        }
        .padding(12)
        .background(accent.opacity(0.09), in: RoundedRectangle(cornerRadius: 12))
        .overlay(
            RoundedRectangle(cornerRadius: 12)
                .stroke(accent.opacity(0.3), lineWidth: 1)
        )
    }
}

struct ChatChecklistCardView: View {
    let chatId: String
    let messageId: String
    let checklist: ChatChecklistBlock
    let persistedState: [String: Bool]?
    let client: APIClient?

    @State private var localState: [Int: Bool] = [:]

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(checklist.items) { item in
                let checked = localState[item.index] ?? persistedState?[String(item.index)] ?? item.defaultChecked
                Button {
                    let next = !checked
                    localState[item.index] = next
                    Task { await persist(index: item.index, checked: next) }
                } label: {
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: checked ? "checkmark.square.fill" : "square")
                            .foregroundStyle(checked ? Color.accentColor : .secondary)
                        Text(item.text)
                            .font(.callout)
                            .strikethrough(checked)
                            .foregroundStyle(checked ? .secondary : .primary)
                            .multilineTextAlignment(.leading)
                        Spacer()
                    }
                    .padding(.leading, CGFloat(item.indentLevel) * 14)
                }
                .buttonStyle(.plain)
            }
        }
        .padding(10)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }

    private func persist(index: Int, checked: Bool) async {
        guard let client else { return }
        if let body = try? JSONSerialization.data(withJSONObject: ["index": index, "checked": checked]) {
            _ = try? await client.request("PATCH", "/api/v1/chats/\(chatId)/messages/\(messageId)/checklist", body: body)
        }
    }
}

// MARK: - Interactive Choices, Recommend, Gallery, Product

struct ChatChoicesCardView: View {
    let card: ChatChoicesCard
    let chosenOption: String?
    let disabled: Bool
    let onSelect: (String) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(card.question)
                .font(.subheadline.weight(.semibold))
            ForEach(card.options, id: \.label) { opt in
                let isChosen = chosenOption == opt.label
                Button {
                    onSelect(opt.label)
                } label: {
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(opt.label)
                                .font(.callout.weight(.medium))
                            if !opt.detail.isEmpty {
                                Text(opt.detail)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                        }
                        Spacer()
                        if isChosen {
                            Image(systemName: "checkmark.circle.fill")
                                .foregroundStyle(.green)
                        }
                    }
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        isChosen ? Color.green.opacity(0.12) : Color(.tertiarySystemBackground),
                        in: RoundedRectangle(cornerRadius: 10)
                    )
                }
                .buttonStyle(.plain)
                .disabled(disabled || chosenOption != nil)
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }
}

struct ChatRecommendCardsView: View {
    let cards: [ChatRecommendCard]

    @Environment(\.chatReplyMessageId) private var replyMessageId
    private var previews: ChatLinkPreviewStore { .shared }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(cards, id: \.url) { card in
                if let url = URL(string: card.url) {
                    let preview = previews.preview(messageId: replyMessageId, url: card.url)
                    Link(destination: url) {
                        HStack(spacing: 10) {
                            if replyMessageId != nil,
                               previews.resolve(messageId: replyMessageId, urls: [card.url]) != .unavailable {
                                ChatFramedPicture(urls: [card.url], title: preview?.title ?? "", cornerRadius: 8, tappable: false)
                                    .frame(width: 72)
                            } else {
                                Image(systemName: card.youtubeVideoId != nil ? "play.rectangle.fill" : "safari.fill")
                                    .font(.title3)
                                    .foregroundStyle(card.youtubeVideoId != nil ? .red : .accentColor)
                            }
                            VStack(alignment: .leading, spacing: 2) {
                                Text(preview.map { $0.site.isEmpty ? ChatMediaURL.hostLabel(card.url) : $0.site } ?? ChatMediaURL.hostLabel(card.url))
                                    .font(.caption2)
                                    .foregroundStyle(Color.secondary)
                                if let title = preview?.title, !title.isEmpty {
                                    Text(title)
                                        .font(.subheadline.weight(.semibold))
                                        .foregroundStyle(Color.primary)
                                        .lineLimit(2)
                                }
                                Text(card.note.isEmpty ? card.url : card.note)
                                    .font(.callout.weight(.medium))
                                    .foregroundStyle(Color.primary)
                                    .lineLimit(3)
                            }
                            // Inside a Link, hierarchical styles resolve to the tint.
                            .multilineTextAlignment(.leading)
                            Spacer()
                            Image(systemName: "arrow.up.right")
                                .font(.caption)
                                .foregroundStyle(.tertiary)
                        }
                        .padding(10)
                        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
                    }
                }
            }
        }
    }
}

struct ChatGalleryCardView: View {
    let spec: ChatGallerySpec

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let title = spec.title, !title.isEmpty {
                Text(title).font(.subheadline.weight(.semibold))
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 10) {
                    ForEach(Array(spec.items.enumerated()), id: \.offset) { _, item in
                        VStack(alignment: .leading, spacing: 4) {
                            if let img = item.image {
                                // The server's checked copy, never the URL the reply named.
                                ChatFramedPicture(
                                    urls: [img] + [item.url].compactMap { $0 },
                                    link: item.url ?? img,
                                    title: item.caption ?? "",
                                    cornerRadius: 8
                                )
                                .frame(width: 180, height: 120)
                            }
                            if let cap = item.caption, !cap.isEmpty {
                                Text(cap).font(.caption).lineLimit(2)
                            }
                            if let src = item.source, !src.isEmpty {
                                Text(src).font(.caption2).foregroundStyle(.secondary)
                            }
                        }
                        .frame(width: 180, alignment: .leading)
                    }
                }
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }
}

struct ChatProductCardView: View {
    let spec: ChatProductSpec
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.chatReplyMessageId) private var replyMessageId

    private var vizPalette: VizPalette {
        colorScheme == .dark ? .dark : .light
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let title = spec.title, !title.isEmpty {
                Text(title).font(.subheadline.weight(.semibold))
            }
            ForEach(Array(spec.items.enumerated()), id: \.offset) { _, item in
                VStack(alignment: .leading, spacing: 6) {
                    artworkView(for: item)
                    HStack(alignment: .top) {
                        Text(item.name).font(.callout.weight(.semibold))
                        Spacer()
                        if let badge = item.badge, !badge.isEmpty {
                            Text(badge)
                                .font(.caption2.weight(.semibold))
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(Color.accentColor.opacity(0.16), in: Capsule())
                                .foregroundStyle(Color.accentColor)
                        }
                    }
                    HStack(spacing: 10) {
                        if let price = item.price { Text(price).font(.subheadline.bold()) }
                        if let rating = item.rating {
                            Label(rating, systemImage: "star.fill")
                                .font(.caption)
                                .foregroundStyle(.orange)
                        }
                    }
                    if !item.specs.isEmpty {
                        Text(item.specs.joined(separator: " · "))
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    if let raw = item.url, let url = URL(string: raw) {
                        Link("View Product", destination: url)
                            .font(.caption.weight(.semibold))
                    }
                }
                .padding(10)
                .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }

    @ViewBuilder
    private func artworkView(for item: ChatProductItem) -> some View {
        let urls = [item.image, item.url].compactMap { $0 }
        // The server's checked copy of the product art; its illustration when there is none.
        if item.image != nil,
           ChatLinkPreviewStore.shared.resolve(messageId: replyMessageId, urls: urls) != .unavailable {
            ChatFramedPicture(urls: urls, link: item.url, title: item.name, frame: .product, cornerRadius: 8)
                .frame(maxWidth: .infinity)
                .frame(height: 120)
        } else {
            svgFallbackView(item.svg)
        }
    }

    @ViewBuilder
    private func svgFallbackView(_ rawSVG: String?) -> some View {
        if let rawSVG, let frame = compiledSVGFrame(rawSVG) {
            ZStack(alignment: .bottomLeading) {
                NativeSVGView(document: frame.document, background: .clear)
                    .padding(10)
                    .frame(maxWidth: .infinity)
                    .frame(height: 120)
                Text("Illustration")
                    .font(.caption2.weight(.medium))
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(.black.opacity(0.45), in: Capsule())
                    .foregroundStyle(.white.opacity(0.88))
                    .padding(6)
            }
            .background(Color.secondary.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
        }
    }

    private func compiledSVGFrame(_ svg: String) -> ChatSVGFrame? {
        let themed = emSvgIsThemed(source: svg)
        let key = EmbedCacheKey(
            kind: .svgImage,
            messageID: "product-fallback",
            theme: themed ? vizPalette.fingerprint : "plain",
            source: svg,
            variant: ""
        )
        return ChatSVGNative.frame(
            key,
            source: ChatSVGNative.frameSource(svg, palette: vizPalette, themed: themed, step: nil)
        )
    }
}

struct ChatInvalidBlockCardView: View {
    let kind: String
    let error: String
    let source: String
    @State private var showSource = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Image(systemName: "exclamationmark.triangle.fill")
                    .foregroundStyle(.orange)
                Text("Invalid \(kind) block")
                    .font(.caption.weight(.semibold))
                Spacer()
                Button(showSource ? "Hide" : "Source") { showSource.toggle() }
                    .font(.caption2)
            }
            Text(error)
                .font(.caption2)
                .foregroundStyle(.secondary)
            if showSource {
                Text(source)
                    .font(.caption2.monospaced())
                    .padding(6)
                    .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 6))
            }
        }
        .padding(10)
        .background(Color.orange.opacity(0.08), in: RoundedRectangle(cornerRadius: 10))
    }
}

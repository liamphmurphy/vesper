import SwiftUI
import VesperCore

/// Opt-in "Related Context" inspector drawer shared by Chat and Knowledge.
/// Surfaces semantically related Knowledge pages, Memories, and Chats computed
/// 100% locally on-device with zero cloud egress.
struct RelatedContextInspectorView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    /// `"chat"` or `"page"`.
    let kind: String
    let sourceId: String

    @AppStorage(RelatedContextLogic.enabledDefaultsKey) private var enabled = false
    @State private var loading = false

    private var relatedRequest: APIRequest<SemanticRelatedResponse> {
        SemanticSearchAPI.related(kind: kind, id: sourceId, limit: 10)
    }

    private static let statusRequest = SemanticSearchAPI.status()

    var body: some View {
        let p = theme.palette
        let entry = context.store.entry(relatedRequest)
        let status = context.store.entry(Self.statusRequest).data
        let items = entry.data?.items ?? []
        let sections = RelatedContextLogic.sections(from: items)

        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Related Context")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                    HStack(spacing: 5) {
                        Image(systemName: "lock.shield")
                            .font(.system(size: 10))
                            .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                        Text("100% local · \(RelatedContextLogic.modelDisplayName(status?.model ?? entry.data?.model ?? ""))")
                            .font(.system(size: theme.pointSize(.micro) + 1))
                            .foregroundStyle(p.tertiaryText)
                        if status?.throttled == true {
                            Text("· Eco")
                                .font(.system(size: theme.pointSize(.micro) + 1, weight: .medium))
                                .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                        }
                    }
                }
                Spacer()
                Toggle("", isOn: $enabled)
                    .toggleStyle(.switch)
                    .labelsHidden()
                    .controlSize(.small)
                    .help("Enable local semantic related-context suggestions")
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)

            Divider().overlay(p.border)

            if !enabled {
                VStack(spacing: 10) {
                    Image(systemName: "sparkles.rectangle.stack")
                        .font(.system(size: 24))
                        .foregroundStyle(p.tertiaryText)
                    Text("Related Context is off")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                    Text("Turn it on to surface semantically related Knowledge pages, Memories, and Chats alongside your current work. Vectors stay strictly on this Mac.")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                        .multilineTextAlignment(.center)
                    Button("Enable Related Context") {
                        enabled = true
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                }
                .padding(24)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if entry.data == nil && entry.error == nil {
                VStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Scanning local vector index…")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.tertiaryText)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if let error = entry.error, entry.data == nil {
                VStack(spacing: 8) {
                    Text(error.userMessage)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                        .multilineTextAlignment(.center)
                    Button("Retry") { reload() }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                }
                .padding(20)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if sections.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 20))
                        .foregroundStyle(p.tertiaryText)
                    Text("No strong matches yet")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                    Text("As the background local indexer finishes embedding your notes, memories, and chats, related items appear here.")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                        .multilineTextAlignment(.center)
                    Button(loading ? "Refreshing…" : "Refresh") { reload() }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        .disabled(loading)
                }
                .padding(24)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 14) {
                        ForEach(sections) { section in
                            VStack(alignment: .leading, spacing: 6) {
                                HStack(spacing: 5) {
                                    Image(systemName: section.icon)
                                        .font(.system(size: 11))
                                        .foregroundStyle(p.tertiaryText)
                                    Text(section.title)
                                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                        .foregroundStyle(p.secondaryText)
                                    Spacer()
                                    Text("\(section.items.count)")
                                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                        .foregroundStyle(p.tertiaryText)
                                }
                                ForEach(section.items) { item in
                                    relatedRow(item, p: p)
                                }
                            }
                        }
                    }
                    .padding(14)
                }
            }
        }
        .task(id: "\(enabled):\(kind):\(sourceId)") {
            guard enabled else { return }
            context.store.load(relatedRequest)
            context.store.load(Self.statusRequest)
        }
    }

    private func relatedRow(_ item: SemanticRelatedItem, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Text(item.title.isEmpty ? "Untitled" : item.title)
                    .font(.system(size: theme.pointSize(.body), weight: .medium))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                Spacer(minLength: 4)
                Text(RelatedContextLogic.similarityBadge(item.score))
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                    .foregroundStyle(p.accent)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .background(p.accent.opacity(0.12), in: Capsule())
            }
            if let sub = item.subtitle, !sub.isEmpty {
                Text(sub)
                    .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
            }
            if !item.snippet.isEmpty {
                Text(item.snippet)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(2)
            }
        }
        .padding(9)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
        .contentShape(RoundedRectangle(cornerRadius: 8))
        .onTapGesture {
            openRelated(item)
        }
        .contextMenu {
            Button("Open") { openRelated(item) }
            if item.kind != "memory", !item.href.isEmpty {
                Button("Open in New Tab") { context.openInNewTab(item.href) }
                if let win = context.window(), win.canSplitPane {
                    Button("Open in Split Right") {
                        win.splitPane(axis: .horizontal, withPath: item.href)
                    }
                }
            }
        }
    }

    private func openRelated(_ item: SemanticRelatedItem) {
        if item.kind == "memory" {
            context.window()?.app.aux.openSettings(destination: .pane(pane: .memory, memoryFocusId: item.id))
            return
        }
        guard !item.href.isEmpty else { return }
        context.navigate(item.href)
    }

    private func reload() {
        loading = true
        Task {
            await context.store.refetch(relatedRequest)
            await context.store.refetch(Self.statusRequest)
            loading = false
        }
    }
}

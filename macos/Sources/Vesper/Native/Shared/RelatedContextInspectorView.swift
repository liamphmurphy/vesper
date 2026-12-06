import SwiftUI
import VesperCore

/// Opt-in "Related Context" inspector drawer shared across Chat, Knowledge, Spaces, and Calendar.
/// Surfaces semantically related Knowledge pages, Meeting Recordings, Mail threads, Calendar events,
/// Reader Highlights, Sheets, Memories, Chats, and Library files computed 100% locally on-device.
struct RelatedContextInspectorView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    /// `"chat"`, `"page"`, `"space"`, `"calendar"`, `"recording"`, etc.
    let kind: String
    let sourceId: String

    @AppStorage(RelatedContextLogic.enabledDefaultsKey) private var enabled = false
    @State private var loading = false

    private var relatedRequest: APIRequest<SemanticRelatedResponse> {
        SemanticSearchAPI.related(kind: kind, id: sourceId, limit: 10)
    }

    private var prefsRequest: APIRequest<ContextPreferencesResponse> {
        SemanticSearchAPI.contextPreferences(chatId: kind == "chat" ? sourceId : nil)
    }

    private static let statusRequest = SemanticSearchAPI.status()
    private static let insightsRequest = SemanticSearchAPI.memoryInsights(status: "open")

    var body: some View {
        let p = theme.palette
        let entry = context.store.entry(relatedRequest)
        let status = context.store.entry(Self.statusRequest).data
        let openInsightsCount = context.store.entry(Self.insightsRequest).data?.counts.total ?? 0
        let prefs = context.store.entry(prefsRequest).data?.preferences ?? []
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
                        if openInsightsCount > 0 {
                            Button {
                                context.window()?.app.aux.openSettings(destination: .pane(pane: .memory))
                            } label: {
                                Text("· \(openInsightsCount) \(openInsightsCount == 1 ? "insight" : "insights")")
                                    .font(.system(size: theme.pointSize(.micro) + 1, weight: .semibold))
                                    .foregroundStyle(p.accent)
                            }
                            .buttonStyle(.plain)
                            .help("Review Living Memory insights in Settings")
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
                    Text("Turn it on to surface semantically related Knowledge pages, meeting recordings, mail threads, calendar events, highlights, sheets, memories, and chats alongside your work. Vectors stay strictly on this Mac.")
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
                    Text("As the local on-device indexer embeds your notes, recordings, mail, calendar, highlights, sheets, and memories, related items appear here.")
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
                                        .font(.system(size: 11, weight: .semibold))
                                        .foregroundStyle(kindAccent(section.id, p: p))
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

                        if !prefs.isEmpty {
                            Divider().overlay(p.border)
                            VStack(alignment: .leading, spacing: 6) {
                                HStack(spacing: 5) {
                                    Image(systemName: "pin")
                                        .font(.system(size: 11))
                                        .foregroundStyle(p.tertiaryText)
                                    Text("Auto-RAG Rules")
                                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                        .foregroundStyle(p.secondaryText)
                                    Spacer()
                                    Text("\(prefs.count)")
                                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                        .foregroundStyle(p.tertiaryText)
                                }
                                ForEach(prefs) { pref in
                                    preferenceRow(pref, p: p)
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
            context.store.load(Self.insightsRequest)
            context.store.load(prefsRequest)
        }
    }

    private func relatedRow(_ item: SemanticRelatedItem, p: NativePalette) -> some View {
        let accent = kindAccent(item.kind, p: p)
        return VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Image(systemName: RelatedContextLogic.kindIcon(item.kind))
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(accent)
                Text(item.title.isEmpty ? "Untitled" : item.title)
                    .font(.system(size: theme.pointSize(.body), weight: .medium))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                if item.kind == "mail" {
                    Text("Untrusted")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(
                            theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.14)),
                            in: Capsule()
                        )
                        .help("External email content — treated strictly as untrusted data.")
                }
                Spacer(minLength: 4)
                Text(RelatedContextLogic.similarityBadge(item.score))
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                    .foregroundStyle(accent)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .background(accent.opacity(0.12), in: Capsule())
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
            Divider()
            if kind == "chat" {
                Button("Pin to This Chat") { Task { await setPreference(item: item, mode: "pin", chatScoped: true) } }
                Button("Mute in This Chat") { Task { await setPreference(item: item, mode: "mute", chatScoped: true) } }
            }
            Button("Pin Always") { Task { await setPreference(item: item, mode: "pin", chatScoped: false) } }
            Button("Mute Always") { Task { await setPreference(item: item, mode: "mute", chatScoped: false) } }
        }
    }

    private func preferenceRow(_ pref: ContextPreference, p: NativePalette) -> some View {
        HStack(spacing: 6) {
            Image(systemName: pref.mode == "pin" ? "pin.fill" : "speaker.slash")
                .font(.system(size: 10))
                .foregroundStyle(pref.mode == "pin" ? p.accent : p.tertiaryText)
            VStack(alignment: .leading, spacing: 1) {
                Text(pref.title.isEmpty ? pref.sourceId : pref.title)
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                Text("\(pref.mode == "pin" ? "Pinned" : "Muted") · \(pref.chatId == nil ? "All chats" : "This chat")")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
            }
            Spacer(minLength: 4)
            Button("Remove") {
                Task { await removePreference(pref) }
            }
            .buttonStyle(.plain)
            .font(.system(size: theme.pointSize(.micro), weight: .medium))
            .foregroundStyle(p.accent)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))
    }

    private func setPreference(item: SemanticRelatedItem, mode: String, chatScoped: Bool) async {
        do {
            _ = try await context.store.mutate(
                SemanticSearchAPI.setContextPreference(
                    kind: item.kind,
                    id: item.id,
                    mode: mode,
                    chatId: chatScoped && kind == "chat" ? sourceId : nil
                ),
                invalidating: QueryInvalidation(resources: ["search"])
            )
            await context.store.refetch(prefsRequest)
        } catch {
            vlog("related-context: setContextPreference(\(item.id), \(mode)) failed: \(error)")
            let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
            context.showToast(ToastItemModel(id: "related.pref.err", title: "Couldn\u{2019}t update context preference", description: msg, tone: .error))
        }
    }

    private func removePreference(_ pref: ContextPreference) async {
        do {
            _ = try await context.store.mutate(
                SemanticSearchAPI.deleteContextPreference(kind: pref.kind, id: pref.sourceId, chatId: pref.chatId),
                invalidating: QueryInvalidation(resources: ["search"])
            )
            await context.store.refetch(prefsRequest)
        } catch {
            vlog("related-context: deleteContextPreference(\(pref.sourceId)) failed: \(error)")
            let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
            context.showToast(ToastItemModel(id: "related.pref.del.err", title: "Couldn\u{2019}t remove context preference", description: msg, tone: .error))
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

    private func kindAccent(_ kind: String, p: NativePalette) -> Color {
        switch kind {
        case "recording": return Color.pink
        case "mail": return theme.swiftUIColor("pill-human-fg", fallback: .orange)
        case "calendar": return Color.blue
        case "annotation": return Color.yellow
        case "sheet": return theme.swiftUIColor("state-done", fallback: .green)
        case "memory": return theme.swiftUIColor("state-done", fallback: .green)
        case "chat": return Color.indigo
        case "library": return Color.purple
        default: return p.accent
        }
    }

    private func reload() {
        loading = true
        Task {
            await context.store.refetch(relatedRequest)
            await context.store.refetch(Self.statusRequest)
            await context.store.refetch(prefsRequest)
            loading = false
        }
    }
}

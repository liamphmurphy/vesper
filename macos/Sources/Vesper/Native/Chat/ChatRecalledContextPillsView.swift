import SwiftUI
import VesperCore

/// Compact, clickable recalled-context provenance pills rendered on turns where
/// local on-device Auto-RAG injected relevant Knowledge, Memories, Chats, or Library docs.
/// Supports clicking through to the source, inspecting the recalled snippet, and one-click
/// Pin / Mute (for this chat or always).
struct ChatRecalledContextPillsView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let recalled: ChatRecalledContext
    var initiallyExpanded = false

    @State private var expandedOverride: Bool?
    @State private var inspectedItem: ChatRecalledContextItem?
    @State private var prefOverrides: [String: RelatedContextLogic.RecalledContextPrefOverride] = [:]
    @State private var busyKeys: Set<String> = []

    var body: some View {
        let p = theme.palette
        let count = recalled.items.count
        let isExpanded = expandedOverride ?? (initiallyExpanded || count <= 3)

        VStack(alignment: .leading, spacing: 6) {
            Button {
                withAnimation(.easeOut(duration: 0.16)) {
                    expandedOverride = !isExpanded
                }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: "lock.shield")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                    Text("Recalled \(count) local \(count == 1 ? "source" : "sources")")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .foregroundStyle(p.secondaryText)
                    if let ms = recalled.elapsedMs, ms > 0 {
                        Text("· \(ms)ms")
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                    }
                    Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: Capsule())
                .overlay(Capsule().stroke(p.border))
            }
            .buttonStyle(.plain)

            if isExpanded {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(recalled.items) { item in
                            pill(for: item, p: p)
                        }
                    }
                }
            }
        }
        .popover(item: $inspectedItem) { item in
            detailPopover(for: item, p: p)
        }
    }

    private func key(for item: ChatRecalledContextItem) -> String {
        "\(item.kind):\(item.id)"
    }

    private func pill(for item: ChatRecalledContextItem, p: NativePalette) -> some View {
        let k = key(for: item)
        let override = prefOverrides[k]
        let isPinned = RelatedContextLogic.isPinned(item: item, override: override)
        let isMuted = RelatedContextLogic.isMuted(override: override)
        let isBusy = busyKeys.contains(k)

        return HStack(spacing: 5) {
            Button {
                openItem(item)
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: icon(for: item.kind))
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(isMuted ? p.tertiaryText : tint(for: item.kind, palette: p))
                    if isPinned && !isMuted {
                        Image(systemName: "pin.fill")
                            .font(.system(size: 8.5))
                            .foregroundStyle(p.accent)
                    }
                    Text(item.title)
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(isMuted ? p.tertiaryText : p.text)
                        .strikethrough(isMuted)
                        .lineLimit(1)
                    if !isPinned && item.score > 0 && !isMuted {
                        Text(peSrchSimilarityBadge(score: item.score))
                            .font(.system(size: 9.5, weight: .semibold, design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
            }
            .buttonStyle(.plain)

            Button {
                inspectedItem = item
            } label: {
                Image(systemName: "ellipsis")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                    .padding(.horizontal, 2)
            }
            .buttonStyle(.plain)
            .disabled(isBusy)
            .help("Inspect snippet, pin, or mute source")
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .background(
            isPinned && !isMuted
                ? p.accent.opacity(0.09)
                : theme.swiftUIColor("surface-sunken", fallback: p.surface),
            in: Capsule()
        )
        .overlay(
            Capsule().stroke(isPinned && !isMuted ? p.accent.opacity(0.35) : p.border)
        )
        .contextMenu {
            contextMenuItems(for: item)
        }
    }

    @ViewBuilder
    private func detailPopover(for item: ChatRecalledContextItem, p: NativePalette) -> some View {
        let k = key(for: item)
        let override = prefOverrides[k]
        let isPinned = RelatedContextLogic.isPinned(item: item, override: override)
        let isMuted = RelatedContextLogic.isMuted(override: override)
        let pinScopeLabel = RelatedContextLogic.pinScopeLabel(item: item, override: override)
        let isBusy = busyKeys.contains(k)

        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 6) {
                Image(systemName: icon(for: item.kind))
                    .foregroundStyle(tint(for: item.kind, palette: p))
                VStack(alignment: .leading, spacing: 1) {
                    Text(item.title)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(2)
                    HStack(spacing: 5) {
                        Text(kindLabel(item.kind))
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.secondaryText)
                        if let sub = item.subtitle, !sub.isEmpty {
                            Text("· \(sub)")
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .foregroundStyle(p.tertiaryText)
                                .lineLimit(1)
                        }
                        if item.kind == "mail" {
                            Text("· Untrusted")
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                        }
                        if let pinScopeLabel {
                            Text("· Pinned (\(pinScopeLabel))")
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                .foregroundStyle(p.accent)
                        } else if item.reason == "memory_tail" {
                            Text("· Long-tail memory")
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                .foregroundStyle(p.accent)
                        }
                    }
                }
                Spacer()
            }

            if !item.snippet.isEmpty {
                Text(item.snippet)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                    .fixedSize(horizontal: false, vertical: true)
                    .lineLimit(6)
            }

            Divider().overlay(p.border)

            HStack(spacing: 8) {
                Button("Open") {
                    inspectedItem = nil
                    openItem(item)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)

                if isPinned {
                    Button("Unpin") {
                        Task { await clearPref(item: item) }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(isBusy)
                } else {
                    Menu("Pin") {
                        Button("Pin to this chat") {
                            Task { await setPref(item: item, mode: "pin", chatScoped: true) }
                        }
                        Button("Pin always") {
                            Task { await setPref(item: item, mode: "pin", chatScoped: false) }
                        }
                    }
                    .controlSize(.small)
                    .disabled(isBusy)
                }

                if isMuted {
                    Button("Unmute") {
                        Task { await clearPref(item: item) }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(isBusy)
                } else {
                    Menu("Mute") {
                        Button("Mute in this chat") {
                            Task { await setPref(item: item, mode: "mute", chatScoped: true) }
                        }
                        Button("Mute always") {
                            Task { await setPref(item: item, mode: "mute", chatScoped: false) }
                        }
                    }
                    .controlSize(.small)
                    .disabled(isBusy)
                }
            }
        }
        .padding(14)
        .frame(width: 340)
    }

    @ViewBuilder
    private func contextMenuItems(for item: ChatRecalledContextItem) -> some View {
        let override = prefOverrides[key(for: item)]
        let isPinned = RelatedContextLogic.isPinned(item: item, override: override)
        let isMuted = RelatedContextLogic.isMuted(override: override)

        Button("Open") { openItem(item) }
        if item.kind != "memory", !item.href.isEmpty {
            Button("Open in New Tab") { context.openInNewTab(item.href) }
            if let win = context.window(), win.canSplitPane {
                Button("Open in Split Right") {
                    win.splitPane(axis: .horizontal, withPath: item.href)
                }
            }
        }
        Divider()
        if isPinned {
            Button("Unpin") {
                Task { await clearPref(item: item) }
            }
        } else {
            Button("Pin to This Chat") {
                Task { await setPref(item: item, mode: "pin", chatScoped: true) }
            }
            Button("Pin Always") {
                Task { await setPref(item: item, mode: "pin", chatScoped: false) }
            }
        }
        if isMuted {
            Button("Unmute") {
                Task { await clearPref(item: item) }
            }
        } else {
            Button("Mute in This Chat") {
                Task { await setPref(item: item, mode: "mute", chatScoped: true) }
            }
            Button("Mute Always") {
                Task { await setPref(item: item, mode: "mute", chatScoped: false) }
            }
        }
    }

    private func openItem(_ item: ChatRecalledContextItem) {
        if item.kind == "memory" {
            context.window()?.app.aux.openSettings(destination: .pane(pane: .memory, memoryFocusId: item.id))
            return
        }
        guard !item.href.isEmpty else { return }
        context.navigate(item.href)
    }

    private func setPref(item: ChatRecalledContextItem, mode: String, chatScoped: Bool) async {
        let k = key(for: item)
        busyKeys.insert(k)
        defer { busyKeys.remove(k) }
        do {
            _ = try await context.store.mutate(
                SemanticSearchAPI.setContextPreference(
                    kind: item.kind,
                    id: item.id,
                    mode: mode,
                    chatId: chatScoped ? chatId : nil
                ),
                invalidating: QueryInvalidation(resources: ["search"])
            )
            if mode == "pin" {
                prefOverrides[k] = .pinned(chatScoped: chatScoped)
            } else {
                prefOverrides[k] = .muted(chatScoped: chatScoped)
            }
            inspectedItem = nil
            context.showToast(ToastItemModel(
                id: "autorag.pref.\(k)",
                title: mode == "pin" ? "Pinned \(item.title)" : "Muted \(item.title)",
                description: chatScoped ? "Applies to future turns in this chat." : "Applies across all chats.",
                tone: .success
            ))
        } catch {
            context.showToast(ToastItemModel(
                id: "autorag.pref.err.\(k)",
                title: "Couldn't update recall rule",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
    }

    private func clearPref(item: ChatRecalledContextItem) async {
        let k = key(for: item)
        let scopes = RelatedContextLogic.clearChatScopes(
            for: item,
            override: prefOverrides[k],
            chatId: chatId
        )
        guard !scopes.isEmpty else { return }
        busyKeys.insert(k)
        defer { busyKeys.remove(k) }
        do {
            for targetChatId in scopes {
                _ = try await context.store.mutate(
                    SemanticSearchAPI.deleteContextPreference(
                        kind: item.kind,
                        id: item.id,
                        chatId: targetChatId
                    ),
                    invalidating: QueryInvalidation(resources: ["search"])
                )
            }
            let next = RelatedContextLogic.overrideAfterClearing(
                item: item,
                previousOverride: prefOverrides[k]
            )
            if let next {
                prefOverrides[k] = next
            } else {
                prefOverrides.removeValue(forKey: k)
            }
            inspectedItem = nil
        } catch {
            context.showToast(ToastItemModel(
                id: "autorag.pref.del.\(k)",
                title: "Couldn't clear recall rule",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
    }

    private func icon(for kind: String) -> String {
        peSrchKindIcon(kind: kind)
    }

    private func kindLabel(_ kind: String) -> String {
        kind == "chat" ? "Past Chat" : peSrchKindDisplayName(kind: kind)
    }

    private func tint(for kind: String, palette p: NativePalette) -> Color {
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
}

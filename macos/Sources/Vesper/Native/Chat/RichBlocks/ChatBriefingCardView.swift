import SwiftUI
import VesperCore

// MARK: - briefing (alias: hero)

/// Editorial hero card for news roundups, digests, highlights, and single-item spotlights.
/// Supports Library/attachment images, server-proxied OpenGraph/web images (from `link_previews`),
/// and a crisp accent-tinted gradient + SF Symbol banner when no image is available.
struct ChatBriefingCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatBriefingSpec
    let env: ChatRichBlockEnv

    @State private var savedURLs: Set<String> = []
    @State private var savingURL: String?

    private var hasMessagePreviews: Bool {
        !env.messageId.isEmpty && !env.messageId.hasPrefix("knowledge:")
    }

    private var previewRequest: APIRequest<API.LinkPreviews> {
        API.listLinkPreviews(messageId: env.messageId)
    }

    private var selectedIndex: Binding<Int> {
        ChatRichBlockStateStore.shared.int(env, "briefing.selected", default: 0)
    }

    private var layoutChoice: Binding<String> {
        ChatRichBlockStateStore.shared.string(env, "briefing.layout", default: spec.layout.wireName())
    }

    private var activeLayout: ChatBriefingLayout {
        layoutChoice.wrappedValue == ChatBriefingLayout.grid.wireName() ? .grid : .hero
    }

    private var clampedIndex: Int {
        guard !spec.items.isEmpty else { return 0 }
        return min(max(0, selectedIndex.wrappedValue), spec.items.count - 1)
    }

    private var headerSubtitle: String? {
        if let subtitle = spec.subtitle, !subtitle.isEmpty { return subtitle }
        if spec.items.count > 1 {
            return "\(spec.items.count) stories"
        }
        return nil
    }

    var body: some View {
        let previews = hasMessagePreviews ? (context.store.entry(previewRequest).data?.previews ?? []) : []
        let byURL = Dictionary(previews.map { ($0.url, $0) }, uniquingKeysWith: { _, latest in latest })

        ChatVizCard(
            icon: ChatRichBlockKind.briefing.symbol,
            title: spec.title ?? ChatRichBlockKind.briefing.displayName,
            subtitle: headerSubtitle
        ) {
            if spec.items.count > 1 {
                Button {
                    withAnimation(.easeOut(duration: 0.16)) {
                        layoutChoice.wrappedValue = activeLayout == .hero
                            ? ChatBriefingLayout.grid.wireName()
                            : ChatBriefingLayout.hero.wireName()
                    }
                } label: {
                    Image(systemName: activeLayout == .hero ? "square.grid.2x2" : "rectangle.topthird.inset.filled")
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(theme.palette.secondaryText)
                        .frame(width: 24, height: 24)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(activeLayout == .hero ? "Switch to grid layout" : "Switch to hero layout")
                .accessibilityLabel(activeLayout == .hero ? "Switch to grid layout" : "Switch to hero layout")
            }
        } content: {
            if activeLayout == .grid && spec.items.count > 1 {
                gridContent(previews: byURL)
            } else {
                heroContent(previews: byURL)
            }
        }
        .task(id: env.messageId) {
            guard hasMessagePreviews else { return }
            context.store.load(previewRequest)
        }
    }

    // MARK: Hero Layout

    @ViewBuilder
    private func heroContent(previews: [String: API.LinkPreview]) -> some View {
        let p = theme.palette
        let activeIdx = clampedIndex

        if spec.items.indices.contains(activeIdx) {
            let item = spec.items[activeIdx]

            VStack(alignment: .leading, spacing: 0) {
                featuredStory(item: item, index: activeIdx, previews: previews)

                if spec.items.count > 1 {
                    Rectangle()
                        .fill(p.rowBorder)
                        .frame(height: 1)

                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 10) {
                            ForEach(Array(spec.items.enumerated()), id: \.offset) { idx, entry in
                                storyStripTile(
                                    item: entry,
                                    index: idx,
                                    isSelected: idx == activeIdx,
                                    previews: previews
                                )
                            }
                        }
                        .padding(.horizontal, 12)
                        .padding(.vertical, 10)
                    }
                }
            }
        }
    }

    private func featuredStory(
        item: ChatBriefingItem,
        index: Int,
        previews: [String: API.LinkPreview]
    ) -> some View {
        let p = theme.palette
        let accent = resolveAccent(item.accent, index: index)
        let imgPreview = item.externalImageUrl().flatMap { previews[$0] }
        let pagePreview = item.url.flatMap { previews[$0] }
        let proxyImageURL = imgPreview?.imageUrl ?? pagePreview?.imageUrl
        let resolvedSource = item.sourceLabel() ?? (pagePreview?.site.isEmpty == false ? pagePreview?.site : nil)
        let isSaved = (pagePreview?.saved == true || imgPreview?.saved == true)
            || (item.url.map { savedURLs.contains($0) } ?? false)

        return VStack(alignment: .leading, spacing: 0) {
            ZStack(alignment: .topLeading) {
                BriefingHeroMedia(
                    item: item,
                    proxyImageURL: proxyImageURL,
                    accent: accent,
                    height: 204,
                    symbolSize: 38
                )
                .contentShape(Rectangle())
                .onTapGesture {
                    if let url = item.url {
                        context.openExternal(url)
                    } else if let proxyImageURL {
                        let resolved = context.resolvedURL(proxyImageURL)?.absoluteString ?? proxyImageURL
                        context.showQuickLook([
                            QuickLookItem(
                                url: resolved,
                                title: item.headline,
                                filename: "briefing-\(index + 1).png",
                                contentType: "image/png"
                            )
                        ])
                    }
                }

                // Subtle top & bottom gradient scrim so overlaid pills always read cleanly.
                VStack(spacing: 0) {
                    LinearGradient(
                        colors: [Color.black.opacity(0.36), Color.black.opacity(0.0)],
                        startPoint: .top,
                        endPoint: .bottom
                    )
                    .frame(height: 54)
                    Spacer(minLength: 0)
                    LinearGradient(
                        colors: [Color.black.opacity(0.0), Color.black.opacity(0.38)],
                        startPoint: .top,
                        endPoint: .bottom
                    )
                    .frame(height: 56)
                }
                .allowsHitTesting(false)

                HStack(alignment: .center, spacing: 8) {
                    if let tag = item.tag, !tag.isEmpty {
                        Text(tag.uppercased())
                            .font(.system(size: max(10, theme.pointSize(.micro) - 1), weight: .bold))
                            .tracking(0.5)
                            .foregroundStyle(.white)
                            .lineLimit(1)
                            .padding(.horizontal, 9)
                            .padding(.vertical, 4)
                            .background(accent.opacity(0.92), in: Capsule())
                            .shadow(color: .black.opacity(0.22), radius: 3, y: 1)
                    }

                    Spacer(minLength: 8)

                    if spec.items.count > 1 {
                        HStack(spacing: 2) {
                            stepButton(symbol: "chevron.left", help: "Previous story") {
                                stepStory(by: -1)
                            }
                            Text("\(index + 1) / \(spec.items.count)")
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold).monospacedDigit())
                                .foregroundStyle(.white)
                                .padding(.horizontal, 5)
                            stepButton(symbol: "chevron.right", help: "Next story") {
                                stepStory(by: 1)
                            }
                        }
                        .padding(.horizontal, 6)
                        .padding(.vertical, 3)
                        .background(Color.black.opacity(0.55), in: Capsule())
                    }
                }
                .padding(12)
            }
            .frame(height: 204)
            .clipped()

            VStack(alignment: .leading, spacing: 8) {
                if resolvedSource != nil || item.meta != nil {
                    HStack(spacing: 6) {
                        if let resolvedSource, !resolvedSource.isEmpty {
                            Text(resolvedSource)
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(accent)
                                .lineLimit(1)
                        }
                        if let resolvedSource, !resolvedSource.isEmpty, let meta = item.meta, !meta.isEmpty {
                            Text("·")
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.tertiaryText)
                        }
                        if let meta = item.meta, !meta.isEmpty {
                            Text(meta)
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.tertiaryText)
                                .lineLimit(1)
                        }
                        Spacer(minLength: 0)
                    }
                }

                Text(item.headline)
                    .font(.system(size: theme.pointSize(.body) + 3, weight: .bold))
                    .foregroundStyle(p.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)

                if let summary = item.summary, !summary.isEmpty {
                    Text(summary)
                        .font(.system(size: theme.pointSize(.body)))
                        .foregroundStyle(p.secondaryText)
                        .lineSpacing(3)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                }

                if !item.highlights.isEmpty {
                    VStack(alignment: .leading, spacing: 5) {
                        ForEach(Array(item.highlights.enumerated()), id: \.offset) { _, point in
                            HStack(alignment: .firstTextBaseline, spacing: 7) {
                                Circle()
                                    .fill(accent)
                                    .frame(width: 5, height: 5)
                                    .offset(y: -2)
                                Text(point)
                                    .font(.system(size: theme.pointSize(.small)))
                                    .foregroundStyle(p.text)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                    }
                    .padding(.top, 2)
                }

                if let url = item.url {
                    HStack(spacing: 12) {
                        Button {
                            context.openExternal(url)
                        } label: {
                            Label("Read article", systemImage: "arrow.up.right.square")
                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                .foregroundStyle(p.accent)
                        }
                        .buttonStyle(.plain)

                        if hasMessagePreviews {
                            saveLinkButton(url: url, isSaved: isSaved)
                        }

                        Spacer(minLength: 0)

                        Button {
                            context.copyToClipboard(url)
                            context.showToast(ToastItemModel(id: "briefing.copy", title: "Copied link", tone: .success))
                        } label: {
                            Image(systemName: "link")
                                .font(.system(size: theme.pointSize(.small)))
                                .foregroundStyle(p.tertiaryText)
                        }
                        .buttonStyle(.plain)
                        .help("Copy article link")
                        .accessibilityLabel("Copy article link")
                    }
                    .padding(.top, 4)
                }
            }
            .padding(14)
        }
    }

    private func storyStripTile(
        item: ChatBriefingItem,
        index: Int,
        isSelected: Bool,
        previews: [String: API.LinkPreview]
    ) -> some View {
        let p = theme.palette
        let accent = resolveAccent(item.accent, index: index)
        let imgPreview = item.externalImageUrl().flatMap { previews[$0] }
        let pagePreview = item.url.flatMap { previews[$0] }
        let proxyImageURL = imgPreview?.imageUrl ?? pagePreview?.imageUrl
        let resolvedSource = item.sourceLabel() ?? (pagePreview?.site.isEmpty == false ? pagePreview?.site : nil)

        return Button {
            withAnimation(.easeOut(duration: 0.16)) {
                selectedIndex.wrappedValue = index
            }
        } label: {
            VStack(alignment: .leading, spacing: 6) {
                ZStack(alignment: .topLeading) {
                    BriefingHeroMedia(
                        item: item,
                        proxyImageURL: proxyImageURL,
                        accent: accent,
                        height: 68,
                        symbolSize: 20
                    )

                    Text("\(index + 1)")
                        .font(.system(size: 10, weight: .bold).monospacedDigit())
                        .foregroundStyle(.white)
                        .frame(minWidth: 18, minHeight: 18)
                        .background(isSelected ? accent : Color.black.opacity(0.55), in: Circle())
                        .padding(6)
                }
                .frame(height: 68)
                .clipShape(RoundedRectangle(cornerRadius: 6))

                Text(item.headline)
                    .font(.system(size: theme.pointSize(.small), weight: isSelected ? .semibold : .medium))
                    .foregroundStyle(p.text)
                    .lineLimit(2)
                    .multilineTextAlignment(.leading)
                    .frame(maxWidth: .infinity, alignment: .leading)

                if let resolvedSource, !resolvedSource.isEmpty {
                    Text(resolvedSource)
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(isSelected ? accent : p.tertiaryText)
                        .lineLimit(1)
                }
            }
            .padding(8)
            .frame(width: 196, alignment: .topLeading)
            .background(
                isSelected
                    ? accent.opacity(theme.mode == .dark ? 0.14 : 0.08)
                    : theme.swiftUIColor("surface-sunken", fallback: p.surface),
                in: RoundedRectangle(cornerRadius: 8)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 8)
                    .stroke(isSelected ? accent : p.border, lineWidth: isSelected ? 1.5 : 1)
            )
            .contentShape(RoundedRectangle(cornerRadius: 8))
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }

    // MARK: Grid Layout

    private func gridContent(previews: [String: API.LinkPreview]) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 230, maximum: 340), spacing: 10)], spacing: 10) {
            ForEach(Array(spec.items.enumerated()), id: \.offset) { idx, item in
                gridCard(item: item, index: idx, previews: previews)
            }
        }
        .padding(12)
    }

    private func gridCard(
        item: ChatBriefingItem,
        index: Int,
        previews: [String: API.LinkPreview]
    ) -> some View {
        let p = theme.palette
        let accent = resolveAccent(item.accent, index: index)
        let imgPreview = item.externalImageUrl().flatMap { previews[$0] }
        let pagePreview = item.url.flatMap { previews[$0] }
        let proxyImageURL = imgPreview?.imageUrl ?? pagePreview?.imageUrl
        let resolvedSource = item.sourceLabel() ?? (pagePreview?.site.isEmpty == false ? pagePreview?.site : nil)
        let isSaved = (pagePreview?.saved == true || imgPreview?.saved == true)
            || (item.url.map { savedURLs.contains($0) } ?? false)

        return VStack(alignment: .leading, spacing: 8) {
            ZStack(alignment: .topLeading) {
                BriefingHeroMedia(
                    item: item,
                    proxyImageURL: proxyImageURL,
                    accent: accent,
                    height: 118,
                    symbolSize: 26
                )
                .contentShape(Rectangle())
                .onTapGesture {
                    if let url = item.url {
                        context.openExternal(url)
                    } else {
                        withAnimation(.easeOut(duration: 0.16)) {
                            selectedIndex.wrappedValue = index
                            layoutChoice.wrappedValue = ChatBriefingLayout.hero.wireName()
                        }
                    }
                }

                if let tag = item.tag, !tag.isEmpty {
                    Text(tag.uppercased())
                        .font(.system(size: 9, weight: .bold))
                        .tracking(0.4)
                        .foregroundStyle(.white)
                        .lineLimit(1)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(accent.opacity(0.92), in: Capsule())
                        .padding(8)
                }
            }
            .frame(height: 118)
            .clipShape(RoundedRectangle(cornerRadius: 7))

            VStack(alignment: .leading, spacing: 5) {
                if resolvedSource != nil || item.meta != nil {
                    HStack(spacing: 5) {
                        if let resolvedSource, !resolvedSource.isEmpty {
                            Text(resolvedSource)
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(accent)
                                .lineLimit(1)
                        }
                        if let meta = item.meta, !meta.isEmpty {
                            Text("· \(meta)")
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.tertiaryText)
                                .lineLimit(1)
                        }
                    }
                }

                Text(item.headline)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(3)
                    .fixedSize(horizontal: false, vertical: true)

                if let summary = item.summary, !summary.isEmpty {
                    Text(summary)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(3)
                        .fixedSize(horizontal: false, vertical: true)
                }

                Spacer(minLength: 0)

                if let url = item.url {
                    HStack(spacing: 10) {
                        Button {
                            context.openExternal(url)
                        } label: {
                            Label("Read", systemImage: "arrow.up.right.square")
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(p.accent)
                        }
                        .buttonStyle(.plain)

                        Spacer(minLength: 4)

                        if hasMessagePreviews {
                            saveLinkButton(url: url, isSaved: isSaved)
                        }
                    }
                    .padding(.top, 2)
                }
            }
            .padding(.horizontal, 2)
        }
        .padding(8)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).stroke(p.border))
    }

    // MARK: Actions & Colors

    private func stepStory(by delta: Int) {
        guard spec.items.count > 1 else { return }
        let count = spec.items.count
        let next = ((clampedIndex + delta) % count + count) % count
        withAnimation(.easeOut(duration: 0.16)) {
            selectedIndex.wrappedValue = next
        }
    }

    private func stepButton(symbol: String, help: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 10, weight: .bold))
                .foregroundStyle(.white.opacity(0.92))
                .frame(width: 18, height: 18)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(help)
        .accessibilityLabel(help)
    }

    @ViewBuilder
    private func saveLinkButton(url: String, isSaved: Bool) -> some View {
        let p = theme.palette
        if isSaved {
            Label("Saved", systemImage: "checkmark")
                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                .foregroundStyle(p.accent)
        } else {
            Button {
                saveLink(url)
            } label: {
                Label(savingURL == url ? "Saving…" : "Save", systemImage: "bookmark")
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(p.secondaryText)
            }
            .buttonStyle(.plain)
            .disabled(savingURL == url)
        }
    }

    private func saveLink(_ url: String) {
        savingURL = url
        Task {
            defer { savingURL = nil }
            do {
                _ = try await context.store.mutate(
                    API.saveLibraryLink(body: API.LibraryLinkSave(messageId: env.messageId, url: url)),
                    invalidating: QueryInvalidation(resources: ["library"])
                )
                savedURLs.insert(url)
            } catch {
                context.showToast(ToastItemModel(id: "briefing.save.err", title: "Couldn’t save link", tone: .error))
            }
        }
    }

    private func resolveAccent(_ raw: String?, index: Int) -> Color {
        if let raw {
            if raw.hasPrefix("#"), let hex = Color(hex: raw) {
                return hex
            }
            switch raw.lowercased() {
            case "blue": return Color(red: 0.18, green: 0.49, blue: 0.96)
            case "indigo": return Color(red: 0.36, green: 0.36, blue: 0.90)
            case "purple": return Color(red: 0.58, green: 0.34, blue: 0.90)
            case "teal": return Color(red: 0.10, green: 0.64, blue: 0.66)
            case "green", "positive": return ChatVizPalette.toneColor("positive", theme: theme)
            case "amber", "warning": return ChatVizPalette.toneColor("warning", theme: theme)
            case "orange": return Color(red: 0.92, green: 0.47, blue: 0.14)
            case "red", "negative": return ChatVizPalette.toneColor("negative", theme: theme)
            case "pink": return Color(red: 0.88, green: 0.30, blue: 0.56)
            case "slate", "gray": return Color(red: 0.42, green: 0.47, blue: 0.55)
            case "accent": return theme.palette.accent
            default: break
            }
        }
        return ChatVizPalette(theme: theme).seriesColor(at: index)
    }
}

// MARK: - Hero Artwork / Fallback Banner

private struct BriefingHeroMedia: View {
    @Environment(\.vesperTheme) private var theme

    let item: ChatBriefingItem
    let proxyImageURL: String?
    let accent: Color
    let height: CGFloat
    let symbolSize: CGFloat

    @State private var useLocalFallback = false

    private var resolvedSource: String? {
        if let local = item.localImageRef {
            return useLocalFallback ? (local.fallbackPath ?? local.primaryPath) : local.primaryPath
        }
        if let proxyImageURL, !proxyImageURL.isEmpty {
            return proxyImageURL
        }
        return item.externalImageUrl()
    }

    var body: some View {
        if let source = resolvedSource {
            AuthenticatedImageView(
                source: source,
                maxPixel: height > 140 ? 1200 : 480,
                content: { image in
                    image
                        .resizable()
                        .aspectRatio(contentMode: .fill)
                        .frame(maxWidth: .infinity)
                        .frame(height: height)
                        .clipped()
                },
                placeholder: {
                    editorialBanner(showSpinner: true)
                },
                failure: {
                    editorialBanner(showSpinner: false)
                        .onAppear {
                            if !useLocalFallback, let local = item.localImageRef, local.fallbackPath != nil {
                                useLocalFallback = true
                            }
                        }
                }
            )
            .id(source)
            .onChange(of: item.image) { _, _ in
                useLocalFallback = false
            }
        } else {
            editorialBanner(showSpinner: false)
        }
    }

    private func editorialBanner(showSpinner: Bool) -> some View {
        let isDark = theme.mode == .dark
        let baseStart = accent.opacity(isDark ? 0.42 : 0.24)
        let baseEnd = accent.opacity(isDark ? 0.16 : 0.08)

        return ZStack {
            LinearGradient(
                colors: [baseStart, baseEnd, theme.palette.surface.opacity(isDark ? 0.85 : 0.5)],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )

            // Subtle ambient highlight orbs for depth without clutter.
            Circle()
                .fill(accent.opacity(isDark ? 0.22 : 0.16))
                .frame(width: height * 1.15, height: height * 1.15)
                .blur(radius: 28)
                .offset(x: -height * 0.45, y: -height * 0.22)

            Circle()
                .fill(accent.opacity(isDark ? 0.14 : 0.10))
                .frame(width: height * 0.85, height: height * 0.85)
                .blur(radius: 24)
                .offset(x: height * 0.6, y: height * 0.35)

            if showSpinner {
                ProgressView()
                    .controlSize(.small)
            } else {
                Image(systemName: defaultSymbol)
                    .font(.system(size: symbolSize, weight: .light))
                    .foregroundStyle(accent.opacity(isDark ? 0.85 : 0.72))
            }
        }
        .frame(maxWidth: .infinity)
        .frame(height: height)
        .clipped()
    }

    private var defaultSymbol: String {
        if let icon = item.icon, !icon.isEmpty {
            return icon
        }
        let lower = (item.tag ?? "").lowercased()
        if lower.contains("tech") || lower.contains("ai") || lower.contains("chip") { return "cpu" }
        if lower.contains("sci") || lower.contains("space") { return "sparkles" }
        if lower.contains("econ") || lower.contains("market") || lower.contains("finan") { return "chart.line.uptrend.xyaxis" }
        if lower.contains("polic") || lower.contains("world") || lower.contains("global") { return "globe.americas" }
        if lower.contains("energ") || lower.contains("climat") { return "bolt.fill" }
        if lower.contains("sport") { return "trophy" }
        if lower.contains("secur") || lower.contains("cyber") { return "shield.lefthalf.filled" }
        return "newspaper"
    }
}

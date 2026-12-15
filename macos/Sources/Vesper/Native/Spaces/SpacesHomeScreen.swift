import SwiftUI
import VesperCore

/// Cross-space attention and a directory ordered by the latest activity.
struct SpacesHomeScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var watchedKeys: [QueryKey] = []

    @State private var showInFlight = false
    @State private var hoveredId: String?

    private static let inboxRequest = API.listInbox()
    private static let spacesRequest = API.listChatSpaces()
    private static let allChatsRequest = SpacesLogic.allSpaceChatsRequest
    private static let allBranchesRequest = API.listAllChatSpaceBranches()
    private static let personasRequest = API.listPersonas()

    var body: some View {
        let p = theme.palette
        let spacesEntry = context.store.entry(Self.spacesRequest)
        let rawSpaces = spacesEntry.data?.spaces ?? []
        let spaces = SpacesLogic.sortSpacesByActivity(rawSpaces)
        let allChats = context.store.entry(Self.allChatsRequest).data?.chats ?? []
        let spaceChats = allChats.filter { $0.space != nil }
        let latestTitles = Dictionary(
            SpacesLogic.sortChats(spaceChats, sort: .newest).compactMap { chat -> (String, String)? in
                guard let id = chat.space?.id, !chat.title.isEmpty else { return nil }
                return (id, chat.title)
            }, uniquingKeysWith: { first, _ in first }
        )
        let inFlightChats = SpacesLogic.inFlightChats(spaceChats)
        let inbox = context.store.entry(Self.inboxRequest)
        let activeBranches = SpacesLogic.activeBranches(
            context.store.entry(Self.allBranchesRequest).data?.branches ?? []
        )
        let waiting = SpaceAttention.rows(
            spaces: spaces, chats: spaceChats, inbox: inbox.data?.items ?? [], branches: activeBranches
        )
        let personas = context.store.entry(Self.personasRequest).data?.personas ?? []
        let spaceById = Dictionary(spaces.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })

        let runningSpaceIds = Set(inFlightChats.filter { $0.state == .running }.compactMap { $0.space?.id })
        let unreadSpaceIds = Set(inFlightChats.filter { $0.unread > 0 }.compactMap { $0.space?.id })
        let activeBranchCounts = Dictionary(grouping: activeBranches.compactMap(\.spaceId), by: { $0 }).mapValues(\.count)

        let currentChrome = NativeChrome(
            title: "Spaces",
            toolbarItems: [
                ShellToolbarItem(id: "spaces.new", label: "New space", icon: "plus", kind: .button, accent: true, showsLabel: true),
            ],
            navigator: SpacesLogic.navModel(
                spaces: spaces,
                activeSpaceId: nil,
                allSpaceChats: spaceChats,
                personas: personas,
                origin: context.baseURL(),
                showingAllSpaces: true
            )
        )

        let findTexts = spaces.map(Self.spaceSearchText)

        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 24) {
                    HStack {
                        Text("All spaces").vesperText(.display, theme)
                        Spacer()
                        if !spaces.isEmpty {
                            Button { context.window()?.showFindBar() } label: {
                                Label("Find", systemImage: "magnifyingglass")
                                    .foregroundStyle(p.secondaryText)
                            }
                            .buttonStyle(.plain)
                            .help("Find a space (⌘F)")
                        }
                    }

                    if let error = spacesEntry.error, spaces.isEmpty {
                        HStack(spacing: 10) {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                            VStack(alignment: .leading, spacing: 2) {
                                Text("Couldn\u{2019}t load spaces")
                                    .font(.system(size: 13, weight: .semibold))
                                Text(error.userMessage)
                                    .font(.system(size: 12))
                                    .foregroundStyle(p.secondaryText)
                            }
                            Spacer()
                            Button("Retry") {
                                Task { _ = await context.store.refetch(Self.spacesRequest) }
                            }
                            .buttonStyle(.bordered)
                        }
                        .padding(14)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
                        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
                    } else if spacesEntry.data == nil {
                        ProgressView("Loading spaces\u{2026}")
                            .padding(.vertical, 24)
                    } else if spaces.isEmpty {
                        VStack(spacing: 12) {
                            Image(systemName: "square.stack.3d.up")
                                .font(.system(size: 26))
                                .foregroundStyle(p.tertiaryText)
                            Text("Create your first Space")
                                .vesperText(.heading, theme)
                            Text("Group chats around a repo, a Knowledge folder, or a long-running project with shared instructions and memory.")
                                .vesperText(.body, theme)
                                .foregroundStyle(p.secondaryText)
                                .multilineTextAlignment(.center)
                                .frame(maxWidth: 440)
                            Button {
                                context.navigate("/spaces/new")
                            } label: {
                                Label("New space", systemImage: "plus")
                            }
                            .buttonStyle(.borderedProminent)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(32)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 12))
                        .overlay(RoundedRectangle(cornerRadius: 12).stroke(p.border))
                    } else {
                        if let error = inbox.error {
                            HStack {
                                Text(error.userMessage).foregroundStyle(p.secondaryText)
                                Button("Retry inbox") { Task { await context.store.refetch(Self.inboxRequest) } }
                            }
                        }
                        if !waiting.isEmpty {
                            waitingSection(waiting, p: p)
                        }
                        VStack(alignment: .leading, spacing: 8) {
                            HStack {
                                Text("Spaces  \(spaces.count)").vesperText(.heading, theme)
                                Spacer()
                                Label("Last activity", systemImage: "arrow.down")
                                    .font(theme.font(.small))
                                    .foregroundStyle(p.tertiaryText)
                            }
                            .padding(.horizontal, 10)
                            LazyVStack(spacing: 2) {
                                ForEach(Array(spaces.enumerated()), id: \.element.id) { index, space in
                                    spaceRow(
                                        space: space,
                                        subtitle: latestTitles[space.id] ?? space.description,
                                        index: index,
                                        isRunning: runningSpaceIds.contains(space.id),
                                        hasUnread: unreadSpaceIds.contains(space.id),
                                        branchCount: activeBranchCounts[space.id] ?? 0,
                                        p: p
                                    )
                                    .id(space.id)
                                }
                            }
                        }

                        if !inFlightChats.isEmpty || !activeBranches.isEmpty {
                            DisclosureGroup("In flight", isExpanded: $showInFlight) {
                                inFlightSection(chats: inFlightChats, branches: activeBranches, spaceById: spaceById, p: p)
                            }
                            .padding(.horizontal, 10)
                        }
                    }
                }
                .frame(maxWidth: 1040, alignment: .leading)
                .padding(.horizontal, 36)
                .padding(.vertical, 24)
                .frame(maxWidth: .infinity)
            }
            .onChange(of: context.find.current) { _, idx in
                guard let idx, idx < spaces.count else { return }
                withAnimation(.easeOut(duration: 0.16)) {
                    proxy.scrollTo(spaces[idx].id, anchor: .center)
                }
            }
        }
        .onChange(of: findTexts, initial: true) { _, next in
            context.find.texts = next
        }
        .onAppear {
            syncWatches()
            context.chrome = currentChrome
            installCommands()
        }
        .onChange(of: currentChrome) { _, next in
            context.chrome = next
        }
        .onDisappear {
            context.onCommand = nil
            context.find.texts = []
            for key in watchedKeys { context.store.stopObserving(key) }
            watchedKeys = []
        }
    }

    private func waitingSection(_ rows: [SpaceAttention], p: NativePalette) -> some View {
        let tint = theme.swiftUIColor("state-waiting", fallback: .orange)
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 7) {
                Image(systemName: "hand.raised.fill").foregroundStyle(tint)
                Text("Waiting on you").vesperText(.heading, theme)
                Text("\(rows.count)").font(theme.font(.small)).foregroundStyle(tint)
            }
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            .padding(.horizontal, 10)
            VStack(spacing: 0) {
                ForEach(rows) { row in
                    Button {
                        if row.href.hasPrefix("/") { context.navigate(row.href) }
                        else { context.openExternal(row.href) }
                    } label: {
                        HStack(spacing: 10) {
                            spacePill(name: row.space.name, color: row.space.color, p: p)
                            VStack(alignment: .leading, spacing: 3) {
                                Text(row.title).font(theme.font(.body).weight(.medium))
                                    .foregroundStyle(p.text).lineLimit(1)
                                if !row.detail.isEmpty {
                                    Text(row.detail).font(theme.font(.small))
                                        .foregroundStyle(p.secondaryText).lineLimit(1)
                                }
                            }
                            Spacer(minLength: 4)
                            Text(APIDate.shortAgo(row.timestamp)).font(theme.font(.small))
                                .foregroundStyle(p.tertiaryText)
                            Text(row.action).font(theme.font(.small).weight(.medium)).foregroundStyle(p.accent)
                        }
                        .padding(12)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .background(hoveredId == row.id ? p.hover : Color.clear)
                    .onHover { hoveredId = $0 ? row.id : nil }
                    if row.id != rows.last?.id { Divider().padding(.horizontal, 12) }
                }
            }
            .background(tint.opacity(0.05), in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(tint.opacity(0.28)))
        }
    }

    // MARK: - Cross-Space In Flight

    private func inFlightSection(
        chats: [API.ChatSession],
        branches: [API.ChatSpaceBranch],
        spaceById: [String: API.ChatSpace],
        p: NativePalette
    ) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            VStack(spacing: 6) {
                ForEach(chats, id: \.id) { chat in
                    Button {
                        context.navigate("/chat/\(chat.id)")
                    } label: {
                        HStack(spacing: 8) {
                            Circle()
                                .fill(chat.state == .running
                                    ? theme.swiftUIColor("state-done", fallback: .green)
                                    : theme.swiftUIColor("state-human", fallback: .purple))
                                .frame(width: 7, height: 7)
                            if let sp = chat.space {
                                spacePill(name: sp.name, color: sp.color, p: p)
                            }
                            Text(chat.title.isEmpty ? "Untitled chat" : chat.title)
                                .font(.system(size: 13, weight: .medium))
                                .foregroundStyle(p.text)
                                .lineLimit(1)
                            Spacer()
                            Text(chat.state == .running ? "Running" : "\(chat.unread) unread")
                                .font(.system(size: 11))
                                .foregroundStyle(p.secondaryText)
                        }
                        .padding(.horizontal, 12)
                        .padding(.vertical, 8)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                    }
                    .buttonStyle(.plain)
                }

                ForEach(branches, id: \.spaceBranchKey) { b in
                    HStack(spacing: 8) {
                        Image(systemName: "arrow.triangle.branch")
                            .font(.system(size: 11))
                            .foregroundStyle(p.accent)
                        if let sid = b.spaceId, let sp = spaceById[sid] {
                            Button {
                                context.navigate("/spaces/\(sp.id)")
                            } label: {
                                spacePill(name: sp.name, color: sp.color, p: p)
                            }
                            .buttonStyle(.plain)
                        } else if let name = b.spaceName, !name.isEmpty {
                            spacePill(name: name, color: .green, p: p)
                        }
                        Text(b.branch)
                            .font(.system(size: 12, weight: .medium, design: .monospaced))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                        Text(enPrCrRepoName(url: b.repoUrl))
                            .font(.system(size: 11))
                            .foregroundStyle(p.tertiaryText)
                        Text(SpacesLogic.branchStatusLabel(for: b))
                            .font(.system(size: 10, weight: .medium))
                            .foregroundStyle(p.secondaryText)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(p.background, in: Capsule())
                            .overlay(Capsule().stroke(p.border))
                        Spacer()
                        if let prUrl = b.prUrl, !prUrl.isEmpty {
                            Button(b.prNumber.map { "PR #\($0) \u{2197}" } ?? "PR \u{2197}") {
                                context.openExternal(prUrl)
                            }
                            .buttonStyle(.plain)
                            .font(.system(size: 11, weight: .medium))
                            .foregroundStyle(p.accent)
                        }
                        Button("Chat \u{2192}") { context.navigate("/chat/\(b.chatId)") }
                            .buttonStyle(.plain)
                            .font(.system(size: 11))
                            .foregroundStyle(p.secondaryText)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                }
            }
        }
    }

    // MARK: - Space rows

    private static func spaceSearchText(_ space: API.ChatSpace) -> String {
        [space.name, space.description].joined(separator: " ")
    }

    private func spaceRow(
        space: API.ChatSpace, subtitle: String, index: Int, isRunning: Bool, hasUnread: Bool, branchCount: Int, p: NativePalette
    ) -> some View {
        let current = context.find.current == index && !context.find.query.isEmpty
        let match = context.find.matches(Self.spaceSearchText(space))
        return Button {
            context.navigate("/spaces/\(space.id)")
        } label: {
            HStack(spacing: 12) {
                spaceTile(name: space.name, color: space.color, size: 34)
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(space.name).font(theme.font(.body).weight(.semibold)).foregroundStyle(p.text)
                        if isRunning || hasUnread {
                            Circle()
                                .fill(theme.swiftUIColor(isRunning ? "state-done" : "state-human", fallback: p.accent))
                                .frame(width: 7, height: 7)
                                .accessibilityLabel(isRunning ? "Running" : "Unread")
                        }
                    }
                    if !subtitle.isEmpty {
                        Text(subtitle).font(theme.font(.small)).foregroundStyle(p.secondaryText)
                    }
                }
                .lineLimit(1)
                Spacer(minLength: 4)
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 6) {
                        if let rc = space.repoCount, rc > 0 {
                            metaBadge(icon: "chevron.left.forwardslash.chevron.right", text: "\(rc)", p: p)
                                .accessibilityLabel("\(rc) repositories")
                        }
                        if let kc = space.knowledgeCount, kc > 0 {
                            metaBadge(icon: "book.closed", text: "\(kc)", p: p)
                                .accessibilityLabel("\(kc) Knowledge links")
                        }
                        if let tc = space.openTaskCount, tc > 0 {
                            metaBadge(icon: "checklist", text: "\(tc)", p: p)
                                .accessibilityLabel("\(tc) open tasks")
                        }
                        if branchCount > 0 {
                            metaBadge(icon: "arrow.triangle.branch", text: "\(branchCount)", accent: true, p: p)
                                .accessibilityLabel("\(branchCount) active branches")
                        }
                    }
                    .fixedSize()
                    Color.clear.frame(width: 0, height: 0)
                }
                Text("\(space.chatCount) chat\(space.chatCount == 1 ? "" : "s")")
                    .font(theme.font(.small)).foregroundStyle(p.secondaryText)
                if let persona = space.persona {
                    WorkPersonaAvatarView(id: persona.id, handle: nil, name: persona.name, size: 20, active: false)
                }
                Text(APIDate.shortAgo(space.lastActivityAt ?? space.updatedAt))
                    .font(theme.font(.small).monospacedDigit())
                    .foregroundStyle(p.tertiaryText)
                    .frame(minWidth: 48, alignment: .trailing)
                Image(systemName: "chevron.right").font(theme.font(.micro)).foregroundStyle(p.tertiaryText)
            }
            .padding(12)
            .background(match ? p.selected : hoveredId == space.id ? p.hover : Color.clear, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).stroke(current ? p.accent : .clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hoveredId = $0 ? space.id : nil }
        .contextMenu {
            Button("Open in New Tab") { context.openInNewTab("/spaces/\(space.id)") }
        }
    }

    private func spaceTile(name: String, color: API.ChatSpaceColor, size: CGFloat) -> some View {
        let bg = Color(cssHex: SpacesLogic.colorHex(for: color)) ?? .green
        return Text(shWsSpacesInitial(name: name))
            .font(.system(size: size * 0.48, weight: .bold))
            .foregroundStyle(Color.black.opacity(0.75))
            .frame(width: size, height: size)
            .background(bg, in: RoundedRectangle(cornerRadius: 8))
    }

    private func spacePill(name: String, color: API.ChatSpaceColor, p: NativePalette) -> some View {
        let dot = Color(cssHex: SpacesLogic.colorHex(for: color)) ?? .green
        return HStack(spacing: 4) {
            Circle().fill(dot).frame(width: 6, height: 6)
            Text(name)
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(p.secondaryText)
                .lineLimit(1)
        }
        .padding(.horizontal, 7)
        .padding(.vertical, 2)
        .background(p.background, in: Capsule())
        .overlay(Capsule().stroke(p.border))
    }

    private func metaBadge(icon: String, text: String, accent: Bool = false, p: NativePalette) -> some View {
        HStack(spacing: 3) {
            Image(systemName: icon)
                .font(theme.scaledFont(size: 9.5))
            Text(text)
                .font(theme.scaledFont(size: 10.5, weight: .medium))
        }
        .foregroundStyle(accent ? p.accent : p.secondaryText)
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(p.background, in: Capsule())
        .overlay(Capsule().stroke(p.border))
    }

    // MARK: - Watches & Commands

    private func syncWatches() {
        for key in watchedKeys { context.store.stopObserving(key) }
        watchedKeys = []

        func watch<T: Decodable & Sendable>(_ req: APIRequest<T>) {
            context.store.observe(req)
            context.store.load(req)
            watchedKeys.append(req.key)
        }

        watch(Self.spacesRequest)
        watch(Self.inboxRequest)
        watch(Self.allChatsRequest)
        watch(Self.allBranchesRequest)
        watch(Self.personasRequest)
    }

    private func installCommands() {
        context.onCommand = { cmd in
            if let navAction = SpacesLogic.navAction(for: cmd) {
                switch navAction {
                case .newSpace: context.navigate("/spaces/new")
                case .openSpace(let id, let newTab):
                    if newTab { context.openInNewTab("/spaces/\(id)") } else { context.navigate("/spaces/\(id)") }
                case .openChat(let id, let newTab):
                    if newTab { context.openInNewTab("/chat/\(id)") } else { context.navigate("/chat/\(id)") }
                }
                return
            }
            if case .toolbarAction(let itemId, _) = cmd, itemId == "spaces.new" {
                context.navigate("/spaces/new")
            }
        }
    }
}

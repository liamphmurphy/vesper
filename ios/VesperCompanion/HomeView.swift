import SwiftUI
import VesperCore

/// The phone's Home, in the desktop Home's order: the local-time sky and greeting, "Ask Vesper",
/// what needs the person, what is running right now, and recent chats to continue. Needs You and
/// Activity open on this tab's stack, so their badges and links stay one tap from anywhere.
struct HomeView: View {
    let connection: CompanionConnectionManager
    @Bindable var router: AppRouter
    let needsYou: NeedsYouStore

    @State private var runs: [API.Run] = []
    @State private var chats: [API.ChatSession] = []
    @State private var loadedOnce = false
    @State private var refreshTick = 0
    @State private var ask = ""
    @FocusState private var askFocused: Bool

    private static let runsReq = API.listRuns(state: .live)
    private static let chatsReq = API.listChats(archived: false)

    var body: some View {
        NavigationStack(path: $router.homePath) {
            TimelineView(.everyMinute) { timeline in
                let hour = Calendar.current.component(.hour, from: timeline.date)
                ScrollView {
                    VStack(alignment: .leading, spacing: 24) {
                        header(date: timeline.date, hour: hour)
                        // The sky stays full-bleed; cards keep a readable measure on iPad.
                        VStack(alignment: .leading, spacing: 24) {
                            askCard
                                .padding(.horizontal, 16)
                                .padding(.top, -36)
                            needsYouSection
                            rightNowSection
                            continueSection
                        }
                        .frame(maxWidth: 760)
                        .frame(maxWidth: .infinity)
                    }
                    .padding(.bottom, 24)
                }
                .ignoresSafeArea(edges: .top)
            }
            .overlay(alignment: .topTrailing) { moreButton }
            .duskScreen()
            .toolbar(.hidden, for: .navigationBar)
            .refreshable { await reload() }
            .task(id: "\(connection.state)|\(refreshTick)") {
                if refreshTick > 0 { try? await Task.sleep(for: .seconds(1)) }
                guard !Task.isCancelled else { return }
                await load()
            }
            .onChange(of: connection.eventVersion) { _, _ in refreshTick += 1 }
            .navigationDestination(for: HomeRoute.self) { route in
                switch route {
                case .needsYou:
                    NeedsYouView(store: needsYou)
                case .activity:
                    ActivityView(connection: connection)
                }
            }
            .navigationDestination(for: NeedsYouRoute.self) { route in
                NeedsYouDetailView(store: needsYou, route: route)
            }
            .navigationDestination(for: ActivityRoute.self) { route in
                switch route {
                case .run(let id):
                    ActivityRunDetailView(connection: connection, runId: id)
                }
            }
        }
    }

    // MARK: - Header

    private func header(date: Date, hour: Int) -> some View {
        ZStack(alignment: .bottomLeading) {
            HomeSkyView(hour: hour)
                .frame(height: 230)
            VStack(alignment: .leading, spacing: 4) {
                Text(date.formatted(.dateTime.weekday(.wide).month(.wide).day()))
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(Dusk.text.opacity(0.82))
                Text(Self.greeting(hour: hour))
                    .font(.largeTitle.weight(.semibold))
                    .foregroundStyle(Dusk.text)
            }
            .shadow(color: Dusk.bg.opacity(0.7), radius: 8)
            .padding(.horizontal, 18)
            .padding(.bottom, 52)
            .frame(maxWidth: 760, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }

    /// Opens the More sheet; it sits on the safe area, not the scrolled sky, so it clears the
    /// status bar.
    private var moreButton: some View {
        Button {
            router.openMore()
        } label: {
            Image(systemName: "person.crop.circle")
                .font(.title2)
                .foregroundStyle(Dusk.text)
                .frame(width: 44, height: 44)
                .background(.ultraThinMaterial, in: Circle())
        }
        .accessibilityLabel("More")
        .padding(.trailing, 16)
    }

    static func greeting(hour: Int) -> String {
        switch hour {
        case 5..<12: "Good morning"
        case 12..<17: "Good afternoon"
        case 17..<22: "Good evening"
        default: "Good night"
        }
    }

    // MARK: - Ask Vesper

    private var askCard: some View {
        let trimmed = ask.trimmingCharacters(in: .whitespacesAndNewlines)
        return HStack(alignment: .bottom, spacing: 10) {
            TextField("Ask Vesper", text: $ask, axis: .vertical)
                .lineLimit(1...5)
                .focused($askFocused)
                .foregroundStyle(Dusk.text)
                .submitLabel(.send)
                .onSubmit(send)
                .padding(.vertical, 6)
            Button {
                router.newChatRequest = NewChatRequest()
            } label: {
                Image(systemName: "slider.horizontal.3")
                    .font(.body.weight(.medium))
                    .foregroundStyle(Dusk.muted)
                    .frame(width: 32, height: 32)
            }
            .accessibilityLabel("New chat options")
            Button(action: send) {
                Image(systemName: "arrow.up")
                    .font(.body.weight(.semibold))
                    .foregroundStyle(trimmed.isEmpty ? Dusk.soft : Dusk.bg)
                    .frame(width: 32, height: 32)
                    .background(trimmed.isEmpty ? Dusk.raised : Dusk.accent, in: Circle())
            }
            .disabled(trimmed.isEmpty)
            .accessibilityLabel("Send")
        }
        .padding(.leading, 14)
        .padding(.trailing, 8)
        .padding(.vertical, 8)
        .duskCard(radius: 16)
        .shadow(color: .black.opacity(0.18), radius: 14, y: 6)
    }

    private func send() {
        let prompt = ask.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !prompt.isEmpty else { return }
        router.newChatRequest = NewChatRequest(prompt: prompt)
        ask = ""
        askFocused = false
    }

    // MARK: - Needs you

    private var needsYouSection: some View {
        let sections = CompanionNeedsYouLogic.sections(needsYou.items)
        return VStack(alignment: .leading, spacing: 10) {
            HomeSectionHeader(title: "Needs you", count: needsYou.total, countTint: Dusk.human) {
                NavigationLink("See all", value: HomeRoute.needsYou)
            }
            if sections.isEmpty {
                HomeQuietLine(
                    symbol: needsYou.loadedOnce ? "checkmark.circle.fill" : "hourglass",
                    tint: needsYou.loadedOnce ? Dusk.done : Dusk.soft,
                    text: needsYou.loadedOnce ? "Nothing is waiting on you." : "Checking…"
                )
            } else {
                VStack(alignment: .leading, spacing: 12) {
                    // At most three rows across the groups, the most urgent group first.
                    ForEach(Self.previewLimits(sections.map(\.count), total: 3), id: \.index) { slot in
                        NeedsYouRows(store: needsYou, kind: sections[slot.index].kind, limit: slot.limit)
                    }
                }
                .buttonStyle(.plain)
                .foregroundStyle(Dusk.text)
                .padding(14)
                .frame(maxWidth: .infinity, alignment: .leading)
                .duskCard()
            }
        }
        .padding(.horizontal, 16)
    }

    struct PreviewSlot: Equatable {
        let index: Int
        let limit: Int
    }

    /// Splits `total` preview rows across groups in order, skipping groups once the budget is spent.
    static func previewLimits(_ counts: [Int], total: Int) -> [PreviewSlot] {
        var left = total
        var slots: [PreviewSlot] = []
        for (index, count) in counts.enumerated() where left > 0 && count > 0 {
            let take = min(count, left)
            slots.append(PreviewSlot(index: index, limit: take))
            left -= take
        }
        return slots
    }

    // MARK: - Right now

    private var rightNowSection: some View {
        let liveRuns = CompanionActivityLogic.liveRuns(runs)
        let replying = CompanionActivityLogic.runningChats(chats)
        return VStack(alignment: .leading, spacing: 10) {
            HomeSectionHeader(title: "Right now", count: liveRuns.count + replying.count, countTint: Dusk.accent) {
                NavigationLink("Activity", value: HomeRoute.activity)
            }
            if liveRuns.isEmpty && replying.isEmpty {
                HomeQuietLine(
                    symbol: "moon.zzz.fill",
                    tint: Dusk.soft,
                    text: loadedOnce ? "Nothing running." : "Checking…"
                )
            } else {
                VStack(spacing: 0) {
                    ForEach(replying, id: \.id) { chat in
                        Button {
                            router.openChat(id: chat.id, title: chat.title.isEmpty ? "Chat" : chat.title)
                        } label: {
                            HomeWorkRow(
                                harness: chat.harness.rawValue,
                                title: chat.title.isEmpty ? "Untitled chat" : chat.title,
                                detail: chat.speaker?.name ?? chat.persona?.name ?? chat.agent.name,
                                status: "Replying"
                            )
                        }
                    }
                    ForEach(liveRuns, id: \.id) { run in
                        NavigationLink(value: ActivityRoute.run(run.id)) {
                            HomeWorkRow(
                                harness: run.harness,
                                title: CompanionActivityLogic.title(of: run),
                                detail: run.agent.name,
                                status: CompanionActivityLogic.needsAttention(run) ? "Needs you" : "Working",
                                attention: CompanionActivityLogic.needsAttention(run)
                            )
                        }
                    }
                }
                .buttonStyle(.plain)
                .duskCard()
            }
        }
        .padding(.horizontal, 16)
    }

    // MARK: - Continue

    private var continueSection: some View {
        let running = Set(CompanionActivityLogic.runningChats(chats).map(\.id))
        let recent = chats
            .filter { !running.contains($0.id) && !$0.archived }
            .sorted { ($0.lastMessageAt ?? $0.updatedAt) > ($1.lastMessageAt ?? $1.updatedAt) }
            .prefix(4)
        return VStack(alignment: .leading, spacing: 10) {
            HomeSectionHeader(title: "Continue", count: nil, countTint: Dusk.accent) {
                Button("Chats") { router.tab = .chats }
            }
            if !recent.isEmpty {
                VStack(spacing: 0) {
                    ForEach(Array(recent), id: \.id) { chat in
                        Button {
                            router.openChat(id: chat.id, title: chat.title.isEmpty ? "Chat" : chat.title)
                        } label: {
                            HomeChatRow(chat: chat)
                        }
                    }
                }
                .buttonStyle(.plain)
                .duskCard()
            } else if loadedOnce {
                HomeQuietLine(symbol: "bubble.left", tint: Dusk.soft, text: "Your recent chats show up here.")
            }
        }
        .padding(.horizontal, 16)
    }

    // MARK: - Loading

    private func reload() async {
        async let needs: () = needsYou.load()
        await load()
        await needs
    }

    private func load() async {
        let store = connection.queryStore
        if !loadedOnce {
            runs = store.entry(Self.runsReq).data?.runs ?? runs
            chats = store.entry(Self.chatsReq).data?.chats ?? chats
        }
        guard connection.apiClient != nil else { return }
        async let runsEntry = store.refetch(Self.runsReq)
        async let chatsEntry = store.refetch(Self.chatsReq)
        let (r, c) = await (runsEntry, chatsEntry)
        if let data = r.data { runs = data.runs }
        if let data = c.data { chats = data.chats }
        loadedOnce = true
    }
}

// MARK: - Pieces

private struct HomeSectionHeader<Trailing: View>: View {
    let title: String
    let count: Int?
    let countTint: Color
    @ViewBuilder var trailing: () -> Trailing

    var body: some View {
        HStack(spacing: 8) {
            Text(title)
                .font(.headline)
                .foregroundStyle(Dusk.text)
            if let count, count > 0 {
                Text("\(count)")
                    .font(.caption.weight(.semibold).monospacedDigit())
                    .foregroundStyle(countTint)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 1)
                    .background(countTint.opacity(0.16), in: Capsule())
            }
            Spacer()
            trailing()
                .font(.subheadline.weight(.medium))
                .foregroundStyle(Dusk.accent)
        }
        .accessibilityElement(children: .combine)
    }
}

private struct HomeQuietLine: View {
    let symbol: String
    let tint: Color
    let text: String

    var body: some View {
        Label {
            Text(text).foregroundStyle(Dusk.muted)
        } icon: {
            Image(systemName: symbol).foregroundStyle(tint)
        }
        .font(.subheadline)
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .duskCard()
    }
}

private struct HomeWorkRow: View {
    let harness: String
    let title: String
    let detail: String
    let status: String
    var attention = false

    var body: some View {
        HStack(spacing: 12) {
            HarnessBadge(harness: harness, tint: attention ? Dusk.human : Dusk.accent)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(Dusk.text)
                    .lineLimit(1)
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(Dusk.muted)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            HStack(spacing: 5) {
                LivePulseDot(color: attention ? Dusk.human : Dusk.accent, size: 6, active: !attention)
                Text(status)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(attention ? Dusk.human : Dusk.accent)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .contentShape(Rectangle())
    }
}

private struct HomeChatRow: View {
    let chat: API.ChatSession

    var body: some View {
        HStack(spacing: 12) {
            HarnessBadge(harness: chat.harness.rawValue, tint: Dusk.violet)
            VStack(alignment: .leading, spacing: 2) {
                Text(chat.title.isEmpty ? "Untitled chat" : chat.title)
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(Dusk.text)
                    .lineLimit(1)
                if let preview = chat.preview, !preview.isEmpty {
                    Text(preview)
                        .font(.caption)
                        .foregroundStyle(Dusk.muted)
                        .lineLimit(1)
                }
            }
            Spacer(minLength: 8)
            if let when = APIDate.parse(chat.lastMessageAt ?? chat.updatedAt) {
                Text(when.formatted(.relative(presentation: .named)))
                    .font(.caption2)
                    .foregroundStyle(Dusk.soft)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .contentShape(Rectangle())
    }
}

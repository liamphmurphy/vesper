import SwiftUI
import VesperCore

/// FSRS-5 Active Retention Studio: keyboard-driven flashcard review queue, live interval previews,
/// retention telemetry strip, deck filters, card browser, and new-card composer.
struct RetentionStudioView: View {
    enum StudioTab: String, CaseIterable, Hashable {
        case review
        case browse

        var label: String {
            switch self {
            case .review: return "Review Session"
            case .browse: return "All Cards"
            }
        }
    }

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    var onDueCountChange: ((Int) -> Void)? = nil

    @State private var activeTab: StudioTab = .review
    @State private var selectedDeck: String? = nil
    @State private var loading = true
    @State private var errorMessage: String?

    @State private var queue: RetentionQueueResponse = RetentionQueueResponse()
    @State private var cards: [RetentionCard] = []
    @State private var searchQuery = ""

    // Review session state
    @State private var answerRevealed = false
    @State private var hintExpanded = false
    @State private var submittingRating = false
    @State private var cardShownAt = Date()
    @State private var newCardSheetOpen = false
    @FocusState private var stageFocused: Bool

    private var currentItem: RetentionQueueItem? {
        queue.due.first
    }

    private var filteredCards: [RetentionCard] {
        let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return cards }
        return cards.filter { card in
            card.front.lowercased().contains(q)
                || card.back.lowercased().contains(q)
                || card.deck.lowercased().contains(q)
                || card.sourceTitle.lowercased().contains(q)
                || card.tags.contains(where: { $0.lowercased().contains(q) })
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            statsStrip
            controlsBar

            if loading && queue.stats.totalCards == 0 && cards.isEmpty {
                VStack(spacing: 12) {
                    SkeletonBar(height: 180)
                    SkeletonBar(height: 60)
                }
            } else if let errorMessage {
                QueryErrorView(message: errorMessage) {
                    Task { await reloadAll() }
                }
            } else {
                switch activeTab {
                case .review:
                    reviewStage
                case .browse:
                    allCardsBrowser
                }
            }
        }
        .task(id: selectedDeck ?? "__all__") {
            await reloadAll()
        }
        .sheet(isPresented: $newCardSheetOpen) {
            NewRetentionCardSheet(defaultDeck: selectedDeck ?? "General") { created in
                cards.insert(created, at: 0)
                Task { await reloadAll() }
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
    }

    // MARK: Stats Strip

    private var statsStrip: some View {
        let s = queue.stats
        let columns = [GridItem(.adaptive(minimum: 165), spacing: 12)]

        return LazyVGrid(columns: columns, spacing: 12) {
            kpiCard(
                label: "Due Now",
                value: "\(s.dueNow)",
                detail: "\(s.newCount) new \u{00B7} \(s.learningCount) learning",
                accent: s.dueNow > 0
            )
            kpiCard(
                label: "Reviewed Today",
                value: "\(s.reviewedToday)",
                detail: "\(s.totalCards) total cards",
                accent: false
            )
            kpiCard(
                label: "Streak",
                value: s.streakDays == 1 ? "1 day" : "\(s.streakDays) days",
                detail: s.streakDays > 0 ? "Keep momentum" : "Start today",
                accent: false
            )
            kpiCard(
                label: "Avg Retrievability",
                value: ReaderRetentionLogic.retrievabilityPercent(s.avgRetrievability),
                detail: "\(s.reviewCount) mature/review",
                accent: false
            )
        }
    }

    private func kpiCard(label: String, value: String, detail: String, accent: Bool) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.tertiaryText)
            Text(value)
                .font(.system(size: 22, weight: .semibold))
                .monospacedDigit()
                .foregroundStyle(accent ? theme.palette.accent : theme.palette.text)
            Text(detail)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
                .lineLimit(1)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    // MARK: Controls Bar (Decks + Mode + New Card)

    private var controlsBar: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                HStack(spacing: 4) {
                    ForEach(StudioTab.allCases, id: \.self) { tab in
                        let selected = activeTab == tab
                        Button {
                            activeTab = tab
                            if tab == .review {
                                stageFocused = true
                            }
                        } label: {
                            Text(tab == .browse ? "\(tab.label) (\(cards.count))" : tab.label)
                                .font(.system(size: theme.pointSize(.small), weight: selected ? .semibold : .regular))
                                .foregroundStyle(selected ? theme.palette.accent : theme.palette.secondaryText)
                                .padding(.horizontal, 12)
                                .padding(.vertical, 5)
                                .background(
                                    selected ? theme.swiftUIColor("accent-soft", fallback: theme.palette.selected) : Color.clear,
                                    in: Capsule()
                                )
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(3)
                .background(theme.palette.surface, in: Capsule())
                .overlay(Capsule().stroke(theme.palette.border))

                Spacer()

                Button {
                    Task { await reloadAll() }
                } label: {
                    Image(systemName: "arrow.clockwise")
                }
                .buttonStyle(.vesper())
                .help("Refresh queue")

                Button {
                    newCardSheetOpen = true
                } label: {
                    Label("New Card", systemImage: "plus")
                }
                .buttonStyle(.vesper(.primary))
            }

            if !queue.stats.decks.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        deckPill(name: nil, label: "All Decks", due: queue.stats.dueNow)
                        ForEach(queue.stats.decks) { deck in
                            deckPill(name: deck.name, label: deck.name, due: deck.due)
                        }
                    }
                }
            }
        }
    }

    private func deckPill(name: String?, label: String, due: Int) -> some View {
        let selected = selectedDeck == name
        return Button {
            selectedDeck = name
        } label: {
            HStack(spacing: 6) {
                Text(label)
                    .font(.system(size: theme.pointSize(.small), weight: selected ? .semibold : .regular))
                if due > 0 {
                    Text("\(due)")
                        .font(.system(size: 10, weight: .semibold, design: .monospaced))
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(
                            selected ? theme.palette.accent : theme.palette.border.opacity(0.6),
                            in: Capsule()
                        )
                        .foregroundStyle(selected ? Color.white : theme.palette.text)
                }
            }
            .foregroundStyle(selected ? theme.palette.accent : theme.palette.secondaryText)
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(
                selected ? theme.swiftUIColor("accent-soft", fallback: theme.palette.selected) : theme.palette.surface,
                in: Capsule()
            )
            .overlay(Capsule().stroke(selected ? theme.palette.accent.opacity(0.5) : theme.palette.border))
        }
        .buttonStyle(.plain)
    }

    // MARK: Review Session Stage

    @ViewBuilder
    private var reviewStage: some View {
        if let item = currentItem {
            VStack(alignment: .leading, spacing: 18) {
                // Card metadata strip
                HStack(spacing: 8) {
                    badge(text: item.card.deck, tone: "accent")
                    badge(text: stateLabel(item.card.state), tone: stateTone(item.card.state))
                    badge(
                        text: "R \(ReaderRetentionLogic.retrievabilityPercent(item.retrievability))",
                        tone: "neutral"
                    )
                    if !item.card.sourceTitle.isEmpty {
                        HStack(spacing: 4) {
                            Image(systemName: sourceSymbol(item.card.sourceKind))
                                .font(.system(size: 10))
                            Text(item.card.sourceTitle)
                                .lineLimit(1)
                        }
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.background), in: Capsule())
                    }
                    Spacer()
                    Text("\(queue.due.count) left in queue")
                        .vesperText(.small, theme)
                        .monospacedDigit()
                        .foregroundStyle(theme.palette.tertiaryText)
                }

                Divider().overlay(theme.palette.border)

                // Front
                VStack(alignment: .leading, spacing: 8) {
                    Text("PROMPT")
                        .font(.system(size: 10, weight: .semibold, design: .monospaced))
                        .foregroundStyle(theme.palette.tertiaryText)
                    MarkdownView(markdown: item.card.front, textStyle: .reading)
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                if !item.card.hint.isEmpty {
                    DisclosureGroup("Show hint", isExpanded: $hintExpanded) {
                        Text(item.card.hint)
                            .vesperText(.body, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.top, 4)
                    }
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                }

                if answerRevealed {
                    Divider().overlay(theme.palette.border)

                    VStack(alignment: .leading, spacing: 8) {
                        Text("ANSWER")
                            .font(.system(size: 10, weight: .semibold, design: .monospaced))
                            .foregroundStyle(theme.palette.tertiaryText)
                        MarkdownView(markdown: item.card.back, textStyle: .reading)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)

                    Divider().overlay(theme.palette.border)

                    // FSRS-5 Rating Buttons
                    HStack(spacing: 10) {
                        ForEach(RetentionRating.allCases, id: \.self) { rating in
                            ratingButton(rating: rating, preview: item.previews.interval(for: rating)) {
                                submitReview(item: item, rating: rating)
                            }
                        }
                    }
                    .disabled(submittingRating)
                } else {
                    HStack {
                        Spacer()
                        Button {
                            withAnimation(.easeOut(duration: 0.14)) {
                                answerRevealed = true
                            }
                        } label: {
                            HStack(spacing: 8) {
                                Text("Show Answer")
                                    .fontWeight(.semibold)
                                Text("Space")
                                    .font(.system(size: 11, design: .monospaced))
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(Color.white.opacity(0.18), in: RoundedRectangle(cornerRadius: 4))
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 4)
                        }
                        .buttonStyle(.vesper(.primary))
                        Spacer()
                    }
                    .padding(.top, 8)
                }
            }
            .padding(24)
            .frame(maxWidth: 760, alignment: .leading)
            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 14))
            .overlay(RoundedRectangle(cornerRadius: 14).stroke(theme.palette.border))
            .frame(maxWidth: .infinity, alignment: .center)
            .focusable()
            .focused($stageFocused)
            .focusEffectDisabled()
            .onAppear {
                stageFocused = true
                cardShownAt = Date()
            }
            .onChange(of: item.card.id) { _, _ in
                answerRevealed = false
                hintExpanded = false
                cardShownAt = Date()
            }
            .onKeyPress(phases: .down) { press in
                handleReviewKey(press, item: item)
            }
        } else {
            allCaughtUpState
        }
    }

    private func ratingButton(rating: RetentionRating, preview: String, action: @escaping () -> Void) -> some View {
        let fg: Color = {
            switch rating {
            case .again: return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
            case .hard: return theme.swiftUIColor("pill-human-fg", fallback: .orange)
            case .good: return theme.swiftUIColor("pill-done-fg", fallback: .green)
            case .easy: return theme.palette.accent
            }
        }()
        let bg: Color = {
            switch rating {
            case .again: return theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.12))
            case .hard: return theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.12))
            case .good: return theme.swiftUIColor("pill-done-bg", fallback: Color.green.opacity(0.12))
            case .easy: return theme.swiftUIColor("accent-soft", fallback: theme.palette.selected)
            }
        }()

        return Button(action: action) {
            VStack(spacing: 4) {
                HStack(spacing: 5) {
                    Text(rating.shortcut)
                        .font(.system(size: 10, weight: .bold, design: .monospaced))
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(fg.opacity(0.16), in: RoundedRectangle(cornerRadius: 4))
                    Text(rating.label)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                }
                Text(preview.isEmpty ? "\u{2014}" : preview)
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(fg.opacity(0.85))
            }
            .foregroundStyle(fg)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity)
            .background(bg, in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(fg.opacity(0.3)))
        }
        .buttonStyle(.plain)
    }

    private var allCaughtUpState: some View {
        VStack(spacing: 12) {
            Image(systemName: "checkmark.seal.fill")
                .font(.system(size: 32))
                .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
            Text("All caught up!")
                .vesperText(.heading, theme)
            Text(queue.stats.totalCards == 0
                 ? "Create flashcards manually, highlight a PDF or article, or sync any Learn module to start building long-term memory."
                 : "No cards are due right now. You\u{2019}ve reviewed \(queue.stats.reviewedToday) card\(queue.stats.reviewedToday == 1 ? "" : "s") today.")
                .vesperText(.body, theme)
                .foregroundStyle(theme.palette.secondaryText)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 460)
            HStack(spacing: 10) {
                Button {
                    newCardSheetOpen = true
                } label: {
                    Label("New Card", systemImage: "plus")
                }
                .buttonStyle(.vesper(.primary))
                Button("Browse Cards") {
                    activeTab = .browse
                }
                .buttonStyle(.vesper())
            }
            .padding(.top, 4)
        }
        .padding(.vertical, 52)
        .padding(.horizontal, 24)
        .frame(maxWidth: .infinity)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(theme.palette.border))
    }

    // MARK: All Cards Browser

    private var allCardsBrowser: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(theme.palette.tertiaryText)
                TextField("Search cards by front, back, deck, tag, or source\u{2026}", text: $searchQuery)
                    .textFieldStyle(.plain)
                    .vesperText(.body, theme)
                if !searchQuery.isEmpty {
                    Button { searchQuery = "" } label: {
                        Image(systemName: "xmark.circle.fill")
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))

            if filteredCards.isEmpty {
                VStack(spacing: 8) {
                    Text(cards.isEmpty ? "No flashcards yet" : "No matching cards")
                        .vesperText(.heading, theme)
                    Text(cards.isEmpty ? "Create your first card or sync a Learn module." : "Try a different search query or deck filter.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                .padding(.vertical, 40)
                .frame(maxWidth: .infinity)
                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
            } else {
                LazyVStack(alignment: .leading, spacing: 8) {
                    ForEach(filteredCards) { card in
                        browserCardRow(card)
                    }
                }
            }
        }
    }

    private func browserCardRow(_ card: RetentionCard) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                badge(text: card.deck, tone: "accent")
                badge(text: card.suspended ? "Suspended" : stateLabel(card.state), tone: card.suspended ? "blocked" : stateTone(card.state))
                if !card.sourceTitle.isEmpty {
                    Text(card.sourceTitle)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.tertiaryText)
                        .lineLimit(1)
                }
                Spacer()
                Text(String(format: "S %.1fd \u{00B7} D %.1f \u{00B7} %d reps", card.stability, card.difficulty, card.reps))
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
                Button(card.suspended ? "Resume" : "Suspend") {
                    toggleSuspend(card)
                }
                .buttonStyle(.vesper())
                Button {
                    deleteCard(card)
                } label: {
                    Image(systemName: "trash")
                }
                .buttonStyle(.vesper())
                .help("Delete card")
            }

            Text(card.front)
                .font(.system(size: theme.pointSize(.body), weight: .semibold))
                .foregroundStyle(card.suspended ? theme.palette.tertiaryText : theme.palette.text)
                .lineLimit(2)

            Text(card.back)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
                .lineLimit(2)

            if !card.dueAt.isEmpty {
                Text("Due: \(APIDate.timeline(card.dueAt))")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.tertiaryText)
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
        .opacity(card.suspended ? 0.72 : 1.0)
    }

    // MARK: Keyboard & Actions

    private func handleReviewKey(_ press: KeyPress, item: RetentionQueueItem) -> KeyPress.Result {
        guard !submittingRating else { return .ignored }
        if press.key == .space && !answerRevealed {
            withAnimation(.easeOut(duration: 0.14)) {
                answerRevealed = true
            }
            return .handled
        }
        if answerRevealed {
            switch press.characters {
            case "1": submitReview(item: item, rating: .again); return .handled
            case "2": submitReview(item: item, rating: .hard); return .handled
            case "3": submitReview(item: item, rating: .good); return .handled
            case "4": submitReview(item: item, rating: .easy); return .handled
            default: break
            }
        }
        return .ignored
    }

    private func reloadAll() async {
        loading = true
        errorMessage = nil
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            loading = false
            return
        }
        do {
            async let q = client.send(ReaderRetentionAPI.getQueue(deck: selectedDeck, limit: 100))
            async let c = client.send(ReaderRetentionAPI.listCards(deck: selectedDeck, includeSuspended: true, limit: 200))
            let (loadedQueue, loadedCards) = try await (q, c)
            queue = loadedQueue
            cards = loadedCards.cards
            onDueCountChange?(loadedQueue.stats.dueNow)
            loading = false
        } catch is CancellationError {
            return
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            loading = false
        }
    }

    private func submitReview(item: RetentionQueueItem, rating: RetentionRating) {
        guard let client = context.store.client, !submittingRating else { return }
        submittingRating = true
        let durationMs = max(0, Int(Date().timeIntervalSince(cardShownAt) * 1000))

        Task {
            defer { submittingRating = false }
            do {
                let res = try await client.send(
                    ReaderRetentionAPI.reviewCard(id: item.card.id, rating: rating, durationMs: durationMs)
                )
                context.showToast(
                    ToastItemModel(
                        id: "retention.review.\(item.card.id)",
                        title: "\(rating.label) \u{00B7} next in \(res.nextInterval)",
                        tone: .success
                    )
                )
                answerRevealed = false
                hintExpanded = false
                await reloadAll()
                stageFocused = true
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "retention.review.err",
                        title: "Couldn\u{2019}t submit review",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    private func toggleSuspend(_ card: RetentionCard) {
        guard let client = context.store.client else { return }
        let next = !card.suspended
        Task {
            do {
                let updated = try await client.send(
                    ReaderRetentionAPI.updateCard(id: card.id, UpdateRetentionCardBody(suspended: next))
                )
                if let idx = cards.firstIndex(where: { $0.id == card.id }) {
                    cards[idx] = updated
                }
                await reloadAll()
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "retention.suspend.err",
                        title: "Couldn\u{2019}t update card",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    private func deleteCard(_ card: RetentionCard) {
        guard let client = context.store.client else { return }
        Task {
            do {
                _ = try await client.send(ReaderRetentionAPI.deleteCard(id: card.id))
                cards.removeAll { $0.id == card.id }
                await reloadAll()
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "retention.del.err",
                        title: "Couldn\u{2019}t delete card",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    // MARK: Styling Helpers

    private func badge(text: String, tone: String) -> some View {
        let fg: Color = {
            switch tone {
            case "accent": return theme.palette.accent
            case "done": return theme.swiftUIColor("pill-done-fg", fallback: .green)
            case "human": return theme.swiftUIColor("pill-human-fg", fallback: .orange)
            case "blocked": return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
            default: return theme.palette.secondaryText
            }
        }()
        let bg: Color = {
            switch tone {
            case "accent": return theme.swiftUIColor("accent-soft", fallback: theme.palette.selected)
            case "done": return theme.swiftUIColor("pill-done-bg", fallback: Color.green.opacity(0.12))
            case "human": return theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.12))
            case "blocked": return theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.12))
            default: return theme.swiftUIColor("surface-sunken", fallback: theme.palette.background)
            }
        }()

        return Text(text)
            .font(.system(size: theme.pointSize(.small), weight: .semibold))
            .foregroundStyle(fg)
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(bg, in: Capsule())
    }

    private func stateLabel(_ state: String) -> String {
        switch state.lowercased() {
        case "new": return "New"
        case "learning": return "Learning"
        case "review": return "Review"
        case "relearning": return "Relearning"
        default: return state.capitalized
        }
    }

    private func stateTone(_ state: String) -> String {
        switch state.lowercased() {
        case "new": return "accent"
        case "learning": return "human"
        case "review": return "done"
        case "relearning": return "blocked"
        default: return "neutral"
        }
    }

    private func sourceSymbol(_ kind: String) -> String {
        switch kind.lowercased() {
        case "pdf": return "doc.richtext"
        case "web": return "globe"
        case "video": return "play.rectangle"
        case "course": return "graduationcap"
        default: return "bookmark"
        }
    }
}

// MARK: - New Flashcard Sheet

private struct NewRetentionCardSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let defaultDeck: String
    let onCreated: (RetentionCard) -> Void

    @State private var deck = ""
    @State private var front = ""
    @State private var back = ""
    @State private var hint = ""
    @State private var tagsText = ""
    @State private var saving = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("New FSRS-5 Flashcard")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Deck")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("General", text: $deck)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Front (Prompt / Question)")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextEditor(text: $front)
                    .font(.system(size: theme.pointSize(.body)))
                    .frame(height: 80)
                    .scrollContentBackground(.hidden)
                    .padding(6)
                    .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface), in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Back (Answer)")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextEditor(text: $back)
                    .font(.system(size: theme.pointSize(.body)))
                    .frame(height: 92)
                    .scrollContentBackground(.hidden)
                    .padding(6)
                    .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface), in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
            }

            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Hint (optional)")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    TextField("Memory cue\u{2026}", text: $hint)
                        .textFieldStyle(.roundedBorder)
                }
                VStack(alignment: .leading, spacing: 6) {
                    Text("Tags (comma-separated)")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    TextField("go, systems, fsrs", text: $tagsText)
                        .textFieldStyle(.roundedBorder)
                }
            }

            HStack {
                Spacer()
                Button("Create Card") {
                    createCard()
                }
                .buttonStyle(.vesper(.primary))
                .disabled(
                    saving
                        || front.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        || back.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )
            }
        }
        .padding(20)
        .frame(width: 520)
        .background(theme.palette.surface)
        .onAppear {
            if deck.isEmpty {
                deck = defaultDeck
            }
        }
    }

    private func createCard() {
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            return
        }
        saving = true
        errorMessage = nil
        let parsedTags = tagsText
            .split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        let body = CreateRetentionCardBody(
            deck: deck.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "General" : deck.trimmingCharacters(in: .whitespacesAndNewlines),
            front: front.trimmingCharacters(in: .whitespacesAndNewlines),
            back: back.trimmingCharacters(in: .whitespacesAndNewlines),
            hint: hint.trimmingCharacters(in: .whitespacesAndNewlines),
            tags: parsedTags
        )

        Task {
            defer { saving = false }
            do {
                let created = try await client.send(ReaderRetentionAPI.createCard(body))
                onCreated(created)
                context.showToast(ToastItemModel(id: "retention.new.\(created.id)", title: "Flashcard created", tone: .success))
                dismiss()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

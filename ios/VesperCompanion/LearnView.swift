import SwiftUI
import VesperCore

/// Reviews due flashcards on the phone: the front, a tap to reveal the back, then an
/// Again/Hard/Good/Easy rating that shows when each would bring the card back.
struct LearnView: View {
    let connection: CompanionConnectionManager

    @State private var queue: [RetentionQueueItem] = []
    @State private var stats = RetentionStats()
    @State private var deck: String?
    @State private var revealed = false
    @State private var shownAt = Date()
    @State private var rating = false
    @State private var loading = false
    @State private var loadedOnce = false
    @State private var errorMessage: String?

    private var request: APIRequest<RetentionQueueResponse> {
        ReaderRetentionAPI.getQueue(deck: deck, limit: 50)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                summary
                if let errorMessage {
                    Text(errorMessage)
                        .font(.callout)
                        .foregroundStyle(.red)
                }
                if let current = queue.first {
                    LearnCardView(item: current, revealed: revealed) {
                        withAnimation(.easeInOut(duration: 0.2)) { revealed = true }
                    }
                    if revealed {
                        ratingButtons(current)
                    } else {
                        Button {
                            withAnimation(.easeInOut(duration: 0.2)) { revealed = true }
                        } label: {
                            Text("Show Answer")
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.large)
                    }
                } else if loadedOnce || connection.apiClient == nil {
                    ContentUnavailableView(
                        "All Caught Up",
                        systemImage: "checkmark.seal",
                        description: Text(caughtUpDetail)
                    )
                    .padding(.top, 40)
                } else if loading {
                    ProgressView()
                        .frame(maxWidth: .infinity, minHeight: 200)
                }
            }
            .padding()
        }
        .duskScreen()
        .navigationTitle("Learn")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) { deckMenu }
        }
        .refreshable { await load() }
        .task(id: "\(deck ?? "")|\(connection.state)") { await load() }
    }

    private var summary: some View {
        HStack(spacing: 16) {
            LearnStat(value: CompanionKnowledgeLogic.Cards.dueCount(stats, deck: deck), label: "Due")
            LearnStat(value: stats.reviewedToday, label: "Reviewed today")
            LearnStat(value: stats.streakDays, label: "Day streak")
        }
        .frame(maxWidth: .infinity)
    }

    private var caughtUpDetail: String {
        let decks = CompanionKnowledgeLogic.Cards.decks(stats)
        if decks.isEmpty { return "Make flashcards from highlights, courses or a chat, and the ones due show up here." }
        return deck.map { "Nothing due in \($0) right now." } ?? "Nothing due right now. Come back later."
    }

    private var deckMenu: some View {
        Menu {
            Picker("Deck", selection: $deck) {
                Text("All Decks (\(stats.dueNow))").tag(String?.none)
                ForEach(CompanionKnowledgeLogic.Cards.decks(stats)) { summary in
                    Text("\(summary.name) (\(summary.due))").tag(Optional(summary.name))
                }
            }
        } label: {
            Label(deck ?? "All Decks", systemImage: "line.3.horizontal.decrease.circle")
        }
    }

    private func ratingButtons(_ item: RetentionQueueItem) -> some View {
        HStack(spacing: 8) {
            ForEach(RetentionRating.allCases, id: \.self) { choice in
                Button {
                    Task { await rate(item, choice) }
                } label: {
                    VStack(spacing: 2) {
                        Text(choice.label)
                            .font(.subheadline.weight(.semibold))
                        Text(item.previews.interval(for: choice))
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 6)
                }
                .buttonStyle(.bordered)
                .tint(tint(choice))
                .disabled(rating)
            }
        }
    }

    private func tint(_ choice: RetentionRating) -> Color {
        switch choice {
        case .again: .red
        case .hard: .orange
        case .good: .green
        case .easy: .blue
        }
    }

    private func load() async {
        let store = connection.queryStore
        if !loadedOnce, let cached = store.entry(request).data {
            queue = cached.due
            stats = cached.stats
        }
        guard connection.apiClient != nil else { return }
        loading = true
        defer { loading = false }
        let entry = await store.refetch(request)
        if let data = entry.data, entry.error == nil {
            let current = queue.first?.card.id
            queue = data.due
            stats = data.stats
            if queue.first?.card.id != current { showNextCard() }
            errorMessage = nil
            loadedOnce = true
        } else {
            errorMessage = entry.error?.userMessage ?? "Couldn't load your cards."
        }
    }

    private func rate(_ item: RetentionQueueItem, _ choice: RetentionRating) async {
        guard let client = connection.apiClient, !rating else { return }
        rating = true
        defer { rating = false }
        let duration = CompanionKnowledgeLogic.Cards.durationMs(shownAt: shownAt, ratedAt: Date())
        do {
            _ = try await client.send(ReaderRetentionAPI.reviewCard(id: item.card.id, rating: choice, durationMs: duration))
            errorMessage = nil
            queue = CompanionKnowledgeLogic.Cards.afterReview(queue, cardId: item.card.id)
            stats = CompanionKnowledgeLogic.Cards.statsAfterReview(stats, deck: item.card.deck)
            showNextCard()
            if queue.isEmpty { await load() }
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func showNextCard() {
        revealed = false
        shownAt = Date()
    }
}

private struct LearnStat: View {
    let value: Int
    let label: String

    var body: some View {
        VStack(spacing: 2) {
            Text("\(value)")
                .font(.title2.bold().monospacedDigit())
            Text(label)
                .font(.caption)
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity)
    }
}

/// One flashcard: the front, an optional hint, and the back once revealed.
private struct LearnCardView: View {
    let item: RetentionQueueItem
    let revealed: Bool
    let onReveal: () -> Void

    @State private var showHint = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(item.card.deck)
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                Spacer()
                if !item.card.sourceTitle.isEmpty {
                    Text(item.card.sourceTitle)
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
            ChatRichMarkdownView(markdown: item.card.front)
                .font(.title3)
            if !revealed, !item.card.hint.isEmpty {
                if showHint {
                    Text(item.card.hint)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    Button("Show Hint") { showHint = true }
                        .font(.callout)
                }
            }
            if revealed {
                Divider()
                ChatRichMarkdownView(markdown: item.card.back)
            }
        }
        .padding()
        .frame(maxWidth: .infinity, minHeight: 220, alignment: .topLeading)
        .background(Dusk.surface, in: RoundedRectangle(cornerRadius: 16))
        .contentShape(RoundedRectangle(cornerRadius: 16))
        .onTapGesture { if !revealed { onReveal() } }
        .onChange(of: item.card.id) { _, _ in showHint = false }
    }
}

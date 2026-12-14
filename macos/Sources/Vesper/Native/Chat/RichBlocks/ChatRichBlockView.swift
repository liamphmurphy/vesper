import SwiftUI
import VesperCore

// MARK: - Rich block context

/// What a rich block card knows about where it sits, for the cards that act: answering in the chat,
/// keying interactive state, or reading whether the persona is still writing.
struct ChatRichBlockEnv {
    let chatId: String
    let messageId: String
    /// The block's position among the message's rich blocks, from 0.
    let index: Int
    /// The fence body as the persona wrote it, for copy actions.
    let source: String
    /// Whether a turn is running in this chat: cards that send a reply wait for it to end.
    let isRunning: Bool
    /// The person's message after this one, if any: `ask` reads its answer back from it.
    let nextMessageBody: String?
    /// Sends a message to the chat as the person, as `choices` does. Returns the error to show,
    /// nil once the message is posted, so a card only marks itself answered when it was.
    let onSendReply: @MainActor (String) async -> String?
    /// Whether cards with a "Save to Knowledge" action (statblock, decision) should show it.
    /// False when the card is already being rendered inside a Knowledge page or Doc.
    var allowSaveToKnowledge: Bool = true

    /// The key interactive state is stored under for this block.
    var stateKey: String { "\(messageId)#\(index)" }

    /// Environment for a rich block rendered inside a Knowledge page or Doc (non-chat host).
    static func knowledge(ownerId: String, index: Int, source: String) -> ChatRichBlockEnv {
        ChatRichBlockEnv(
            chatId: "",
            messageId: "knowledge:\(ownerId)",
            index: index,
            source: source,
            isRunning: false,
            nextMessageBody: nil,
            onSendReply: { _ in nil },
            allowSaveToKnowledge: false
        )
    }
}

// MARK: - Interactive state

/// Interactive state for rich blocks (hit points, ticked sets, revealed cards), kept for the app
/// session so it survives a transcript row being recycled or the chat being reopened. It isn't
/// saved to the server: only checklist ticks are persisted per message today.
@MainActor
@Observable
final class ChatRichBlockStateStore {
    static let shared = ChatRichBlockStateStore()

    private var values: [String: JSONValue] = [:]

    func value(_ env: ChatRichBlockEnv, _ field: String) -> JSONValue? {
        values["\(env.stateKey)#\(field)"]
    }

    func set(_ env: ChatRichBlockEnv, _ field: String, _ value: JSONValue?) {
        values["\(env.stateKey)#\(field)"] = value
    }

    /// A two-way binding to one field, with a default while it's unset.
    func binding<T>(
        _ env: ChatRichBlockEnv,
        _ field: String,
        default fallback: T,
        get: @escaping (JSONValue) -> T?,
        set put: @escaping (T) -> JSONValue
    ) -> Binding<T> {
        Binding(
            get: { self.value(env, field).flatMap(get) ?? fallback },
            set: { self.set(env, field, put($0)) }
        )
    }

    func bool(_ env: ChatRichBlockEnv, _ field: String, default fallback: Bool = false) -> Binding<Bool> {
        binding(env, field, default: fallback, get: { if case .bool(let b) = $0 { b } else { nil } }, set: { .bool($0) })
    }

    func int(_ env: ChatRichBlockEnv, _ field: String, default fallback: Int) -> Binding<Int> {
        binding(env, field, default: fallback, get: { if case .int(let n) = $0 { n } else { nil } }, set: { .int($0) })
    }

    func string(_ env: ChatRichBlockEnv, _ field: String, default fallback: String = "") -> Binding<String> {
        binding(env, field, default: fallback, get: { if case .string(let s) = $0 { s } else { nil } }, set: { .string($0) })
    }
}

// MARK: - Saving to Knowledge

/// Creates a card's Knowledge page, moving on to "Name 2", "Name 3"… while the path is taken, so a
/// second decision or creature with the same name saves rather than failing on every retry.
@MainActor
enum ChatRichBlockKnowledgeSaver {
    static func create(
        store: QueryStore,
        path: String,
        attempts: Int = 9,
        input: (_ path: String) -> KnowledgePageInput
    ) async throws -> KnowledgePage {
        var attempt = 1
        while true {
            let candidate = ChatRichBlockKnowledgePath.candidate(path, attempt: attempt)
            do {
                return try await store.mutate(KnowledgeAPI.createPage(input(candidate)), invalidating: KnowledgeAPI.invalidation)
            } catch where attempt < attempts && ChatRichBlockKnowledgePath.isPathTaken(error) {
                attempt += 1
            }
        }
    }
}

// MARK: - Dispatcher

/// Draws one rich block with its kind's card.
struct ChatRichBlockView: View {
    let block: ChatRichBlock
    let env: ChatRichBlockEnv

    var body: some View {
        switch block {
        case .run(let spec): ChatRunCardView(spec: spec, env: env)
        case .stacktrace(let spec): ChatStacktraceCardView(spec: spec, env: env)
        case .changeset(let spec): ChatChangesetCardView(spec: spec, env: env)
        case .flame(let spec): ChatFlameCardView(spec: spec, env: env)
        case .logs(let spec): ChatLogsCardView(spec: spec, env: env)
        case .cron(let spec): ChatCronCardView(spec: spec, env: env)
        case .codeTour(let spec): ChatCodeTourCardView(spec: spec, env: env)
        case .estimate(let spec): ChatEstimateCardView(spec: spec, env: env)
        case .decision(let spec): ChatDecisionCardView(spec: spec, env: env)
        case .positions(let spec): ChatPositionsCardView(spec: spec, env: env)
        case .palette(let spec): ChatPaletteCardView(spec: spec, env: env)
        case .gauge(let spec): ChatGaugeCardView(spec: spec, env: env)
        case .annotate(let spec): ChatAnnotateCardView(spec: spec, env: env)
        case .ask(let spec): ChatAskCardView(spec: spec, env: env)
        case .quiz(let spec): ChatQuizCardView(spec: spec, env: env)
        case .week(let week):
            if let spec = ChatWeekSpec(week) {
                ChatWeekCardView(spec: spec, env: env)
            }
        case .workout(let spec): ChatWorkoutCardView(spec: spec, env: env)
        case .recipe(let spec): ChatRecipeCardView(spec: spec, env: env)
        case .itinerary(let spec): ChatItineraryCardView(spec: spec, env: env)
        case .briefing(let spec): ChatBriefingCardView(spec: spec, env: env)
        case .statblock(let spec): ChatStatblockCardView(spec: spec, env: env)
        case .initiative(let initiative): ChatInitiativeCardView(spec: ChatInitiativeSpec(initiative), env: env)
        case .handout(let spec): ChatHandoutCardView(spec: spec, env: env)
        case .scene(let spec): ChatSceneCardView(spec: spec, env: env)
        }
    }
}

// MARK: - Markdown fallback card

/// A rich block drawn as its markdown fallback inside the shared card chrome: used until a kind has
/// its own card, and the shape every card degrades to.
struct ChatRichBlockFallbackCard: View {
    let kind: ChatRichBlockKind
    let title: String
    let markdown: String

    var body: some View {
        ChatVizCard(icon: kind.symbol, title: title) {
            MarkdownView(markdown: markdown.isEmpty ? "_Nothing to show._" : markdown, textStyle: .chat, chat: true)
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

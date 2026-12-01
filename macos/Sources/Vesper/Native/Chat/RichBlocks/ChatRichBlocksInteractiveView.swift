import SwiftUI
import VesperCore

// MARK: - Interactive and everyday rich block cards
//
// Placeholder cards: each draws its spec's markdown fallback until its own card lands.

struct ChatAskCardView: View {
    let spec: ChatAskSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .ask, title: spec.title ?? ChatRichBlockKind.ask.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatQuizCardView: View {
    let spec: ChatQuizSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .quiz, title: spec.title ?? ChatRichBlockKind.quiz.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatWeekCardView: View {
    let spec: ChatWeekSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .week, title: spec.title ?? ChatRichBlockKind.week.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatWorkoutCardView: View {
    let spec: ChatWorkoutSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .workout, title: spec.title ?? ChatRichBlockKind.workout.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatRecipeCardView: View {
    let spec: ChatRecipeSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .recipe, title: spec.title ?? ChatRichBlockKind.recipe.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatItineraryCardView: View {
    let spec: ChatItinerarySpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .itinerary, title: spec.title ?? ChatRichBlockKind.itinerary.displayName, markdown: spec.markdownFallback)
    }
}

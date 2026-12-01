import SwiftUI
import VesperCore

// MARK: - Planning and design rich block cards
//
// Placeholder cards: each draws its spec's markdown fallback until its own card lands.

struct ChatEstimateCardView: View {
    let spec: ChatEstimateSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .estimate, title: spec.title ?? ChatRichBlockKind.estimate.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatDecisionCardView: View {
    let spec: ChatDecisionSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .decision, title: spec.title ?? ChatRichBlockKind.decision.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatPositionsCardView: View {
    let spec: ChatPositionsSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .positions, title: spec.title ?? ChatRichBlockKind.positions.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatPaletteCardView: View {
    let spec: ChatPaletteSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .palette, title: spec.title ?? ChatRichBlockKind.palette.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatGaugeCardView: View {
    let spec: ChatGaugeSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .gauge, title: spec.title ?? ChatRichBlockKind.gauge.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatAnnotateCardView: View {
    let spec: ChatAnnotateSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .annotate, title: spec.title ?? ChatRichBlockKind.annotate.displayName, markdown: spec.markdownFallback)
    }
}

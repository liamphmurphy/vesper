import SwiftUI
import VesperCore

// MARK: - Engineering rich block cards
//
// Placeholder cards: each draws its spec's markdown fallback until its own card lands.

struct ChatRunCardView: View {
    let spec: ChatRunSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .run, title: spec.title ?? ChatRichBlockKind.run.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatStacktraceCardView: View {
    let spec: ChatStacktraceSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .stacktrace, title: spec.title ?? ChatRichBlockKind.stacktrace.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatChangesetCardView: View {
    let spec: ChatChangesetSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .changeset, title: spec.title ?? ChatRichBlockKind.changeset.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatFlameCardView: View {
    let spec: ChatFlameSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .flame, title: spec.title ?? ChatRichBlockKind.flame.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatLogsCardView: View {
    let spec: ChatLogsSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .logs, title: spec.title ?? ChatRichBlockKind.logs.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatCronCardView: View {
    let spec: ChatCronSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .cron, title: spec.title ?? ChatRichBlockKind.cron.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatCodeTourCardView: View {
    let spec: ChatCodeTourSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .codeTour, title: spec.title ?? ChatRichBlockKind.codeTour.displayName, markdown: spec.markdownFallback)
    }
}

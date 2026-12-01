import SwiftUI
import VesperCore

// MARK: - Tabletop and story rich block cards
//
// Placeholder cards: each draws its spec's markdown fallback until its own card lands.

struct ChatStatblockCardView: View {
    let spec: ChatStatblockSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .statblock, title: spec.title ?? ChatRichBlockKind.statblock.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatInitiativeCardView: View {
    let spec: ChatInitiativeSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .initiative, title: spec.title ?? ChatRichBlockKind.initiative.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatHandoutCardView: View {
    let spec: ChatHandoutSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .handout, title: spec.title ?? ChatRichBlockKind.handout.displayName, markdown: spec.markdownFallback)
    }
}

struct ChatSceneCardView: View {
    let spec: ChatSceneSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatRichBlockFallbackCard(kind: .scene, title: spec.title ?? ChatRichBlockKind.scene.displayName, markdown: spec.markdownFallback)
    }
}

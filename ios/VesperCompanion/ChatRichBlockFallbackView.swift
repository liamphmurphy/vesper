import SwiftUI
import VesperCore

/// A rich reply block (`ChatRichBlockKind`: run, estimate, statblock…) on the companion. The Mac
/// draws each kind as its own card; here it shows as its markdown fallback under the kind's header,
/// so nothing a persona writes is lost on the phone.
struct ChatRichBlockFallbackView: View {
    let block: ChatRichBlock

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label(block.title(), systemImage: block.kind().symbol)
                .font(.subheadline.weight(.semibold))
                .lineLimit(2)
            ChatRichMarkdownView(markdown: block.markdownFallback.isEmpty ? "_Nothing to show._" : block.markdownFallback)
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }
}

import SwiftUI

/// The pointer-over fill Knowledge rows and chips share. Applied after a row's own
/// selection background, it draws behind that, so a selected row keeps its selected look.
private struct KnowledgeHoverFill: ViewModifier {
    @Environment(\.vesperTheme) private var theme
    let cornerRadius: CGFloat
    @State private var isHovered = false

    func body(content: Content) -> some View {
        content
            .background(
                isHovered ? theme.palette.hover : .clear,
                in: RoundedRectangle(cornerRadius: cornerRadius)
            )
            .onHover { isHovered = $0 }
    }
}

extension View {
    func knowledgeHoverFill(cornerRadius: CGFloat = 5) -> some View {
        modifier(KnowledgeHoverFill(cornerRadius: cornerRadius))
    }
}

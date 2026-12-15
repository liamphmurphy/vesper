import SwiftUI
import VesperCore

// MARK: - Planning and design rich block cards, continued
//
// palette, gauge and annotate. Shared pieces (`PlanPill`, `PlanMeter`) are in
// ChatRichBlocksPlanningView.swift.

// MARK: - palette

struct ChatPaletteCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatPaletteSpec
    let env: ChatRichBlockEnv

    /// Light or dark, starting from the app's own appearance and kept per block for the session.
    private var mode: Binding<ChatPaletteMode> {
        let dark = ChatRichBlockStateStore.shared.bool(env, "dark", default: ChatVizPalette(theme: theme).isDark)
        return Binding(
            get: { dark.wrappedValue ? .dark : .light },
            set: { dark.wrappedValue = $0 == .dark }
        )
    }

    var body: some View {
        let current = mode.wrappedValue
        ChatVizCard(
            icon: ChatRichBlockKind.palette.symbol,
            title: spec.title ?? ChatRichBlockKind.palette.displayName,
            subtitle: "\(spec.colors.count) \(spec.colors.count == 1 ? "color" : "colors")"
        ) {
            Picker("Appearance", selection: mode) {
                ForEach(ChatPaletteMode.allCases, id: \.self) { Text($0.label).tag($0) }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .controlSize(.small)
            .frame(width: 120)
            .help("Show the colors and contrast for light or dark mode")
        } content: {
            VStack(alignment: .leading, spacing: 14) {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 150), spacing: 10, alignment: .top)], alignment: .leading, spacing: 10) {
                    ForEach(Array(spec.colors.enumerated()), id: \.offset) { _, color in
                        swatch(color, mode: current)
                    }
                }
                if !spec.pairs.isEmpty {
                    pairs(mode: current)
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func swatch(_ color: ChatPaletteColor, mode: ChatPaletteMode) -> some View {
        let p = theme.palette
        let rgb = color.rgb(mode)
        return Button {
            context.copyToClipboard(rgb.hex())
            context.showToast(ToastItemModel(id: "palette.copy", title: "Copied \(rgb.hex())", tone: .success))
        } label: {
            VStack(alignment: .leading, spacing: 4) {
                RoundedRectangle(cornerRadius: 6)
                    .fill(PlanColor.swiftUI(rgb))
                    .frame(height: 52)
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                Text(color.displayName)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                if let role = color.role {
                    Text(role)
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                }
                Text(rgb.hex())
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.secondaryText)
                HStack(spacing: 8) {
                    PlanContrastBadge(chip: .white, chipName: "white", ratio: color.contrastWithWhite(mode))
                    PlanContrastBadge(chip: .black, chipName: "black", ratio: color.contrastWithBlack(mode))
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Copy \(rgb.hex())")
        .accessibilityLabel("\(color.displayName), \(rgb.hex()). Copy hex")
    }

    private func pairs(mode: ChatPaletteMode) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 8) {
            Text("Pairs · \(mode.label)")
                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                .foregroundStyle(p.secondaryText)
            ForEach(Array(spec.pairs.enumerated()), id: \.offset) { _, pair in
                let fg = spec.colors[Int(pair.foreground)]
                let bg = spec.colors[Int(pair.background)]
                let ratio = spec.contrast(pair, mode: mode)
                let level = ChatContrastLevel(ratio: ratio)
                HStack(spacing: 12) {
                    Text("Aa Sample text")
                        .font(.system(size: theme.pointSize(.body), weight: .medium))
                        .foregroundStyle(PlanColor.swiftUI(fg.rgb(mode)))
                        .padding(.horizontal, 12)
                        .padding(.vertical, 8)
                        .frame(width: 160, alignment: .leading)
                        .background(PlanColor.swiftUI(bg.rgb(mode)), in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                        .accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 3) {
                        Text("\(fg.displayName) on \(bg.displayName)")
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.text)
                        HStack(spacing: 6) {
                            Text("\(ChatContrastLevel.formatRatio(ratio)):1")
                                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                .foregroundStyle(p.secondaryText)
                            PlanPill(text: level.label, color: ChatVizPalette.toneTextColor(level.tone, theme: theme))
                        }
                    }
                    .accessibilityElement(children: .combine)
                }
            }
        }
    }
}

/// Palette colors as SwiftUI colors.
enum PlanColor {
    static func swiftUI(_ rgb: ChatPaletteRGB) -> Color {
        Color(.sRGB, red: rgb.red, green: rgb.green, blue: rgb.blue, opacity: 1)
    }
}

/// "◯ 4.8 AA": a color's contrast against white or black, with its WCAG level in words.
struct PlanContrastBadge: View {
    @Environment(\.vesperTheme) private var theme
    let chip: Color
    let chipName: String
    let ratio: Double

    var body: some View {
        let level = ChatContrastLevel(ratio: ratio)
        HStack(spacing: 3) {
            Circle()
                .fill(chip)
                .frame(width: 8, height: 8)
                .overlay(Circle().stroke(theme.palette.border, lineWidth: 0.5))
            Text(ChatContrastLevel.formatRatio(ratio))
                .font(.system(size: theme.pointSize(.micro)).monospacedDigit())
                .foregroundStyle(theme.palette.secondaryText)
            Text(level.label)
                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                .foregroundStyle(ChatVizPalette.toneTextColor(level.tone, theme: theme))
        }
        .fixedSize()
        .help("Contrast against \(chipName): \(ChatContrastLevel.formatRatio(ratio)):1, \(level.label)")
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Against \(chipName): \(ChatContrastLevel.formatRatio(ratio)) to 1, \(level.label)")
    }
}

// MARK: - gauge

struct ChatGaugeCardView: View {
    @Environment(\.vesperTheme) private var theme

    let spec: ChatGaugeSpec
    let env: ChatRichBlockEnv

    var body: some View {
        let met = spec.items.filter { $0.met() }.count
        ChatVizCard(
            icon: ChatRichBlockKind.gauge.symbol,
            title: spec.title ?? ChatRichBlockKind.gauge.displayName,
            subtitle: "\(met) of \(spec.items.count) met"
        ) {
            VStack(alignment: .leading, spacing: 14) {
                ForEach(Array(spec.items.enumerated()), id: \.offset) { _, item in
                    row(item)
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func row(_ item: ChatGaugeItem) -> some View {
        let p = theme.palette
        let done = theme.swiftUIColor("state-done", fallback: .green)
        let fill = item.met() ? done : p.accent
        return VStack(alignment: .leading, spacing: 5) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                if item.met() {
                    Image(systemName: "checkmark.circle.fill")
                        .foregroundStyle(done)
                        .accessibilityLabel("Target met")
                }
                Text(item.label)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer(minLength: 8)
                Text(item.progressText())
                    .font(.system(size: theme.pointSize(.small)).monospacedDigit())
                    .foregroundStyle(p.text)
            }
            GeometryReader { geo in
                ZStack(alignment: .leading) {
                    RoundedRectangle(cornerRadius: 3)
                        .fill(p.rowBorder)
                        .frame(height: 8)
                    RoundedRectangle(cornerRadius: 3)
                        .fill(fill)
                        .frame(width: geo.size.width * item.fraction(), height: 8)
                    Rectangle()
                        .fill(p.text)
                        .frame(width: 2, height: 14)
                        .offset(x: geo.size.width - 2)
                }
                .frame(height: 14)
            }
            .frame(height: 14)
            .accessibilityHidden(true)
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(item.met() ? "Target met" : item.percentText())
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(item.met() ? done : p.secondaryText)
                if let note = item.note {
                    Text(note)
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.secondaryText)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .accessibilityElement(children: .combine)
    }
}

// MARK: - annotate

struct ChatAnnotateCardView: View {
    @Environment(\.vesperTheme) private var theme

    let spec: ChatAnnotateSpec
    let env: ChatRichBlockEnv

    @State private var showLightbox = false
    /// The mark under the pointer; it wins over the clicked one while it lasts.
    @State private var hovered: Int?

    /// The clicked mark, -1 for none, kept for the session.
    private var selected: Binding<Int> {
        ChatRichBlockStateStore.shared.int(env, "selected", default: -1)
    }

    private var highlighted: Int? {
        if let hovered { return hovered }
        let index = selected.wrappedValue
        return spec.marks.indices.contains(index) ? index : nil
    }

    var body: some View {
        let title = spec.title ?? ChatRichBlockKind.annotate.displayName
        let subtitle = "\(spec.marks.count) \(spec.marks.count == 1 ? "note" : "notes")"
        ChatVizCard(
            icon: ChatRichBlockKind.annotate.symbol,
            title: title,
            subtitle: subtitle,
            supportsLightbox: true,
            isLightboxPresented: $showLightbox
        ) {
            VStack(alignment: .leading, spacing: 0) {
                image(maxHeight: 420)
                    .padding(12)
                Rectangle().fill(theme.palette.rowBorder).frame(height: 1)
                notes
            }
        }
        .sheet(isPresented: $showLightbox) {
            ChatLightboxSheet(title: title, subtitle: subtitle) {
                VStack(alignment: .leading, spacing: 12) {
                    image(maxHeight: 640)
                    notes
                }
            }
        }
    }

    private func image(maxHeight: CGFloat) -> some View {
        PlanAnnotatedImage(
            spec: spec,
            maxHeight: maxHeight,
            highlighted: highlighted,
            onHover: { hovered = $0 },
            onSelect: toggle
        )
        .frame(maxWidth: .infinity)
    }

    private func toggle(_ index: Int) {
        selected.wrappedValue = selected.wrappedValue == index ? -1 : index
    }

    private var notes: some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 2) {
            ForEach(Array(spec.marks.enumerated()), id: \.offset) { i, mark in
                let isLit = highlighted == i
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    PlanMarkTag(text: mark.tag(at: i), highlighted: isLit, compact: true)
                    Text(mark.note)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.text)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(isLit ? p.accent.opacity(0.1) : .clear, in: RoundedRectangle(cornerRadius: 6))
                .contentShape(Rectangle())
                .onHover { inside in
                    if inside { hovered = i } else if hovered == i { hovered = nil }
                }
                .onTapGesture { toggle(i) }
                .accessibilityElement(children: .combine)
                .accessibilityAddTraits(.isButton)
                .accessibilityAddTraits(isLit ? .isSelected : [])
            }
        }
        .padding(.horizontal, 4)
        .padding(.vertical, 6)
    }
}

/// A mark's number (or label) in a filled accent capsule, with white or near-black text by the
/// accent's lightness as the command palette picks it: white fails on yellow or pastel accents.
struct PlanMarkTag: View {
    @Environment(\.vesperTheme) private var theme
    let text: String
    var highlighted = false
    var compact = false

    private var textColor: Color {
        let hex = theme.colors["accent"] ?? (theme.mode == .dark ? "#0a84ff" : "#007aff")
        return shWsCpPrefersLightText(hex: hex) ? .white : Color(red: 0.08, green: 0.08, blue: 0.10)
    }

    var body: some View {
        let size: CGFloat = compact ? 18 : 22
        Text(text)
            .font(.system(size: compact ? 10 : 11, weight: .bold).monospacedDigit())
            .foregroundStyle(textColor)
            .lineLimit(1)
            .padding(.horizontal, text.count > 1 ? 5 : 0)
            .frame(minWidth: size, minHeight: size)
            .background(Capsule().fill(theme.palette.accent))
            .overlay(Capsule().stroke(Color.white.opacity(highlighted ? 1 : 0.7), lineWidth: highlighted ? 2 : 1))
            .shadow(color: .black.opacity(0.3), radius: compact ? 0 : 2, y: compact ? 0 : 1)
            .scaleEffect(highlighted && !compact ? 1.2 : 1)
            .fixedSize()
    }
}

/// The image at its own aspect ratio, with the marks laid over exactly the drawn image (no
/// letterbox), so a mark's 0–1 fractions land on the same spot at any size.
struct PlanAnnotatedImage: View {
    @Environment(\.vesperTheme) private var theme

    let spec: ChatAnnotateSpec
    let maxHeight: CGFloat
    let highlighted: Int?
    let onHover: (Int?) -> Void
    let onSelect: (Int) -> Void

    /// A bare UUID may be a Library item or an attachment: try the Library first.
    @State private var useFallback = false
    /// The marks the pointer is inside, in the order it entered them. A pin inside a box gets the
    /// hover while the box gets no fresh enter when the pointer leaves the pin, so the highlight
    /// falls back to whichever mark the pointer is still in.
    @State private var pointerInside: [Int] = []

    var body: some View {
        if let ref = spec.imageRef {
            let source = useFallback ? (ref.fallbackPath ?? ref.primaryPath) : ref.primaryPath
            AuthenticatedImageView(
                source: source,
                maxPixel: 2000,
                sizedContent: { image, size in
                    PlanAspectFit(aspect: size.width > 0 && size.height > 0 ? size.width / size.height : 1, maxHeight: maxHeight) {
                        image
                            .resizable()
                            .overlay { GeometryReader { geo in marks(in: geo.size) } }
                    }
                },
                placeholder: {
                    ProgressView()
                        .controlSize(.small)
                        .frame(maxWidth: .infinity, minHeight: 160)
                },
                failure: {
                    unavailable
                        .onAppear {
                            if !useFallback, ref.fallbackPath != nil { useFallback = true }
                        }
                }
            )
            .id(source)
        } else {
            unavailable
        }
    }

    private var unavailable: some View {
        VStack(spacing: 4) {
            Image(systemName: "photo")
                .foregroundStyle(theme.palette.tertiaryText)
            Text("Image unavailable")
                .font(.system(size: theme.pointSize(.micro)))
                .foregroundStyle(theme.palette.tertiaryText)
            Text(spec.image)
                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                .foregroundStyle(theme.palette.tertiaryText)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .frame(maxWidth: .infinity, minHeight: 120)
    }

    private func marks(in size: CGSize) -> some View {
        ZStack(alignment: .topLeading) {
            ForEach(Array(spec.marks.enumerated()), id: \.offset) { i, mark in
                markView(mark, index: i, in: size)
                    .onHover { inside in
                        pointerInside.removeAll { $0 == i }
                        if inside { pointerInside.append(i) }
                        onHover(pointerInside.last)
                    }
                    .onTapGesture { onSelect(i) }
                    .help(mark.note)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel("Mark \(mark.tag(at: i)): \(mark.note)")
                    .accessibilityAddTraits(.isButton)
            }
        }
        .frame(width: size.width, height: size.height, alignment: .topLeading)
    }

    @ViewBuilder
    private func markView(_ mark: ChatAnnotateMark, index: Int, in size: CGSize) -> some View {
        let isLit = highlighted == index
        let accent = theme.palette.accent
        if mark.isBox, let w = mark.w, let h = mark.h {
            let rect = CGRect(x: mark.x * size.width, y: mark.y * size.height, width: w * size.width, height: h * size.height)
            ZStack(alignment: .topLeading) {
                RoundedRectangle(cornerRadius: 3)
                    .fill(accent.opacity(isLit ? 0.18 : 0.05))
                RoundedRectangle(cornerRadius: 3)
                    .stroke(accent, lineWidth: isLit ? 3 : 2)
                    .shadow(color: .black.opacity(0.25), radius: 1)
                PlanMarkTag(text: mark.tag(at: index), highlighted: isLit)
                    .offset(x: -9, y: -11)
            }
            .frame(width: max(rect.width, 4), height: max(rect.height, 4))
            .contentShape(Rectangle())
            .position(x: rect.midX, y: rect.midY)
        } else {
            PlanMarkTag(text: mark.tag(at: index), highlighted: isLit)
                .position(x: mark.x * size.width, y: mark.y * size.height)
        }
    }
}

/// Sizes its one child to an aspect ratio: as wide as offered, unless that would be taller than
/// `maxHeight`. Unlike `.aspectRatio(contentMode: .fit)` in a flexible frame, the child's bounds
/// are exactly the drawn image, which the mark overlay depends on.
struct PlanAspectFit: Layout {
    let aspect: CGFloat
    let maxHeight: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let offered = proposal.width.flatMap { $0.isFinite ? $0 : nil } ?? maxHeight * aspect
        let width = min(offered, maxHeight * aspect)
        return CGSize(width: width, height: width / aspect)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: bounds.origin, proposal: ProposedViewSize(bounds.size))
    }
}

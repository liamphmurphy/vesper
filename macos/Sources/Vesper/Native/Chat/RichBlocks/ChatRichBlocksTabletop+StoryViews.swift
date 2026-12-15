import AppKit
import SwiftUI
import VesperCore

// MARK: - handout and scene cards

/// Inline markdown (emphasis, code, links) as an attributed string, or the text as written.
private func tabInline(_ markdown: String) -> AttributedString {
    (try? AttributedString(markdown: markdown, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)))
        ?? AttributedString(markdown)
}

/// A named font when the Mac has it, else the system font in the given design.
private func tabFont(_ name: String, size: CGFloat, fallback design: Font.Design = .serif, weight: Font.Weight = .regular) -> Font {
    NSFont(name: name, size: size) != nil ? .custom(name, size: size) : .system(size: size, weight: weight, design: design)
}

// MARK: - handout

struct ChatHandoutCardView: View {
    @Environment(NativeScreenContext.self) private var context

    let spec: ChatHandoutSpec
    let env: ChatRichBlockEnv

    @State private var image: NSImage?
    @State private var savingImage = false
    @State private var showLightbox = false

    private var name: String { spec.title ?? spec.heading ?? ChatRichBlockKind.handout.displayName }

    var body: some View {
        ChatVizCard(
            icon: ChatRichBlockKind.handout.symbol,
            title: spec.title ?? ChatRichBlockKind.handout.displayName,
            subtitle: spec.style.wireName().capitalized,
            supportsLightbox: true,
            isLightboxPresented: $showLightbox
        ) {
            HStack(spacing: 10) {
                TabHeaderButton(symbol: "doc.on.doc", help: "Copy text") {
                    context.copyToClipboard(spec.plainText())
                    context.showToast(ToastItemModel(id: "handout.copy", title: "Copied handout text", tone: .success))
                }
                if savingImage {
                    ProgressView().controlSize(.mini)
                } else {
                    TabHeaderButton(symbol: "square.and.arrow.down", help: "Save image to Library, ready to print") {
                        saveImage()
                    }
                }
            }
        } content: {
            TabHandoutSurface(spec: spec, image: image)
                .padding(16)
                .frame(maxWidth: .infinity)
        }
        .sheet(isPresented: $showLightbox) {
            ChatLightboxSheet(title: name, subtitle: spec.style.wireName().capitalized) {
                TabHandoutSurface(spec: spec, image: image)
                    .frame(maxWidth: 720)
            }
        }
        .task(id: spec.image) { await loadImage() }
    }

    private func loadImage() async {
        guard let raw = spec.image, let ref = ChatImageRef.resolve(raw), let client = context.store.client else {
            image = nil
            return
        }
        var loaded = await LibraryImages.shared.image(path: ref.primaryPath, maxPixel: 1400, client: client)
        if loaded == nil, let fallback = ref.fallbackPath {
            loaded = await LibraryImages.shared.image(path: fallback, maxPixel: 1400, client: client)
        }
        image = loaded
    }

    /// Renders the handout itself (not the card around it) so it prints as the players would see it.
    private func saveImage() {
        guard !savingImage else { return }
        savingImage = true
        let surface = TabHandoutSurface(spec: spec, image: image).padding(20)
        Task {
            _ = await ChatVizExporter.savePNGToLibrary(of: surface, title: name, context: context, width: 640)
            savingImage = false
        }
    }
}

/// The handout as an in-world object. It uses fixed paper and ink colors (never the app theme) so
/// it reads the same in light and dark mode and renders to an image unchanged.
private struct TabHandoutSurface: View {
    let spec: ChatHandoutSpec
    let image: NSImage?

    var body: some View {
        switch spec.style {
        case .parchment: parchment
        case .letter: letter
        case .wanted: wanted
        case .newspaper: newspaper
        case .shard: shard
        case .note: note
        case .telegram: telegram
        }
    }

    // MARK: Parchment

    private var parchment: some View {
        let ink = Color(red: 0.25, green: 0.16, blue: 0.08)
        let paper = Color(red: 0.95, green: 0.89, blue: 0.75)
        return VStack(spacing: 12) {
            if let heading = spec.heading {
                Text(heading)
                    .font(tabFont("Baskerville-SemiBold", size: 24, weight: .semibold))
                    .multilineTextAlignment(.center)
            }
            if let sub = spec.subheading {
                Text(sub).font(tabFont("Baskerville-Italic", size: 14)).italic().multilineTextAlignment(.center)
            }
            if spec.heading != nil || spec.subheading != nil {
                ornament(ink)
            }
            framedImage(ink, maxHeight: 220)
            TabHandoutBody(markdown: spec.body, font: tabFont("Baskerville", size: 15), color: ink)
            if let reward = spec.reward { Text("Reward: \(reward)").font(tabFont("Baskerville-SemiBold", size: 15, weight: .semibold)) }
            if let signature = spec.signature {
                Text(signature).font(tabFont("Baskerville-Italic", size: 15)).italic().frame(maxWidth: .infinity, alignment: .trailing)
            }
            if let footer = spec.footer { Text(footer).font(tabFont("Baskerville", size: 11)).opacity(0.75) }
        }
        .foregroundStyle(ink)
        .padding(30)
        .frame(maxWidth: .infinity)
        .background(
            ZStack {
                paper
                RadialGradient(colors: [.clear, Color(red: 0.45, green: 0.28, blue: 0.10).opacity(0.35)], center: .center, startRadius: 140, endRadius: 520)
            }
        )
        .overlay(Rectangle().stroke(ink.opacity(0.45), lineWidth: 1).padding(6))
        .overlay(Rectangle().stroke(ink.opacity(0.3), lineWidth: 2))
    }

    private func ornament(_ ink: Color) -> some View {
        HStack(spacing: 8) {
            Rectangle().fill(ink.opacity(0.5)).frame(width: 60, height: 1)
            Image(systemName: "diamond.fill").font(.system(size: 6))
            Rectangle().fill(ink.opacity(0.5)).frame(width: 60, height: 1)
        }
        .foregroundStyle(ink.opacity(0.7))
    }

    // MARK: Letter

    private var letter: some View {
        let ink = Color(red: 0.13, green: 0.14, blue: 0.22)
        return VStack(alignment: .leading, spacing: 14) {
            if let sub = spec.subheading {
                Text(sub).font(tabFont("HoeflerText-Italic", size: 13)).italic().frame(maxWidth: .infinity, alignment: .trailing)
            }
            if let heading = spec.heading {
                Text(heading).font(tabFont("HoeflerText-Regular", size: 17))
            }
            framedImage(ink, maxHeight: 200)
            TabHandoutBody(markdown: spec.body, font: tabFont("HoeflerText-Regular", size: 15), color: ink)
            if let reward = spec.reward { Text("Reward: \(reward)").font(tabFont("HoeflerText-Black", size: 15, weight: .bold)) }
            if let signature = spec.signature {
                Text(signature)
                    .font(tabFont("SnellRoundhand", size: 24))
                    .italic()
                    .frame(maxWidth: .infinity, alignment: .trailing)
            }
            if let footer = spec.footer {
                Text(footer).font(tabFont("HoeflerText-Italic", size: 11)).italic().opacity(0.7)
            }
        }
        .foregroundStyle(ink)
        .padding(.horizontal, 34)
        .padding(.vertical, 30)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(red: 0.99, green: 0.98, blue: 0.95))
        .overlay(alignment: .leading) {
            Rectangle().fill(Color(red: 0.85, green: 0.45, blue: 0.45).opacity(0.35)).frame(width: 1).padding(.leading, 22)
        }
        .shadow(color: .black.opacity(0.18), radius: 3, y: 1)
    }

    // MARK: Wanted

    private var wanted: some View {
        let ink = Color(red: 0.20, green: 0.11, blue: 0.05)
        return VStack(spacing: 10) {
            Text((spec.heading ?? "Wanted").uppercased())
                .font(NSFont(name: "Rockwell-ExtraBold", size: 60) != nil
                    ? Font.custom("Rockwell-ExtraBold", size: 60)
                    : Font.system(size: 60, weight: .black).width(.condensed))
                .minimumScaleFactor(0.4)
                .lineLimit(2)
                .multilineTextAlignment(.center)
            if let sub = spec.subheading {
                Text(sub.uppercased()).font(tabFont("Rockwell-Bold", size: 18, weight: .bold)).tracking(2).multilineTextAlignment(.center)
            }
            framedImage(ink, maxHeight: 260, border: 4)
            TabHandoutBody(markdown: spec.body, font: tabFont("Rockwell", size: 15), color: ink, alignment: .center)
            if let reward = spec.reward {
                VStack(spacing: 0) {
                    Text("REWARD").font(tabFont("Rockwell-Bold", size: 16, weight: .bold)).tracking(4)
                    Text(reward.uppercased())
                        .font(tabFont("Rockwell-ExtraBold", size: 38, weight: .black))
                        .minimumScaleFactor(0.5)
                        .lineLimit(1)
                }
                .padding(.top, 4)
            }
            if let signature = spec.signature { Text(signature).font(tabFont("Rockwell", size: 14)) }
            if let footer = spec.footer { Text(footer.uppercased()).font(tabFont("Rockwell", size: 11)).tracking(1).opacity(0.8) }
        }
        .foregroundStyle(ink)
        .padding(28)
        .frame(maxWidth: 460)
        .background(
            ZStack {
                Color(red: 0.89, green: 0.80, blue: 0.62)
                RadialGradient(colors: [.clear, ink.opacity(0.25)], center: .center, startRadius: 160, endRadius: 480)
            }
        )
        .overlay(Rectangle().stroke(ink, lineWidth: 3).padding(10))
        .frame(maxWidth: .infinity)
    }

    // MARK: Newspaper

    private var newspaper: some View {
        let ink = Color(red: 0.08, green: 0.08, blue: 0.08)
        let blocks = ccChatTabParseMarkdownBlocks(markdown: spec.body)
        let half = TabHandoutSurface.split(blocks)
        let bodyFont = tabFont("TimesNewRomanPSMT", size: 14)
        return VStack(spacing: 8) {
            Text(spec.heading ?? spec.title ?? "The Gazette")
                .font(tabFont("Didot-Bold", size: 36, weight: .bold))
                .minimumScaleFactor(0.5)
                .lineLimit(1)
            Rectangle().fill(ink).frame(height: 2)
            if let sub = spec.subheading {
                Text(sub.uppercased())
                    .font(tabFont("TimesNewRomanPSMT", size: 11))
                    .tracking(1.5)
                    .frame(maxWidth: .infinity)
            }
            Rectangle().fill(ink).frame(height: 1)
            framedImage(ink, maxHeight: 220, border: 1)
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .top, spacing: 18) {
                    TabHandoutBody(blocks: half.0, font: bodyFont, color: ink)
                    Rectangle().fill(ink.opacity(0.4)).frame(width: 1)
                    TabHandoutBody(blocks: half.1, font: bodyFont, color: ink)
                }
                .fixedSize(horizontal: false, vertical: true)
                .frame(minWidth: 520)
                TabHandoutBody(blocks: blocks, font: bodyFont, color: ink)
            }
            if let reward = spec.reward { Text("Reward: \(reward)").font(tabFont("TimesNewRomanPS-BoldMT", size: 14, weight: .bold)) }
            if let signature = spec.signature {
                Text(signature).font(tabFont("TimesNewRomanPS-ItalicMT", size: 13)).italic().frame(maxWidth: .infinity, alignment: .trailing)
            }
            if let footer = spec.footer {
                Rectangle().fill(ink.opacity(0.5)).frame(height: 1)
                Text(footer).font(tabFont("TimesNewRomanPSMT", size: 10)).opacity(0.8)
            }
        }
        .foregroundStyle(ink)
        .padding(22)
        .frame(maxWidth: .infinity)
        .background(Color(red: 0.95, green: 0.94, blue: 0.89))
        .overlay(Rectangle().stroke(ink.opacity(0.2)))
    }

    /// Body blocks in two runs of about equal length, for the newspaper's two columns.
    private static func split(_ blocks: [TabMarkdownBlock]) -> ([TabMarkdownBlock], [TabMarkdownBlock]) {
        func length(_ b: TabMarkdownBlock) -> Int {
            switch b {
            case .heading(_, let t), .paragraph(let t), .bullet(let t), .quote(let t): t.count
            case .rule: 10
            }
        }
        let total = blocks.map(length).reduce(0, +)
        var running = 0
        var cut = blocks.count
        for (i, b) in blocks.enumerated() {
            running += length(b)
            if running * 2 >= total { cut = i + 1; break }
        }
        if cut >= blocks.count, blocks.count > 1 { cut = blocks.count - 1 }
        return (Array(blocks.prefix(cut)), Array(blocks.dropFirst(cut)))
    }

    // MARK: Data shard

    private var shard: some View {
        let cyan = Color(red: 0.25, green: 0.95, blue: 1.0)
        let magenta = Color(red: 1.0, green: 0.30, blue: 0.78)
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("// DATA SHARD").foregroundStyle(magenta)
                Spacer()
                Text("ENCRYPTION: NONE").foregroundStyle(cyan.opacity(0.6))
            }
            .font(.system(size: 11, weight: .semibold, design: .monospaced))
            if let heading = spec.heading {
                Text(heading.uppercased())
                    .font(.system(size: 18, weight: .bold, design: .monospaced))
                    .foregroundStyle(cyan)
                    .shadow(color: cyan.opacity(0.7), radius: 4)
            }
            if let sub = spec.subheading {
                Text("> \(sub)").font(.system(size: 12, design: .monospaced)).foregroundStyle(magenta)
            }
            Rectangle().fill(cyan.opacity(0.35)).frame(height: 1)
            framedImage(cyan.opacity(0.6), maxHeight: 200, border: 1)
            TabHandoutBody(markdown: spec.body, font: .system(size: 13, design: .monospaced), color: cyan.opacity(0.92))
            if let reward = spec.reward {
                Text("PAYOUT: \(reward)").font(.system(size: 13, weight: .bold, design: .monospaced)).foregroundStyle(magenta)
            }
            if let signature = spec.signature {
                Text("-- \(signature)").font(.system(size: 13, design: .monospaced)).foregroundStyle(magenta)
                    .frame(maxWidth: .infinity, alignment: .trailing)
            }
            if let footer = spec.footer {
                Text(footer).font(.system(size: 10, design: .monospaced)).foregroundStyle(cyan.opacity(0.5))
            }
        }
        .padding(20)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(red: 0.03, green: 0.04, blue: 0.07))
        .overlay {
            Canvas { ctx, size in
                var y: CGFloat = 0
                while y < size.height {
                    ctx.fill(Path(CGRect(x: 0, y: y, width: size.width, height: 1)), with: .color(.white.opacity(0.035)))
                    y += 3
                }
            }
            .allowsHitTesting(false)
        }
        .clipShape(RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).stroke(cyan.opacity(0.45), lineWidth: 1))
    }

    // MARK: Note

    private var note: some View {
        let ink = Color(red: 0.10, green: 0.14, blue: 0.38)
        let hand = NSFont(name: "Noteworthy-Light", size: 17) != nil ? "Noteworthy-Light" : "BradleyHandITCTT-Bold"
        return VStack(alignment: .leading, spacing: 10) {
            if let heading = spec.heading { Text(heading).font(tabFont(hand, size: 22, fallback: .rounded)).underline() }
            if let sub = spec.subheading { Text(sub).font(tabFont(hand, size: 15, fallback: .rounded)) }
            framedImage(ink, maxHeight: 180, border: 1)
            TabHandoutBody(markdown: spec.body, font: tabFont(hand, size: 17, fallback: .rounded), color: ink)
            if let reward = spec.reward { Text("Reward: \(reward)").font(tabFont(hand, size: 17, fallback: .rounded)) }
            if let signature = spec.signature {
                Text(signature).font(tabFont(hand, size: 18, fallback: .rounded)).frame(maxWidth: .infinity, alignment: .trailing)
            }
            if let footer = spec.footer { Text(footer).font(tabFont(hand, size: 13, fallback: .rounded)).opacity(0.75) }
        }
        .foregroundStyle(ink)
        .padding(.horizontal, 24)
        .padding(.top, 22)
        .padding(.bottom, 30)
        .frame(maxWidth: 420, alignment: .leading)
        .background(Color(red: 0.98, green: 0.96, blue: 0.86))
        .clipShape(TabTornEdge())
        .shadow(color: .black.opacity(0.25), radius: 3, x: 1, y: 2)
        .rotationEffect(.degrees(-1.5))
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity)
    }

    // MARK: Telegram

    private var telegram: some View {
        let ink = Color(red: 0.16, green: 0.12, blue: 0.07)
        let type = tabFont("AmericanTypewriter", size: 15, fallback: .monospaced)
        return VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline) {
                Text("TELEGRAM").font(tabFont("AmericanTypewriter-Bold", size: 22, fallback: .monospaced, weight: .bold)).tracking(4)
                Spacer()
                if let sub = spec.subheading { Text(sub.uppercased()).font(tabFont("AmericanTypewriter", size: 11, fallback: .monospaced)) }
            }
            Rectangle().fill(ink).frame(height: 2)
            if let heading = spec.heading { Text(heading.uppercased()).font(type) }
            framedImage(ink, maxHeight: 180, border: 1)
            TabHandoutBody(markdown: spec.body.uppercased(), font: type, color: ink)
                .padding(10)
                .background(Color(red: 0.99, green: 0.97, blue: 0.88))
            if let reward = spec.reward { Text("REWARD \(reward.uppercased())").font(type) }
            if let signature = spec.signature {
                Text(signature.uppercased()).font(type).frame(maxWidth: .infinity, alignment: .trailing)
            }
            if let footer = spec.footer {
                Rectangle().fill(ink.opacity(0.5)).frame(height: 1)
                Text(footer.uppercased()).font(tabFont("AmericanTypewriter", size: 10, fallback: .monospaced)).opacity(0.8)
            }
        }
        .foregroundStyle(ink)
        .padding(22)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(red: 0.94, green: 0.87, blue: 0.63))
        .overlay(Rectangle().stroke(ink.opacity(0.35), lineWidth: 1))
    }

    // MARK: Shared

    @ViewBuilder
    private func framedImage(_ ink: Color, maxHeight: CGFloat, border: CGFloat = 2) -> some View {
        if let image {
            Image(nsImage: image)
                .resizable()
                .aspectRatio(contentMode: .fit)
                .frame(maxHeight: maxHeight)
                .overlay(Rectangle().stroke(ink, lineWidth: border))
                .frame(maxWidth: .infinity)
        }
    }
}

/// A handout's markdown body in the handout's own type and ink.
private struct TabHandoutBody: View {
    let blocks: [TabMarkdownBlock]
    let font: Font
    let color: Color
    var alignment: TextAlignment = .leading

    init(markdown: String, font: Font, color: Color, alignment: TextAlignment = .leading) {
        self.init(blocks: ccChatTabParseMarkdownBlocks(markdown: markdown), font: font, color: color, alignment: alignment)
    }

    init(blocks: [TabMarkdownBlock], font: Font, color: Color, alignment: TextAlignment = .leading) {
        self.blocks = blocks
        self.font = font
        self.color = color
        self.alignment = alignment
    }

    private var frameAlignment: Alignment { alignment == .center ? .center : .leading }

    var body: some View {
        VStack(alignment: alignment == .center ? .center : .leading, spacing: 10) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in
                switch block {
                case .heading(_, let text):
                    Text(tabInline(text)).font(font).bold()
                case .paragraph(let text):
                    Text(tabInline(text)).font(font)
                case .bullet(let text):
                    HStack(alignment: .firstTextBaseline, spacing: 6) {
                        Text("•").font(font)
                        Text(tabInline(text)).font(font)
                    }
                case .quote(let text):
                    HStack(spacing: 8) {
                        Rectangle().fill(color.opacity(0.5)).frame(width: 2)
                        Text(tabInline(text)).font(font).italic()
                    }
                    .fixedSize(horizontal: false, vertical: true)
                case .rule:
                    Rectangle().fill(color.opacity(0.4)).frame(height: 1)
                }
            }
            .frame(maxWidth: .infinity, alignment: frameAlignment)
        }
        .foregroundStyle(color)
        .multilineTextAlignment(alignment)
        .fixedSize(horizontal: false, vertical: true)
    }
}

/// A scrap of paper with a ragged bottom edge.
private struct TabTornEdge: Shape {
    func path(in rect: CGRect) -> Path {
        var p = Path()
        p.move(to: CGPoint(x: rect.minX, y: rect.minY))
        p.addLine(to: CGPoint(x: rect.maxX, y: rect.minY))
        p.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY - 6))
        let teeth = max(8, Int(rect.width / 14))
        let step = rect.width / CGFloat(teeth)
        for i in 0..<teeth {
            let x = rect.maxX - CGFloat(i + 1) * step
            // A fixed, uneven pattern so the tear looks torn rather than zigzagged.
            let depth: CGFloat = [6, 1, 4, 0, 5, 2, 6, 3][i % 8]
            p.addLine(to: CGPoint(x: x + step / 2, y: rect.maxY - depth))
            p.addLine(to: CGPoint(x: x, y: rect.maxY - 6 + CGFloat((i * 5) % 4)))
        }
        p.closeSubpath()
        return p
    }
}

// MARK: - scene

struct ChatSceneCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatSceneSpec
    let env: ChatRichBlockEnv

    var body: some View {
        let p = theme.palette
        ChatVizCard(icon: ChatRichBlockKind.scene.symbol, title: spec.title ?? ChatRichBlockKind.scene.displayName) {
            TabHeaderButton(symbol: "doc.on.doc", help: "Copy as text") {
                context.copyToClipboard(spec.plainText())
                context.showToast(ToastItemModel(id: "scene.copy", title: "Copied scene", tone: .success))
            }
        } content: {
            VStack(alignment: .leading, spacing: 0) {
                if let setting = spec.setting {
                    Text(tabInline(setting))
                        .font(.system(size: theme.pointSize(.body), design: .serif).italic())
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(p.surface.opacity(0.6))
                    Rectangle().fill(p.rowBorder).frame(height: 1)
                }
                VStack(alignment: .leading, spacing: 12) {
                    ForEach(Array(spec.beats.enumerated()), id: \.offset) { _, beat in
                        beatView(beat)
                    }
                }
                .padding(14)
                .frame(maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled)
            }
        }
    }

    @ViewBuilder
    private func beatView(_ beat: ChatSceneSpec.Beat) -> some View {
        let p = theme.palette
        let size = theme.pointSize(.chat)
        switch beat.kind {
        case .narration:
            Text(tabInline(beat.text))
                .font(.system(size: size, design: .serif))
                .foregroundStyle(p.text)
                .fixedSize(horizontal: false, vertical: true)
        case .dialogue:
            let speaker = beat.speaker ?? ""
            let color = speakerColor(speaker)
            HStack(spacing: 10) {
                Rectangle().fill(color.opacity(0.7)).frame(width: 2)
                VStack(alignment: .leading, spacing: 2) {
                    HStack(alignment: .firstTextBaseline, spacing: 6) {
                        Text(speaker)
                            .font(.system(size: theme.pointSize(.body), weight: .bold).smallCaps())
                            .foregroundStyle(color)
                        if let direction = beat.direction {
                            Text("(\(direction))")
                                .font(.system(size: theme.pointSize(.small)).italic())
                                .foregroundStyle(p.secondaryText)
                        }
                    }
                    Text(tabInline("“\(beat.text)”"))
                        .font(.system(size: size))
                        .foregroundStyle(p.text)
                }
            }
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityElement(children: .combine)
        case .action:
            HStack(spacing: 10) {
                Rectangle().fill(p.tertiaryText.opacity(0.6)).frame(width: 12, height: 1)
                Text(tabInline(beat.text))
                    .font(.system(size: size, design: .serif).italic())
                    .foregroundStyle(p.secondaryText)
            }
            .fixedSize(horizontal: false, vertical: true)
        case .aside:
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text("Table talk")
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .overlay(Capsule().stroke(p.border))
                Text(tabInline(beat.text))
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.tertiaryText)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    /// The speaker's color, the same slot of the viz palette every time they speak.
    private func speakerColor(_ speaker: String) -> Color {
        let palette = ChatVizPalette(theme: theme)
        return palette.seriesColor(at: TabScene.colorIndex(for: speaker, count: palette.series.count))
    }
}

import SwiftUI
import VesperCore

/// Hybrid streaming placeholder for in-progress rich visualization fences (`chart`, `graph`,
/// `mermaid`, `datatable`, `stats`, etc.): reserves stable visual height with a kind-aware
/// animated blueprint wireframe, surfaces live-parsed field chips as tokens land, and offers an
/// optional on-demand "Peek raw" source drawer without ever flashing raw JSON by default.
struct ChatStreamingRichBlockPlaceholderView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.vesperWindowVisible) private var windowVisible

    let pending: StreamingPendingRichBlock

    @State private var showRaw = false

    nonisolated static func isAnimationPaused(
        reduceMotion: Bool,
        windowVisible: Bool,
        appHidden: Bool = false
    ) -> Bool {
        !AnimationPolicy.shouldAnimate(
            working: true,
            context: AnimationPolicy.Context(
                reduceMotion: reduceMotion,
                windowVisible: windowVisible && !appHidden,
                appActive: true,
                lowPowerMode: false
            )
        )
    }

    private var animationsPaused: Bool {
        Self.isAnimationPaused(
            reduceMotion: reduceMotion,
            windowVisible: windowVisible,
            appHidden: AppPowerState.shared.isHidden
        )
    }

    private var category: StreamingRichBlockVisualCategory {
        ChatStreamingMarkdownLogic.visualCategory(for: pending.kind)
    }

    private var bodyHeight: CGFloat {
        let total = CGFloat(ChatStreamingMarkdownLogic.preferredPlaceholderHeight(for: pending.kind))
        // Reserve ~94pt for header, chips strip, and footer so total card height stays stable.
        return max(68, total - 94)
    }

    var body: some View {
        let p = theme.palette
        let accentSoft = theme.swiftUIColor("accent-soft", fallback: p.accent.opacity(0.14))
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)

        VStack(alignment: .leading, spacing: 0) {
            headerBar(accentSoft: accentSoft)

            if !pending.chips.isEmpty {
                chipsBar()
            }

            ZStack {
                if showRaw {
                    rawPeekBody()
                        .transition(.opacity)
                } else {
                    blueprintCanvasBody()
                        .transition(.opacity)
                }
            }
            .frame(maxWidth: .infinity)
            .frame(height: bodyHeight)
            .clipped()
            .animation(.easeOut(duration: 0.18), value: showRaw)

            footerBar()
        }
        .background(sunken, in: RoundedRectangle(cornerRadius: 12))
        .overlay(alignment: .bottom) {
            hairlineProgressBar(accent: p.accent)
                .clipShape(UnevenRoundedRectangle(bottomLeadingRadius: 12, bottomTrailingRadius: 12))
        }
        .overlay(
            RoundedRectangle(cornerRadius: 12)
                .stroke(p.accent.opacity(0.32), lineWidth: 1)
        )
        .accessibilityElement(children: .combine)
        .accessibilityLabel(pending.title ?? ChatStreamingMarkdownLogic.placeholderLabel(for: pending.kind))
    }

    // MARK: - Header

    private func headerBar(accentSoft: Color) -> some View {
        let p = theme.palette
        return HStack(spacing: 8) {
            Text(ChatStreamingMarkdownLogic.badgeLabel(for: pending.kind))
                .font(.system(size: 10.5, weight: .semibold, design: .monospaced))
                .foregroundStyle(p.accent)
                .padding(.horizontal, 7)
                .padding(.vertical, 2.5)
                .background(accentSoft, in: RoundedRectangle(cornerRadius: 6))
                .overlay(
                    RoundedRectangle(cornerRadius: 6)
                        .stroke(p.accent.opacity(0.28), lineWidth: 1)
                )

            if let title = pending.title, !title.isEmpty {
                Text(title)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                    .truncationMode(.tail)
            } else {
                Text(ChatStreamingMarkdownLogic.placeholderLabel(for: pending.kind))
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)
            }

            Spacer(minLength: 8)

            if pending.byteCount > 0 {
                Text(Self.formattedBytes(pending.byteCount))
                    .font(.system(size: 11, weight: .regular, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .monospacedDigit()
            }

            if !pending.rawBody.isEmpty {
                Button {
                    showRaw.toggle()
                } label: {
                    HStack(spacing: 4) {
                        Image(systemName: showRaw ? "eye.slash" : "eye")
                            .font(.system(size: 10, weight: .medium))
                        Text(showRaw ? "Hide raw" : "Peek raw")
                            .font(.system(size: 11, weight: .medium))
                    }
                    .foregroundStyle(showRaw ? p.text : p.secondaryText)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(
                        showRaw ? accentSoft : p.surface,
                        in: RoundedRectangle(cornerRadius: 6)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 6)
                            .stroke(showRaw ? p.accent.opacity(0.4) : p.border, lineWidth: 1)
                    )
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.horizontal, 12)
        .padding(.top, 10)
        .padding(.bottom, 8)
    }

    // MARK: - Live Parsed Chips

    private func chipsBar() -> some View {
        let p = theme.palette
        let doneBg = theme.swiftUIColor("pill-done-bg", fallback: Color.green.opacity(0.14))
        let doneFg = theme.swiftUIColor("pill-done-fg", fallback: theme.swiftUIColor("state-done", fallback: .green))

        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(pending.chips) { chip in
                    HStack(spacing: 4) {
                        Image(systemName: chip.isParsed ? "checkmark" : "circle.dotted")
                            .font(.system(size: 9, weight: .semibold))
                        Text(chip.label)
                            .font(.system(size: 10.5, weight: .medium, design: .monospaced))
                    }
                    .foregroundStyle(chip.isParsed ? doneFg : p.tertiaryText)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2.5)
                    .background(
                        chip.isParsed ? doneBg : p.surface.opacity(0.8),
                        in: RoundedRectangle(cornerRadius: 6)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 6)
                            .stroke(
                                chip.isParsed ? doneFg.opacity(0.32) : p.border,
                                lineWidth: 1
                            )
                    )
                    .animation(.easeOut(duration: 0.2), value: chip.isParsed)
                }
            }
            .padding(.horizontal, 12)
        }
        .padding(.bottom, 8)
    }

    // MARK: - Kind-Aware Blueprint Wireframe Body

    @ViewBuilder
    private func blueprintCanvasBody() -> some View {
        let p = theme.palette
        let paused = animationsPaused
        Group {
            if paused {
                Canvas { ctx, size in
                    drawBlueprintGrid(ctx: &ctx, size: size, accent: p.accent)
                    drawKindWireframe(ctx: &ctx, size: size, accent: p.accent, border: p.border, time: 0.45)
                }
            } else {
                TimelineView(.animation(minimumInterval: 1.0 / 30.0)) { timeline in
                    let t = timeline.date.timeIntervalSinceReferenceDate
                    Canvas { ctx, size in
                        drawBlueprintGrid(ctx: &ctx, size: size, accent: p.accent)
                        drawKindWireframe(ctx: &ctx, size: size, accent: p.accent, border: p.border, time: t)
                        drawShimmerSweep(ctx: &ctx, size: size, accent: p.accent, time: t)
                    }
                }
            }
        }
        .padding(.horizontal, 12)
    }

    private func drawBlueprintGrid(ctx: inout GraphicsContext, size: CGSize, accent: Color) {
        let step: CGFloat = 20
        var path = Path()
        var x: CGFloat = step
        while x < size.width {
            path.move(to: CGPoint(x: x, y: 0))
            path.addLine(to: CGPoint(x: x, y: size.height))
            x += step
        }
        var y: CGFloat = step
        while y < size.height {
            path.move(to: CGPoint(x: 0, y: y))
            path.addLine(to: CGPoint(x: size.width, y: y))
            y += step
        }
        ctx.stroke(path, with: .color(accent.opacity(0.06)), lineWidth: 1)
    }

    private func drawShimmerSweep(ctx: inout GraphicsContext, size: CGSize, accent: Color, time: TimeInterval) {
        let cycle = (time * 0.48).truncatingRemainder(dividingBy: 1.0)
        let bandWidth = max(90, size.width * 0.34)
        let centerX = -bandWidth + (size.width + bandWidth * 2) * CGFloat(cycle)
        let rect = CGRect(x: centerX - bandWidth * 0.5, y: 0, width: bandWidth, height: size.height)
        let gradient = Gradient(colors: [
            accent.opacity(0),
            accent.opacity(0.08),
            accent.opacity(0),
        ])
        ctx.fill(
            Path(rect),
            with: .linearGradient(
                gradient,
                startPoint: CGPoint(x: rect.minX, y: 0),
                endPoint: CGPoint(x: rect.maxX, y: size.height * 0.35)
            )
        )
    }

    private func drawKindWireframe(
        ctx: inout GraphicsContext,
        size: CGSize,
        accent: Color,
        border: Color,
        time: TimeInterval
    ) {
        let padX: CGFloat = 18
        let padY: CGFloat = 12
        let w = max(40, size.width - padX * 2)
        let h = max(36, size.height - padY * 2)

        switch category {
        case .chart:
            let baselineY = padY + h - 4
            var axis = Path()
            axis.move(to: CGPoint(x: padX, y: baselineY))
            axis.addLine(to: CGPoint(x: padX + w, y: baselineY))
            ctx.stroke(axis, with: .color(border.opacity(0.9)), style: StrokeStyle(lineWidth: 1, dash: [4, 4]))

            let heights: [CGFloat] = [0.46, 0.82, 0.62, 0.94, 0.55]
            let count = heights.count
            let slotW = w / CGFloat(count)
            let barW = min(38, slotW * 0.52)
            for (idx, baseFrac) in heights.enumerated() {
                let pulse = 0.88 + 0.12 * sin(time * 2.4 + Double(idx) * 0.7)
                let barH = max(14, (h - 14) * baseFrac * CGFloat(pulse))
                let bx = padX + slotW * CGFloat(idx) + (slotW - barW) * 0.5
                let rect = CGRect(x: bx, y: baselineY - barH, width: barW, height: barH)
                let rounded = Path(roundedRect: rect, cornerRadius: 5)
                let alpha = 0.14 + 0.08 * sin(time * 2.4 + Double(idx) * 0.7)
                ctx.fill(rounded, with: .color(accent.opacity(alpha)))
                ctx.stroke(rounded, with: .color(accent.opacity(0.45)), style: StrokeStyle(lineWidth: 1, dash: [4, 3]))
            }

        case .diagram:
            let cy = padY + h * 0.5
            let left = CGPoint(x: padX + w * 0.14, y: cy)
            let topMid = CGPoint(x: padX + w * 0.48, y: padY + h * 0.26)
            let botMid = CGPoint(x: padX + w * 0.48, y: padY + h * 0.74)
            let right = CGPoint(x: padX + w * 0.86, y: cy)

            var edges = Path()
            for (a, b) in [(left, topMid), (left, botMid), (topMid, right), (botMid, right)] {
                edges.move(to: a)
                edges.addLine(to: b)
            }
            let dashPhase = CGFloat(-time * 24)
            ctx.stroke(edges, with: .color(accent.opacity(0.45)), style: StrokeStyle(lineWidth: 1.5, dash: [5, 5], dashPhase: dashPhase))

            let nodeW: CGFloat = min(74, w * 0.2)
            let nodeH: CGFloat = 28
            for (idx, pt) in [left, topMid, botMid, right].enumerated() {
                let alpha = 0.12 + 0.09 * (0.5 + 0.5 * sin(time * 2.2 + Double(idx) * 0.9))
                let rect = CGRect(x: pt.x - nodeW * 0.5, y: pt.y - nodeH * 0.5, width: nodeW, height: nodeH)
                let box = Path(roundedRect: rect, cornerRadius: 7)
                ctx.fill(box, with: .color(accent.opacity(alpha)))
                ctx.stroke(box, with: .color(accent.opacity(0.55)), style: StrokeStyle(lineWidth: 1.2, dash: [4, 3]))
            }

        case .table:
            let rows = 4
            let rowH = min(22, (h - 12) / CGFloat(rows))
            for r in 0..<rows {
                let y = padY + CGFloat(r) * (rowH + 6)
                let isHeader = r == 0
                let pulse = 0.5 + 0.5 * sin(time * 2.1 + Double(r) * 0.6)
                let rect = CGRect(x: padX, y: y, width: w, height: rowH)
                let pth = Path(roundedRect: rect, cornerRadius: 5)
                ctx.fill(pth, with: .color(accent.opacity(isHeader ? 0.18 : (0.07 + 0.05 * pulse))))
                ctx.stroke(pth, with: .color(accent.opacity(isHeader ? 0.45 : 0.22)), style: StrokeStyle(lineWidth: 1, dash: isHeader ? [] : [4, 4]))
            }

        case .stats:
            let cols = 3
            let gap: CGFloat = 10
            let tileW = (w - gap * CGFloat(cols - 1)) / CGFloat(cols)
            let tileH = min(52, h - 4)
            let ty = padY + (h - tileH) * 0.5
            for idx in 0..<cols {
                let tx = padX + CGFloat(idx) * (tileW + gap)
                let pulse = 0.5 + 0.5 * sin(time * 2.2 + Double(idx) * 0.8)
                let rect = CGRect(x: tx, y: ty, width: tileW, height: tileH)
                let card = Path(roundedRect: rect, cornerRadius: 8)
                ctx.fill(card, with: .color(accent.opacity(0.08 + 0.06 * pulse)))
                ctx.stroke(card, with: .color(accent.opacity(0.4)), style: StrokeStyle(lineWidth: 1, dash: [4, 3]))
                let valRect = CGRect(x: tx + 10, y: ty + 14, width: tileW * 0.45, height: 10)
                ctx.fill(Path(roundedRect: valRect, cornerRadius: 3), with: .color(accent.opacity(0.28)))
                let subRect = CGRect(x: tx + 10, y: ty + 31, width: tileW * 0.65, height: 6)
                ctx.fill(Path(roundedRect: subRect, cornerRadius: 2), with: .color(accent.opacity(0.14)))
            }

        case .timeline:
            let lanes: [(CGFloat, CGFloat)] = [(0.06, 0.34), (0.28, 0.44), (0.52, 0.40)]
            let laneH: CGFloat = 18
            for (idx, span) in lanes.enumerated() {
                let y = padY + 8 + CGFloat(idx) * (laneH + 12)
                var rail = Path()
                rail.move(to: CGPoint(x: padX, y: y + laneH * 0.5))
                rail.addLine(to: CGPoint(x: padX + w, y: y + laneH * 0.5))
                ctx.stroke(rail, with: .color(border.opacity(0.75)), style: StrokeStyle(lineWidth: 1, dash: [3, 4]))

                let pulse = 0.5 + 0.5 * sin(time * 2.2 + Double(idx) * 0.8)
                let rect = CGRect(x: padX + w * span.0, y: y, width: w * span.1, height: laneH)
                let bar = Path(roundedRect: rect, cornerRadius: 6)
                ctx.fill(bar, with: .color(accent.opacity(0.14 + 0.1 * pulse)))
                ctx.stroke(bar, with: .color(accent.opacity(0.48)), style: StrokeStyle(lineWidth: 1, dash: [4, 3]))
            }

        case .map:
            let pins = [
                CGPoint(x: padX + w * 0.22, y: padY + h * 0.62),
                CGPoint(x: padX + w * 0.52, y: padY + h * 0.32),
                CGPoint(x: padX + w * 0.78, y: padY + h * 0.58),
            ]
            var route = Path()
            route.move(to: pins[0])
            route.addQuadCurve(to: pins[1], control: CGPoint(x: padX + w * 0.34, y: padY + h * 0.25))
            route.addQuadCurve(to: pins[2], control: CGPoint(x: padX + w * 0.68, y: padY + h * 0.25))
            ctx.stroke(route, with: .color(accent.opacity(0.45)), style: StrokeStyle(lineWidth: 1.6, dash: [5, 5], dashPhase: CGFloat(-time * 22)))
            for (idx, pt) in pins.enumerated() {
                let pulse = 0.5 + 0.5 * sin(time * 2.5 + Double(idx) * 1.1)
                let ringR: CGFloat = 10 + 4 * CGFloat(pulse)
                let ring = Path(ellipseIn: CGRect(x: pt.x - ringR, y: pt.y - ringR, width: ringR * 2, height: ringR * 2))
                ctx.stroke(ring, with: .color(accent.opacity(0.28 + 0.2 * pulse)), lineWidth: 1)
                let dot = Path(ellipseIn: CGRect(x: pt.x - 4.5, y: pt.y - 4.5, width: 9, height: 9))
                ctx.fill(dot, with: .color(accent.opacity(0.75)))
            }

        case .media:
            let cols = 3
            let gap: CGFloat = 10
            let cardW = (w - gap * CGFloat(cols - 1)) / CGFloat(cols)
            let cardH = min(56, h - 4)
            let cy = padY + (h - cardH) * 0.5
            for idx in 0..<cols {
                let pulse = 0.5 + 0.5 * sin(time * 2.0 + Double(idx) * 0.8)
                let rect = CGRect(x: padX + CGFloat(idx) * (cardW + gap), y: cy, width: cardW, height: cardH)
                let pth = Path(roundedRect: rect, cornerRadius: 8)
                ctx.fill(pth, with: .color(accent.opacity(0.08 + 0.06 * pulse)))
                ctx.stroke(pth, with: .color(accent.opacity(0.38)), style: StrokeStyle(lineWidth: 1, dash: [4, 3]))
            }

        case .code, .generic:
            let lineFracs: [CGFloat] = [0.68, 0.92, 0.54, 0.78]
            let lineH: CGFloat = 10
            for (idx, frac) in lineFracs.enumerated() {
                let y = padY + 8 + CGFloat(idx) * (lineH + 10)
                guard y + lineH <= padY + h else { break }
                let pulse = 0.5 + 0.5 * sin(time * 2.1 + Double(idx) * 0.65)
                let rect = CGRect(x: padX, y: y, width: w * frac, height: lineH)
                ctx.fill(Path(roundedRect: rect, cornerRadius: 4), with: .color(accent.opacity(0.12 + 0.08 * pulse)))
            }
        }
    }

    // MARK: - Optional Raw Peek Drawer

    private func rawPeekBody() -> some View {
        let p = theme.palette
        return ScrollViewReader { proxy in
            ScrollView([.vertical, .horizontal], showsIndicators: true) {
                VStack(alignment: .leading, spacing: 0) {
                    Text(pending.rawBody)
                        .font(.system(size: 11, weight: .regular, design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Color.clear
                        .frame(height: 1)
                        .id("raw-peek-tail")
                }
                .padding(10)
            }
            .onChange(of: pending.byteCount) { _, _ in
                proxy.scrollTo("raw-peek-tail", anchor: .bottom)
            }
        }
        .background(p.surface.opacity(0.55), in: RoundedRectangle(cornerRadius: 8))
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(p.border, lineWidth: 1)
        )
        .padding(.horizontal, 12)
    }

    // MARK: - Footer & Hairline Glow

    private func footerBar() -> some View {
        let p = theme.palette
        return HStack(spacing: 8) {
            Text(footerStatusText)
                .font(.system(size: 11))
                .foregroundStyle(p.tertiaryText)
                .lineLimit(1)
            Spacer(minLength: 6)
            Text(showRaw ? "Inspecting live source" : "Rendering on close")
                .font(.system(size: 11))
                .foregroundStyle(p.tertiaryText)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
    }

    private var footerStatusText: String {
        if pending.lineCount > 0 {
            let unit = pending.lineCount == 1 ? "line" : "lines"
            return "Streaming \(pending.kind) spec · \(pending.lineCount) \(unit)"
        }
        return "Streaming \(pending.kind) spec…"
    }

    @ViewBuilder
    private func hairlineProgressBar(accent: Color) -> some View {
        let paused = animationsPaused
        Group {
            if paused {
                hairlineProgressBarContent(accent: accent, cycle: 0.5)
            } else {
                TimelineView(.animation(minimumInterval: 1.0 / 30.0)) { timeline in
                    let cycle = (timeline.date.timeIntervalSinceReferenceDate * 0.72).truncatingRemainder(dividingBy: 1.0)
                    hairlineProgressBarContent(accent: accent, cycle: cycle)
                }
            }
        }
        .frame(height: 2)
    }

    private func hairlineProgressBarContent(accent: Color, cycle: Double) -> some View {
        GeometryReader { geo in
            let width = geo.size.width
            let glowW = max(60, width * 0.36)
            let offsetX = -glowW + (width + glowW) * CGFloat(cycle)
            ZStack(alignment: .leading) {
                Rectangle().fill(accent.opacity(0.08))
                LinearGradient(
                    colors: [accent.opacity(0), accent.opacity(0.85), accent.opacity(0)],
                    startPoint: .leading,
                    endPoint: .trailing
                )
                .frame(width: glowW)
                .offset(x: offsetX)
            }
        }
    }

    private static func formattedBytes(_ bytes: Int64) -> String {
        if bytes < 1024 {
            return "\(bytes) B"
        }
        return String(format: "%.1f KB", Double(bytes) / 1024.0)
    }
}

/// Compact settled-card placeholder used only while a turn is still streaming and a closed rich
/// block requires a persisted `messageId` (such as server-proxied link previews or workflow cards),
/// preventing premature 404 requests while still never flashing raw JSON.
struct ChatStreamingSettlingCardView: View {
    @Environment(\.vesperTheme) private var theme

    let badge: String
    let title: String
    let detail: String

    var body: some View {
        let p = theme.palette
        let accentSoft = theme.swiftUIColor("accent-soft", fallback: p.accent.opacity(0.14))
        let doneFg = theme.swiftUIColor("pill-done-fg", fallback: theme.swiftUIColor("state-done", fallback: .green))

        HStack(spacing: 10) {
            Text(badge)
                .font(.system(size: 10.5, weight: .semibold, design: .monospaced))
                .foregroundStyle(p.accent)
                .padding(.horizontal, 7)
                .padding(.vertical, 2.5)
                .background(accentSoft, in: RoundedRectangle(cornerRadius: 6))

            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                Text(detail)
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
            }

            Spacer(minLength: 8)

            Image(systemName: "checkmark.circle.fill")
                .font(.system(size: 13))
                .foregroundStyle(doneFg)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }
}

import SwiftUI
import VesperCore

/// Interactive SwiftUI Canvas renderer for the CodeGraph Package Architecture Map.
struct CodeGraphCanvasView: View {
    @Environment(\.vesperTheme) private var theme

    let graph: PackageGraphResult
    let layout: CodeGraphLayout
    let searchQuery: String
    @Binding var selectedPackageId: String?

    @State private var viewport = CodeGraphViewport()
    @State private var dragStartViewport: CodeGraphViewport?
    @State private var magnifyStartScale: Double?
    @State private var hoveredPackageId: String?
    @State private var spotlightCycles = false
    @State private var canvasSize: CGSize = CGSize(width: 900, height: 600)

    private var activeFocusId: String? {
        hoveredPackageId ?? selectedPackageId
    }

    var body: some View {
        let p = theme.palette
        let surfaceSunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)

        ZStack {
            surfaceSunken

            if layout.nodes.isEmpty {
                emptyCanvasState
            } else {
                interactiveCanvas
            }

            // Bottom-left floating stats & cycle spotlight pill
            VStack {
                Spacer()
                HStack(alignment: .bottom) {
                    legendPill
                    Spacer()
                    zoomControls
                }
                .padding(14)
            }
        }
        .clipped()
        .onChange(of: graph.commit) { _, _ in
            viewport = CodeGraphViewport()
            spotlightCycles = false
        }
    }

    // MARK: - Interactive Canvas

    private var interactiveCanvas: some View {
        let p = theme.palette
        let accentColor = p.accent
        let dangerColor = theme.swiftUIColor("state-blocked", fallback: Color(cssHex: "#DC2626") ?? .red)
        let cardBg = p.surface
        let textColor = p.text
        let secondaryText = p.secondaryText
        let borderColor = p.border

        let nodeById = Dictionary(uniqueKeysWithValues: layout.nodes.map { ($0.id, $0) })
        let neighborhood: CodeGraphNeighborhood? = activeFocusId.map {
            CodeGraphLogic.neighborhood(of: $0, edges: layout.edges)
        }
        let needle = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let hasSearch = !needle.isEmpty

        return GeometryReader { proxy in
            let w = Double(max(1, proxy.size.width))
            let h = Double(max(1, proxy.size.height))
            let effScale = viewport.effectiveScale(bounds: layout.bounds, canvasWidth: w, canvasHeight: h)

            Canvas { gc, size in
                let cw = Double(size.width)
                let ch = Double(size.height)

                // Subtle architectural dot grid
                drawSubtleGrid(gc: &gc, width: cw, height: ch, color: borderColor)

                // 1. Draw directed curved Bezier edges with arrowheads
                for edge in layout.edges {
                    guard let fromNode = nodeById[edge.from], let toNode = nodeById[edge.to] else { continue }
                    let isInNeighborhood = neighborhood?.allEdgeIds.contains(edge.id) ?? false
                    let isCycleDimmed = spotlightCycles && !edge.inCycle
                    let isFocusDimmed = (neighborhood != nil && !isInNeighborhood) && !spotlightCycles
                    let dimmed = isCycleDimmed || isFocusDimmed

                    let fromPt = anchorPoint(from: fromNode, toward: toNode, bounds: layout.bounds, canvasW: cw, canvasH: ch)
                    let toPt = anchorPoint(from: toNode, toward: fromNode, bounds: layout.bounds, canvasW: cw, canvasH: ch)

                    let dx = toPt.x - fromPt.x
                    let dy = toPt.y - fromPt.y
                    let dist = hypot(dx, dy)
                    guard dist > 4 else { continue }

                    // Quadratic curve control point offset slightly perpendicular to the segment
                    let curveOffset = min(44.0, max(14.0, dist * 0.16)) * (fromNode.layer <= toNode.layer ? 1.0 : -1.4)
                    let nx = -dy / dist
                    let ny = dx / dist
                    let midX = (fromPt.x + toPt.x) * 0.5 + nx * curveOffset
                    let midY = (fromPt.y + toPt.y) * 0.5 + ny * curveOffset
                    let ctrl = CGPoint(x: midX, y: midY)

                    var path = Path()
                    path.move(to: fromPt)
                    path.addQuadCurve(to: toPt, control: ctrl)

                    let strokeColor: Color = {
                        if edge.inCycle { return dangerColor }
                        if isInNeighborhood { return accentColor }
                        return secondaryText
                    }()
                    let lineWidth: CGFloat = {
                        if edge.inCycle { return dimmed ? 1.0 : 2.1 }
                        if isInNeighborhood { return 2.0 }
                        return dimmed ? 0.8 : (edge.kind == "import" ? 1.25 : 1.0)
                    }()

                    gc.opacity = dimmed ? 0.12 : (edge.inCycle || isInNeighborhood ? 0.92 : 0.45)
                    let style = edge.kind == "reference"
                        ? StrokeStyle(lineWidth: lineWidth, lineCap: .round, dash: [4, 3])
                        : StrokeStyle(lineWidth: lineWidth, lineCap: .round)
                    gc.stroke(path, with: .color(strokeColor), style: style)

                    // Arrowhead tangent at t = 1 is (toPt - ctrl)
                    let tanX = toPt.x - ctrl.x
                    let tanY = toPt.y - ctrl.y
                    let tanLen = hypot(tanX, tanY)
                    if tanLen > 0.001 {
                        let ux = tanX / tanLen
                        let uy = tanY / tanLen
                        let arrowLen = max(6.0, min(10.0, 8.0 * effScale))
                        let arrowW = arrowLen * 0.52
                        let tip = toPt
                        let left = CGPoint(x: tip.x - ux * arrowLen + uy * arrowW, y: tip.y - uy * arrowLen - ux * arrowW)
                        let right = CGPoint(x: tip.x - ux * arrowLen - uy * arrowW, y: tip.y - uy * arrowLen + ux * arrowW)
                        var arrow = Path()
                        arrow.move(to: tip)
                        arrow.addLine(to: left)
                        arrow.addLine(to: right)
                        arrow.closeSubpath()
                        gc.fill(arrow, with: .color(strokeColor))
                    }
                }

                // 2. Draw crisp rounded package node cards
                for item in layout.nodes {
                    let center = viewport.worldToScreen(
                        x: item.x,
                        y: item.y,
                        bounds: layout.bounds,
                        canvasWidth: cw,
                        canvasHeight: ch
                    )
                    let cardW = item.width * effScale
                    let cardH = item.height * effScale
                    let rect = CGRect(
                        x: center.x - cardW * 0.5,
                        y: center.y - cardH * 0.5,
                        width: cardW,
                        height: cardH
                    )
                    // Skip cards completely outside visible bounds
                    if rect.maxX < -40 || rect.minX > cw + 40 || rect.maxY < -40 || rect.minY > ch + 40 {
                        continue
                    }

                    let isSelected = item.id == selectedPackageId
                    let isHovered = item.id == hoveredPackageId
                    let inNeighborhood = neighborhood?.allNodeIds.contains(item.id) ?? true
                    let matchesSearch = !hasSearch
                        || item.node.name.lowercased().contains(needle)
                        || item.node.dir.lowercased().contains(needle)
                        || item.node.language.lowercased().contains(needle)

                    let dimmed: Bool = {
                        if spotlightCycles && !item.node.inCycle { return true }
                        if !matchesSearch { return true }
                        if !spotlightCycles && neighborhood != nil && !inNeighborhood { return true }
                        return false
                    }()

                    let cornerRadius = max(5.0, min(11.0, 9.0 * effScale))
                    let cardShape = RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    let cardPath = cardShape.path(in: rect)

                    gc.opacity = dimmed ? 0.22 : 1.0

                    // Crimson cycle glow halo
                    if item.node.inCycle {
                        let glowRect = rect.insetBy(dx: -3.5, dy: -3.5)
                        let glowPath = RoundedRectangle(cornerRadius: cornerRadius + 2.5, style: .continuous).path(in: glowRect)
                        gc.stroke(glowPath, with: .color(dangerColor.opacity(0.32)), lineWidth: 3.5)
                    } else if isSelected {
                        let glowRect = rect.insetBy(dx: -3.0, dy: -3.0)
                        let glowPath = RoundedRectangle(cornerRadius: cornerRadius + 2.0, style: .continuous).path(in: glowRect)
                        gc.stroke(glowPath, with: .color(accentColor.opacity(0.28)), lineWidth: 3.0)
                    }

                    // Card fill
                    gc.fill(cardPath, with: .color(cardBg))

                    // Language accent left stripe
                    let stripeW = max(3.0, min(5.5, 4.5 * effScale))
                    let langColor = Color(cssHex: CodeGraphLogic.languageAccentHex(item.node.language)) ?? accentColor
                    let stripeRect = CGRect(x: rect.minX, y: rect.minY, width: stripeW, height: rect.height)
                    gc.drawLayer { layer in
                        layer.clip(to: cardPath)
                        layer.fill(Path(stripeRect), with: .color(item.node.inCycle ? dangerColor : langColor))
                    }

                    // Card border
                    let strokeColor: Color = {
                        if item.node.inCycle { return dangerColor }
                        if isSelected { return accentColor }
                        if isHovered { return accentColor.opacity(0.75) }
                        return borderColor
                    }()
                    let borderWidth: CGFloat = (isSelected || item.node.inCycle) ? 1.6 : (isHovered ? 1.3 : 0.9)
                    gc.stroke(cardPath, with: .color(strokeColor), lineWidth: borderWidth)

                    // Text labels when zoom is large enough to read
                    if cardW >= 72 && cardH >= 28 {
                        let titleSize = max(9.0, min(13.0, 11.5 * effScale))
                        let metaSize = max(8.0, min(10.5, 9.2 * effScale))
                        let insetX = stripeW + max(6.0, 8.0 * effScale)

                        let displayName = item.node.name.count > 22
                            ? String(item.node.name.prefix(21)) + "\u{2026}"
                            : item.node.name
                        let titleText = Text(displayName)
                            .font(.system(size: titleSize, weight: isSelected || isHovered ? .semibold : .medium))
                            .foregroundStyle(textColor)
                        let resolvedTitle = gc.resolve(titleText)
                        gc.draw(
                            resolvedTitle,
                            at: CGPoint(x: rect.minX + insetX, y: rect.minY + cardH * 0.34),
                            anchor: .leading
                        )

                        if cardH >= 38 {
                            let pillStr = "\(item.node.fileCount)f · \(item.node.symbolCount)s"
                            let metaText = Text(pillStr)
                                .font(.system(size: metaSize, weight: .regular, design: .monospaced))
                                .foregroundStyle(item.node.inCycle ? dangerColor : secondaryText)
                            let resolvedMeta = gc.resolve(metaText)
                            gc.draw(
                                resolvedMeta,
                                at: CGPoint(x: rect.minX + insetX, y: rect.minY + cardH * 0.70),
                                anchor: .leading
                            )
                        }
                    }
                }
            }
            .contentShape(Rectangle())
            .onAppear {
                canvasSize = proxy.size
            }
            .onChange(of: proxy.size) { _, next in
                canvasSize = next
            }
            .onCanvasScrollWheel { action in
                switch action {
                case .zoom(let factor, let ax, let ay):
                    viewport = viewport.zoomed(
                        by: factor,
                        aroundX: ax,
                        aroundY: ay,
                        bounds: layout.bounds,
                        canvasWidth: w,
                        canvasHeight: h
                    )
                    return true
                case .pan(let dx, let dy):
                    viewport = viewport.panned(deltaX: dx, deltaY: dy)
                    return true
                case .ignore:
                    return false
                }
            }
            .onContinuousHover { phase in
                switch phase {
                case .active(let loc):
                    let world = viewport.screenToWorld(
                        x: Double(loc.x),
                        y: Double(loc.y),
                        bounds: layout.bounds,
                        canvasWidth: w,
                        canvasHeight: h
                    )
                    hoveredPackageId = CodeGraphLogic.hitTest(worldX: world.x, worldY: world.y, nodes: layout.nodes)?.id
                case .ended:
                    hoveredPackageId = nil
                }
            }
            .gesture(
                SpatialTapGesture(count: 2)
                    .onEnded { _ in
                        withAnimation(.easeOut(duration: 0.2)) {
                            viewport = CodeGraphViewport()
                        }
                    }
            )
            .simultaneousGesture(
                SpatialTapGesture(count: 1)
                    .onEnded { event in
                        let world = viewport.screenToWorld(
                            x: Double(event.location.x),
                            y: Double(event.location.y),
                            bounds: layout.bounds,
                            canvasWidth: w,
                            canvasHeight: h
                        )
                        if let hit = CodeGraphLogic.hitTest(worldX: world.x, worldY: world.y, nodes: layout.nodes) {
                            selectedPackageId = hit.id
                        } else {
                            selectedPackageId = nil
                        }
                    }
            )
            .gesture(
                DragGesture(minimumDistance: 4)
                    .onChanged { value in
                        if dragStartViewport == nil {
                            dragStartViewport = viewport
                        }
                        if let start = dragStartViewport {
                            viewport = start.panned(
                                deltaX: Double(value.translation.width),
                                deltaY: Double(value.translation.height)
                            )
                        }
                    }
                    .onEnded { _ in
                        dragStartViewport = nil
                    }
            )
            .simultaneousGesture(
                MagnificationGesture()
                    .onChanged { value in
                        let base = magnifyStartScale ?? viewport.scale
                        if magnifyStartScale == nil { magnifyStartScale = base }
                        viewport.scale = CodeGraphViewport.clampScale(base * Double(value))
                    }
                    .onEnded { _ in
                        magnifyStartScale = nil
                    }
            )
        }
    }

    private func anchorPoint(
        from source: CodeGraphPositionedNode,
        toward target: CodeGraphPositionedNode,
        bounds: CodeGraphBounds,
        canvasW: Double,
        canvasH: Double
    ) -> CGPoint {
        let pFrom = viewport.worldToScreen(x: source.x, y: source.y, bounds: bounds, canvasWidth: canvasW, canvasHeight: canvasH)
        let pTo = viewport.worldToScreen(x: target.x, y: target.y, bounds: bounds, canvasWidth: canvasW, canvasHeight: canvasH)
        let eff = viewport.effectiveScale(bounds: bounds, canvasWidth: canvasW, canvasHeight: canvasH)
        let halfW = source.width * eff * 0.5
        let halfH = source.height * eff * 0.5
        let dx = pTo.x - pFrom.x
        let dy = pTo.y - pFrom.y
        if abs(dx) < 0.001 && abs(dy) < 0.001 {
            return CGPoint(x: pFrom.x, y: pFrom.y)
        }
        let tx = abs(dx) > 0.001 ? halfW / abs(dx) : Double.infinity
        let ty = abs(dy) > 0.001 ? halfH / abs(dy) : Double.infinity
        let t = min(tx, ty)
        return CGPoint(x: pFrom.x + dx * t, y: pFrom.y + dy * t)
    }

    private func drawSubtleGrid(gc: inout GraphicsContext, width: Double, height: Double, color: Color) {
        let step = 28.0
        guard width > 0, height > 0 else { return }
        gc.opacity = 0.25
        var dots = Path()
        var x = step
        while x < width {
            var y = step
            while y < height {
                dots.addRect(CGRect(x: x, y: y, width: 1.2, height: 1.2))
                y += step
            }
            x += step
        }
        gc.fill(dots, with: .color(color))
        gc.opacity = 1.0
    }

    // MARK: - Floating HUD Overlays

    private var legendPill: some View {
        let p = theme.palette
        let dangerColor = theme.swiftUIColor("state-blocked", fallback: Color(cssHex: "#DC2626") ?? .red)

        return HStack(spacing: 10) {
            Label("\(graph.totalPackages) Packages", systemImage: "square.stack.3d.up")
                .vesperText(.small, theme)
                .foregroundStyle(p.secondaryText)

            Divider().frame(height: 12).overlay(p.border)

            Label("\(graph.totalEdges) Edges", systemImage: "arrow.triangle.branch")
                .vesperText(.small, theme)
                .foregroundStyle(p.secondaryText)

            if graph.cycleCount > 0 {
                Divider().frame(height: 12).overlay(p.border)

                Button {
                    withAnimation(.easeInOut(duration: 0.16)) {
                        spotlightCycles.toggle()
                    }
                } label: {
                    HStack(spacing: 4) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .font(.system(size: 10))
                        Text("\(graph.cycleCount) Cycle\(graph.cycleCount == 1 ? "" : "s")")
                            .vesperText(.small, theme)
                            .fontWeight(.semibold)
                    }
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(
                        spotlightCycles ? dangerColor : dangerColor.opacity(0.14),
                        in: Capsule()
                    )
                    .foregroundStyle(spotlightCycles ? Color.white : dangerColor)
                }
                .buttonStyle(.plain)
                .help("Spotlight circular dependency nodes")
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .background(.regularMaterial, in: Capsule())
        .overlay(Capsule().strokeBorder(p.border, lineWidth: 0.75))
    }

    private var zoomControls: some View {
        let p = theme.palette
        let w = Double(max(1, canvasSize.width))
        let h = Double(max(1, canvasSize.height))

        return HStack(spacing: 4) {
            Button {
                withAnimation(.easeOut(duration: 0.15)) {
                    viewport = viewport.zoomed(by: 0.8, aroundX: w * 0.5, aroundY: h * 0.5, bounds: layout.bounds, canvasWidth: w, canvasHeight: h)
                }
            } label: {
                Image(systemName: "minus")
                    .font(.system(size: 11, weight: .semibold))
                    .frame(width: 24, height: 24)
            }
            .buttonStyle(.plain)
            .help("Zoom out")

            Text("\(Int(round(viewport.scale * 100)))%")
                .font(.system(size: 11, weight: .medium, design: .monospaced))
                .foregroundStyle(p.secondaryText)
                .frame(minWidth: 40)

            Button {
                withAnimation(.easeOut(duration: 0.15)) {
                    viewport = viewport.zoomed(by: 1.25, aroundX: w * 0.5, aroundY: h * 0.5, bounds: layout.bounds, canvasWidth: w, canvasHeight: h)
                }
            } label: {
                Image(systemName: "plus")
                    .font(.system(size: 11, weight: .semibold))
                    .frame(width: 24, height: 24)
            }
            .buttonStyle(.plain)
            .help("Zoom in")

            Divider().frame(height: 14).overlay(p.border)

            Button {
                withAnimation(.easeOut(duration: 0.2)) {
                    viewport = CodeGraphViewport()
                }
            } label: {
                Text("Reset")
                    .vesperText(.small, theme)
                    .padding(.horizontal, 6)
                    .frame(height: 24)
            }
            .buttonStyle(.plain)
            .help("Reset zoom and pan (double-click canvas)")
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 3)
        .background(.regularMaterial, in: Capsule())
        .overlay(Capsule().strokeBorder(p.border, lineWidth: 0.75))
        .foregroundStyle(p.text)
    }

    private var emptyCanvasState: some View {
        let p = theme.palette
        return VStack(spacing: 10) {
            Image(systemName: "point.3.connected.trianglepath.dotted")
                .font(.system(size: 28))
                .foregroundStyle(p.tertiaryText)
            Text("No packages in view")
                .vesperText(.heading, theme)
                .foregroundStyle(p.text)
            Text("Clear the path prefix filter or select another repository to inspect its dependency map.")
                .vesperText(.small, theme)
                .foregroundStyle(p.secondaryText)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 340)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

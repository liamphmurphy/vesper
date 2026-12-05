import SwiftUI
import VesperCore

/// 100% native SwiftUI card renderer for Custom App `manifest.home_feed` cards
/// and ephemeral Persona MCP cards on `/home`. Never mounts a WKWebView.
struct HomeCardView: View {
    @Environment(\.vesperTheme) private var theme

    let card: HomeCard
    let onNavigate: (String) -> Void
    let onDismiss: ((String) -> Void)?

    @State private var isHovered = false
    @State private var selectedViewId: String?

    private var resolved: HomeLogic.ResolvedHomeCard {
        HomeLogic.resolveCard(card, selectedViewId: selectedViewId)
    }

    private var accentColor: Color {
        let p = theme.palette
        switch (resolved.accent ?? "").lowercased() {
        case "green": return theme.swiftUIColor("state-done", fallback: .green)
        case "blue": return Color(.sRGB, red: 0.31, green: 0.65, blue: 0.99, opacity: 1)
        case "amber", "orange": return theme.swiftUIColor("state-waiting", fallback: .orange)
        case "pink": return Color(.sRGB, red: 0.90, green: 0.48, blue: 0.71, opacity: 1)
        case "teal": return Color(.sRGB, red: 0.30, green: 0.79, blue: 0.75, opacity: 1)
        case "red": return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        default: return p.accent
        }
    }

    private var kickerText: String {
        let sourceTag: String
        if card.source == "custom_app" {
            sourceTag = "\(card.sourceLabel.uppercased()) · CUSTOM APP"
        } else if card.source == "persona" {
            if let exp = card.expiresAt, !HomeLogic.shortTime(exp).isEmpty {
                sourceTag = "\(card.sourceLabel.uppercased()) · EXPIRES \(HomeLogic.shortTime(exp))"
            } else {
                sourceTag = "\(card.sourceLabel.uppercased()) · PERSONA"
            }
        } else {
            sourceTag = card.sourceLabel.uppercased()
        }
        return sourceTag
    }

    var body: some View {
        let p = theme.palette
        let current = resolved
        let isAlert = current.kind == "alert"

        VStack(alignment: .leading, spacing: 8) {
            // Kicker header row
            HStack(spacing: 6) {
                if card.source == "custom_app" {
                    RoundedRectangle(cornerRadius: 2)
                        .fill(accentColor)
                        .frame(width: 8, height: 8)
                } else {
                    Circle()
                        .fill(accentColor)
                        .frame(width: 7, height: 7)
                }
                Text(kickerText)
                    .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                    .foregroundStyle(accentColor)
                    .lineLimit(1)

                Spacer(minLength: 6)

                if let href = current.href, !href.isEmpty {
                    Button {
                        onNavigate(href)
                    } label: {
                        Text("\(href) ↗")
                            .font(.system(size: 10, design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                    }
                    .buttonStyle(.plain)
                }
            }

            // Optional segmented sub-view toggle (e.g. Net Worth | Budget Health)
            if let views = card.views, views.count >= 2 {
                HStack(spacing: 2) {
                    ForEach(views) { option in
                        let active = current.activeViewId == option.id
                        Button {
                            withAnimation(.easeOut(duration: 0.14)) {
                                selectedViewId = option.id
                                UserDefaults.standard.set(option.id, forKey: HomeLogic.cardViewDefaultsKey(for: card.id))
                            }
                        } label: {
                            Text(option.label)
                                .font(.system(size: 10.5, weight: active ? .semibold : .medium))
                                .foregroundStyle(active ? p.text : p.secondaryText)
                                .padding(.horizontal, 9)
                                .padding(.vertical, 3.5)
                                .background(active ? p.selected : Color.clear, in: Capsule())
                                .overlay(
                                    Capsule().stroke(active ? accentColor.opacity(0.5) : Color.clear, lineWidth: 1)
                                )
                                .contentShape(Capsule())
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(2)
                .background(p.surface, in: Capsule())
                .overlay(Capsule().stroke(p.border, lineWidth: 1))
            }

            // Title + optional metric value
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(current.title)
                    .font(.system(size: 13.5, weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(2)
                if let metric = current.metricValue, !metric.isEmpty {
                    Spacer(minLength: 6)
                    Text(metric)
                        .font(.system(size: 14, weight: .bold, design: .monospaced))
                        .foregroundStyle(accentColor)
                }
            }

            if let subtitle = current.subtitle, !subtitle.isEmpty {
                Text(subtitle)
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(2)
            }

            // Native SwiftUI sparkline + delta (for metric cards)
            if current.sparkline.count >= 2 {
                HStack(alignment: .bottom, spacing: 10) {
                    HomeSparklineView(values: current.sparkline, color: accentColor)
                        .frame(height: 22)
                    if let delta = current.metricDelta, !delta.isEmpty {
                        Text(delta)
                            .font(.system(size: 10.5, weight: .semibold))
                            .foregroundStyle(accentColor)
                            .lineLimit(1)
                    }
                }
                .padding(.top, 2)
            } else if let delta = current.metricDelta, !delta.isEmpty {
                Text(delta)
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(accentColor)
            }

            // List / Checklist / Timeline items
            if !current.items.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    ForEach(Array(current.items.prefix(5).enumerated()), id: \.offset) { _, item in
                        itemRow(item, kind: current.kind, fallbackHref: current.href, p: p)
                    }
                }
                .padding(.top, 2)
            }

            // Actions + Dismiss row
            let actions = current.actions
            if !actions.isEmpty || (card.dismissible && onDismiss != nil) {
                HStack(spacing: 6) {
                    ForEach(Array(actions.prefix(3).enumerated()), id: \.offset) { idx, act in
                        Button(act.label) {
                            if let href = act.href, !href.isEmpty {
                                onNavigate(href)
                            } else if let href = current.href, !href.isEmpty {
                                onNavigate(href)
                            }
                        }
                        .buttonStyle(.plain)
                        .font(.system(size: 10.5, weight: idx == 0 ? .semibold : .medium))
                        .foregroundStyle(idx == 0 ? p.text : p.secondaryText)
                        .padding(.horizontal, 9)
                        .padding(.vertical, 4)
                        .background(
                            idx == 0 ? theme.swiftUIColor("surface-raised", fallback: p.hover) : p.surface,
                            in: RoundedRectangle(cornerRadius: 6)
                        )
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border, lineWidth: 1))
                    }
                    if card.dismissible, let onDismiss {
                        Button("Dismiss") {
                            onDismiss(card.id)
                        }
                        .buttonStyle(.plain)
                        .font(.system(size: 10.5, weight: .medium))
                        .foregroundStyle(p.tertiaryText)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border, lineWidth: 1))
                    }
                    Spacer(minLength: 0)
                }
                .padding(.top, 2)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            theme.swiftUIColor("surface-sunken", fallback: p.background),
            in: RoundedRectangle(cornerRadius: 10)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(
                    isHovered || isAlert ? accentColor.opacity(0.45) : p.border,
                    lineWidth: 1
                )
        )
        .contentShape(RoundedRectangle(cornerRadius: 10))
        .onHover { isHovered = $0 }
        .onTapGesture {
            if let href = current.href, !href.isEmpty {
                onNavigate(href)
            }
        }
        .onAppear {
            if selectedViewId == nil {
                selectedViewId = UserDefaults.standard.string(forKey: HomeLogic.cardViewDefaultsKey(for: card.id))
            }
        }
        .onChange(of: card.id) { _, nextId in
            selectedViewId = UserDefaults.standard.string(forKey: HomeLogic.cardViewDefaultsKey(for: nextId))
        }
        .animation(.easeOut(duration: 0.14), value: isHovered)
    }

    private func toneColor(_ tone: String?, fallback: Color) -> Color {
        switch (tone ?? "").lowercased() {
        case "danger", "red", "negative":
            return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        case "warning", "amber", "orange":
            return theme.swiftUIColor("state-waiting", fallback: .orange)
        case "positive", "done", "green":
            return theme.swiftUIColor("state-done", fallback: .green)
        default:
            return fallback
        }
    }

    @ViewBuilder
    private func itemRow(_ item: HomeCardItem, kind: String, fallbackHref: String?, p: NativePalette) -> some View {
        let isChecklist = kind == "checklist" || item.done != nil
        let isDone = item.done == true
        let dotColor = toneColor(item.tone, fallback: accentColor.opacity(0.85))
        let detailColor = toneColor(item.tone, fallback: p.tertiaryText)
        HStack(spacing: 7) {
            if isChecklist {
                Image(systemName: isDone ? "checkmark.circle.fill" : "circle")
                    .font(.system(size: 11))
                    .foregroundStyle(isDone ? theme.swiftUIColor("state-done", fallback: .green) : p.tertiaryText)
            } else {
                Circle()
                    .fill(dotColor)
                    .frame(width: 5, height: 5)
            }
            Text(item.label)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(isDone ? p.tertiaryText : p.text)
                .strikethrough(isDone)
                .lineLimit(1)
            Spacer(minLength: 6)
            if let detail = item.detail, !detail.isEmpty {
                Text(detail)
                    .font(.system(size: 10.5, design: .monospaced))
                    .foregroundStyle(detailColor)
                    .lineLimit(1)
            }
        }
        .contentShape(Rectangle())
        .onTapGesture {
            if let href = item.href, !href.isEmpty {
                onNavigate(href)
            } else if let href = fallbackHref, !href.isEmpty {
                onNavigate(href)
            }
        }
    }
}

/// Lightweight pure-SwiftUI sparkline path for metric Home cards.
private struct HomeSparklineView: View {
    let values: [Double]
    let color: Color

    var body: some View {
        GeometryReader { geo in
            let minVal = values.min() ?? 0
            let maxVal = values.max() ?? 1
            let span = max(maxVal - minVal, 0.0001)
            let w = geo.size.width
            let h = geo.size.height
            let step = values.count > 1 ? w / CGFloat(values.count - 1) : w

            Path { path in
                for (idx, v) in values.enumerated() {
                    let x = CGFloat(idx) * step
                    let norm = CGFloat((v - minVal) / span)
                    let y = h - 2 - norm * max(h - 4, 1)
                    if idx == 0 {
                        path.move(to: CGPoint(x: x, y: y))
                    } else {
                        path.addLine(to: CGPoint(x: x, y: y))
                    }
                }
            }
            .stroke(color, style: StrokeStyle(lineWidth: 2, lineCap: .round, lineJoin: .round))
        }
    }
}

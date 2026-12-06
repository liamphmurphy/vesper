import AppKit
import SwiftUI
import VesperCore

@MainActor
private final class ShortcutsPanel: NSPanel {
    override func cancelOperation(_ sender: Any?) {
        close()
    }
}

/// The `?` / `⌘/` keyboard shortcuts window rendered natively with SwiftUI over vibrancy.
@MainActor
final class ShortcutsWindowController {
    private let themeProvider: @MainActor () -> ThemeTokens
    private var panel: ShortcutsPanel?
    private var host: NSHostingController<ShortcutsWindowView>?

    init(themeProvider: @escaping @MainActor () -> ThemeTokens = { ThemeTokens(mode: .dark) }) {
        self.themeProvider = themeProvider
    }

    func show() {
        let theme = themeProvider()
        if panel == nil {
            let host = NSHostingController(rootView: ShortcutsWindowView(theme: theme))
            let panel = ShortcutsPanel(
                contentRect: NSRect(x: 0, y: 0, width: 640, height: 560),
                styleMask: [.titled, .closable, .resizable, .fullSizeContentView],
                backing: .buffered,
                defer: true
            )
            panel.title = "Keyboard Shortcuts"
            panel.titlebarAppearsTransparent = true
            panel.isFloatingPanel = false
            panel.hidesOnDeactivate = false
            panel.isReleasedWhenClosed = false
            panel.minSize = NSSize(width: 480, height: 380)
            panel.contentViewController = host
            panel.setFrameAutosaveName("VesperShortcuts")
            panel.center()
            self.host = host
            self.panel = panel
        } else {
            host?.rootView = ShortcutsWindowView(theme: theme)
        }
        panel?.appearance = NSAppearance(named: theme.mode == .dark ? .darkAqua : .aqua)
        NSApp.activate()
        panel?.makeKeyAndOrderFront(nil)
    }
}

private struct ShortcutsBackdrop: NSViewRepresentable {
    func makeNSView(context: Context) -> NSVisualEffectView {
        let view = NSVisualEffectView()
        view.material = .popover
        view.blendingMode = .behindWindow
        view.state = .active
        return view
    }

    func updateNSView(_ nsView: NSVisualEffectView, context: Context) {}
}

private struct ShortcutsWindowView: View {
    let theme: ThemeTokens
    @State private var query = ""

    private var filtered: [ShortcutSection] {
        KeyboardShortcutsCatalog.filter(query: query)
    }

    var body: some View {
        let p = theme.palette
        ZStack {
            ShortcutsBackdrop().ignoresSafeArea()
            VStack(spacing: 0) {
                HStack(spacing: 8) {
                    Image(systemName: "magnifyingglass")
                        .foregroundStyle(p.secondaryText)
                    TextField("Filter shortcuts…", text: $query)
                        .textFieldStyle(.plain)
                        .font(theme.scaledFont(size: 13))
                        .foregroundStyle(p.text)
                    if !query.isEmpty {
                        Button {
                            query = ""
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .foregroundStyle(p.secondaryText)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(p.surface.opacity(0.72), in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(p.border.opacity(0.6), lineWidth: 0.5))
                .padding(.horizontal, 16)
                .padding(.top, 8)
                .padding(.bottom, 12)

                Divider().overlay(p.border)

                if filtered.isEmpty {
                    VStack(spacing: 8) {
                        Image(systemName: "keyboard")
                            .font(.system(size: 32))
                            .foregroundStyle(p.tertiaryText)
                        Text("No matching shortcuts")
                            .vesperText(.heading, theme)
                            .foregroundStyle(p.text)
                        Text("Try another keyword or clear the filter.")
                            .vesperText(.body, theme)
                            .foregroundStyle(p.secondaryText)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 18) {
                            ForEach(filtered) { section in
                                VStack(alignment: .leading, spacing: 6) {
                                    Text(section.title.uppercased())
                                        .font(theme.scaledFont(size: 10.5, weight: .semibold))
                                        .tracking(0.6)
                                        .foregroundStyle(p.tertiaryText)
                                        .padding(.horizontal, 4)

                                    VStack(spacing: 0) {
                                        ForEach(Array(section.items.enumerated()), id: \.element.id) { index, item in
                                            HStack(spacing: 12) {
                                                Text(item.label)
                                                    .font(theme.scaledFont(size: 13))
                                                    .foregroundStyle(p.text)
                                                    .frame(maxWidth: .infinity, alignment: .leading)
                                                HStack(spacing: 4) {
                                                    ForEach(Array(item.keys.enumerated()), id: \.offset) { _, key in
                                                        KeyCapBadge(label: key, theme: theme)
                                                    }
                                                }
                                            }
                                            .padding(.horizontal, 12)
                                            .padding(.vertical, 7)

                                            if index < section.items.count - 1 {
                                                Divider().overlay(p.rowBorder).opacity(0.6)
                                            }
                                        }
                                    }
                                    .background(p.surface.opacity(0.65), in: RoundedRectangle(cornerRadius: 10))
                                    .overlay(
                                        RoundedRectangle(cornerRadius: 10)
                                            .strokeBorder(p.border.opacity(0.75), lineWidth: 0.5)
                                    )
                                }
                            }
                        }
                        .padding(16)
                    }
                }
            }
        }
        .environment(\.vesperTheme, theme)
    }
}

private struct KeyCapBadge: View {
    let label: String
    let theme: ThemeTokens

    var body: some View {
        let p = theme.palette
        Text(label)
            .font(theme.scaledFont(size: 11.5, weight: .medium, design: .rounded))
            .foregroundStyle(p.secondaryText)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(p.background.opacity(0.82), in: RoundedRectangle(cornerRadius: 5))
            .overlay(
                RoundedRectangle(cornerRadius: 5)
                    .strokeBorder(p.border.opacity(0.75), lineWidth: 0.5)
            )
    }
}

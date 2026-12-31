import AppKit
import VesperCore

/// The menu bar extra uses a template icon for stack and Background Tasks status, with an attention dot
/// when something needs you or the stack errors.
///
/// The status item keeps one menu for its whole life, refilled just before it opens. The monitors
/// re-render every few seconds; swapping in a new NSMenu while the old one was open released the
/// item being clicked (and its target), so the click did nothing and Quit Vesper needed a second try.
@MainActor
final class MenuBarController: NSObject, NSMenuDelegate {
    private var statusItem: NSStatusItem?
    private var attentionDot: AttentionDotView?
    private var icons: [String: NSImage] = [:]
    private let onAction: (TrayAction) -> Void
    private let menu = NSMenu()
    private var model: [TrayMenuItem] = []

    init(onAction: @escaping (TrayAction) -> Void) {
        self.onAction = onAction
        super.init()
        menu.delegate = self
    }

    var isActive: Bool { statusItem != nil }
    var statusItemForTesting: NSStatusItem? { statusItem }
    var showsAttentionDotForTesting: Bool { attentionDot?.isHidden == false }

    func ensure() {
        guard statusItem == nil else { return }
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        if let button = item.button {
            button.image = icon(.running)
            button.imagePosition = .imageOnly
            button.title = ""
            installAttentionDot(on: button)
        }
        item.menu = menu
        statusItem = item
    }

    func destroy() {
        if let statusItem { NSStatusBar.system.removeStatusItem(statusItem) }
        statusItem = nil
        attentionDot = nil
    }

    func render(_ input: TrayMenuInput, count: Int, showBadge: Bool, wisps: WispTray? = nil, wispShortcutError: String? = nil) {
        guard let statusItem, let button = statusItem.button else { return }
        let state = TrayModel.iconState(input.health.phase)
        button.image = (state == .running && wisps?.isEnabled == true ? wispIcon() : nil) ?? icon(state)
        button.imagePosition = .imageOnly
        button.title = ""
        button.attributedTitle = NSAttributedString(string: "")
        attentionDot?.isHidden = !TrayModel.showsAttentionDot(
            phase: input.health.phase, count: count, showBadge: showBadge)
        let tooltip = TrayModel.trayTooltip(input.health, count: count)
        button.toolTip = wisps.map { "\(tooltip) · \($0.statusLabel)" } ?? tooltip
        button.setAccessibilityLabel(button.toolTip)
        model = TrayModel.buildTrayMenu(input)
        guard let wisps else { return }
        // The shared tray puts status and Needs you in its first two sections.
        let separators = model.indices.filter { if case .separator = model[$0] { true } else { false } }
        let needsYouEnd = separators.dropFirst().first ?? model.endIndex
        model.insert(contentsOf: wisps.items(limit: input.maxPerSection, shortcutError: wispShortcutError), at: needsYouEnd)
    }

    /// Called just before the menu opens, never while it's open.
    func menuNeedsUpdate(_ menu: NSMenu) {
        MenuBuilder.populate(menu, model, onAction: onAction)
    }

    // MARK: Icons & attention dot

    private func installAttentionDot(on button: NSStatusBarButton) {
        let dot = AttentionDotView()
        dot.translatesAutoresizingMaskIntoConstraints = false
        dot.isHidden = true
        button.addSubview(dot)
        // Aligned with the 22x22 Dusk Prism icon's open top-right pocket at (17.6, 4.4).
        NSLayoutConstraint.activate([
            dot.widthAnchor.constraint(equalToConstant: 5.5),
            dot.heightAnchor.constraint(equalToConstant: 5.5),
            dot.centerXAnchor.constraint(equalTo: button.centerXAnchor, constant: 6.6),
            dot.centerYAnchor.constraint(equalTo: button.centerYAnchor, constant: -6.6),
        ])
        attentionDot = dot
    }

    private func icon(_ state: TrayModel.IconState) -> NSImage? {
        let name = switch state {
        case .running: "trayTemplate"
        case .starting: "trayStartingTemplate"
        case .error: "trayErrorTemplate"
        }
        if let cached = icons[name] { return cached }
        guard let image = Self.loadIcon(name) else { return nil }
        icons[name] = image
        return image
    }

    private func wispIcon() -> NSImage? {
        if let cached = icons["sparkles"] { return cached }
        let config = NSImage.SymbolConfiguration(pointSize: 15, weight: .medium)
        guard let image = NSImage(systemSymbolName: "sparkles", accessibilityDescription: "Background Tasks")?
            .withSymbolConfiguration(config) else { return nil }
        image.isTemplate = true
        icons["sparkles"] = image
        return image
    }

    /// <bundle>/Resources/tray, or <repo>/macos/Resources/tray when running unbundled.
    static func iconDirectory() -> URL? {
        var candidates: [URL] = []
        if let resources = Bundle.main.resourceURL { candidates.append(resources.appendingPathComponent("tray")) }
        var repo = URL(fileURLWithPath: #filePath)
        for _ in 0..<4 { repo.deleteLastPathComponent() } // VesperHost, Sources, macos, <repo>
        candidates.append(repo.appendingPathComponent("macos/Resources/tray"))
        return candidates.first { FileManager.default.fileExists(atPath: $0.appendingPathComponent("trayTemplate.png").path) }
    }

    /// `<name>.png` plus `<name>@2x.png` as one image; names ending in "Template" are tinted by macOS.
    static func loadIcon(_ name: String) -> NSImage? {
        guard let dir = iconDirectory() else { return nil }
        let image = NSImage()
        for file in ["\(name).png", "\(name)@2x.png"] {
            guard let data = try? Data(contentsOf: dir.appendingPathComponent(file)), let rep = NSBitmapImageRep(data: data) else { continue }
            if file.contains("@2x") {
                rep.size = NSSize(width: CGFloat(rep.pixelsWide) / 2, height: CGFloat(rep.pixelsHigh) / 2)
            } else if image.size == .zero {
                image.size = NSSize(width: rep.pixelsWide, height: rep.pixelsHigh)
            }
            image.addRepresentation(rep)
        }
        guard !image.representations.isEmpty else { return nil }
        if let first = image.representations.first, first.size != .zero { image.size = first.size }
        image.isTemplate = name.hasSuffix("Template")
        return image
    }
}

/// Non-interactive red dot overlaid on the top-right corner of the menu bar icon so the icon
/// itself remains a true macOS template image across light, dark, and translucent menu bars.
private final class AttentionDotView: NSView {
    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func draw(_ dirtyRect: NSRect) {
        NSColor.systemRed.setFill()
        NSBezierPath(ovalIn: bounds).fill()
    }
}

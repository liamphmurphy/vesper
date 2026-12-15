import AppKit
import CoreGraphics
import Virtualization
import VesperCore

/// `VZVirtualMachineView` with cursor capture (pointer lock) and a release
/// shortcut.
///
/// Uncaptured, the guest pointer simply follows the Mac cursor while it's over
/// the console (the guest has an absolute USB pointer), and typed keys go to
/// the guest while the console is focused.
///
/// Captured, the Mac cursor is hidden and frozen in place
/// (`CGAssociateMouseAndMouseCursorPosition(false)`), so it can't drift out of
/// the window, hit hot corners or summon the Dock. Mouse deltas move a virtual
/// cursor clamped to the console, and every mouse event is re-addressed to it
/// before VZ sees it. Guests on virtio-gpu don't get their own cursor drawn,
/// so an arrow overlay marks the virtual cursor while captured. System shortcuts (⌘Tab, ⌘Space, Mission Control) go to
/// the guest when the VM asks for that. The release shortcut, the window
/// losing focus, or the VM stopping hands everything back to macOS.
///
/// A modifier-only release shortcut (default ⌃⌥) fires when the modifiers are
/// *let go* with no other key pressed in between, so guest chords that use
/// the same modifiers (⌃⌥T, ⌃⌥Del) still reach the guest.
@MainActor
final class CapturingVirtualMachineView: VZVirtualMachineView {
    var releaseShortcut = IvReleaseShortcut(control: true, option: true, command: false, shift: false, keyCode: nil, keyLabel: nil)
    var captureOnClick = true
    var capturesSystemKeysWhenCaptured = true
    var onCaptureChange: ((Bool) -> Void)?
    /// Called (undebounced) when the console's size or backing scale changes.
    var onGeometryChange: (() -> Void)?

    private(set) var isCaptured = false
    /// Virtual cursor in view coordinates while captured.
    private var virtualPoint: NSPoint = .zero
    private var cursorHidden = false
    /// Arrow drawn at the virtual cursor while captured.
    private lazy var cursorOverlay = CursorOverlayView()
    /// Modifier-only shortcut: the exact modifiers are down and no key has
    /// been pressed since.
    private var releaseArmed = false
    private var observers: [NSObjectProtocol] = []

    private static let shortcutMask: NSEvent.ModifierFlags = [.control, .option, .command, .shift]

    override var acceptsFirstResponder: Bool { true }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        observers.forEach { NotificationCenter.default.removeObserver($0) }
        observers = []
        guard let window else {
            release()
            return
        }
        window.acceptsMouseMovedEvents = true
        let center = NotificationCenter.default
        for name in [NSWindow.didResignKeyNotification, NSWindow.willCloseNotification] {
            observers.append(center.addObserver(forName: name, object: window, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.release() }
            })
        }
        observers.append(center.addObserver(forName: NSApplication.didResignActiveNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.release() }
        })
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        if isCaptured {
            virtualPoint = clamped(virtualPoint)
            placeCursorOverlay()
        }
        onGeometryChange?()
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        onGeometryChange?()
    }

    // MARK: - Capture

    /// Captures the cursor and keyboard, starting the virtual cursor at the
    /// Mac cursor's position (or the centre when it's outside the console).
    func capture() {
        guard !isCaptured, let window, virtualMachine != nil else { return }
        window.makeFirstResponder(self)
        let mouse = convert(window.mouseLocationOutsideOfEventStream, from: nil)
        virtualPoint = bounds.contains(mouse) ? mouse : NSPoint(x: bounds.midX, y: bounds.midY)
        warpHostCursor(to: virtualPoint)
        CGAssociateMouseAndMouseCursorPosition(0)
        if !cursorHidden {
            NSCursor.hide()
            cursorHidden = true
        }
        showCursorOverlay()
        capturesSystemKeys = capturesSystemKeysWhenCaptured
        releaseArmed = false
        isCaptured = true
        onCaptureChange?(true)
    }

    /// Returns the cursor and system keys to macOS, leaving the Mac cursor
    /// where the guest's pointer was.
    func release() {
        guard isCaptured else { return }
        isCaptured = false
        releaseArmed = false
        capturesSystemKeys = false
        CGAssociateMouseAndMouseCursorPosition(1)
        if window != nil { warpHostCursor(to: virtualPoint) }
        cursorOverlay.removeFromSuperview()
        if cursorHidden {
            NSCursor.unhide()
            cursorHidden = false
        }
        onCaptureChange?(false)
    }

    // MARK: - Mouse

    override func mouseDown(with event: NSEvent) {
        if !isCaptured, captureOnClick, virtualMachine != nil {
            capture()
        }
        super.mouseDown(with: relocated(event))
    }

    override func mouseUp(with event: NSEvent) { super.mouseUp(with: relocated(event)) }
    override func rightMouseDown(with event: NSEvent) { super.rightMouseDown(with: relocated(event)) }
    override func rightMouseUp(with event: NSEvent) { super.rightMouseUp(with: relocated(event)) }
    override func otherMouseDown(with event: NSEvent) { super.otherMouseDown(with: relocated(event)) }
    override func otherMouseUp(with event: NSEvent) { super.otherMouseUp(with: relocated(event)) }
    // Scrolls pass through as they are: `mouseEvent(with:)` can't make one.

    override func mouseMoved(with event: NSEvent) { super.mouseMoved(with: moved(event)) }
    override func mouseDragged(with event: NSEvent) { super.mouseDragged(with: moved(event)) }
    override func rightMouseDragged(with event: NSEvent) { super.rightMouseDragged(with: moved(event)) }
    override func otherMouseDragged(with event: NSEvent) { super.otherMouseDragged(with: moved(event)) }

    override func mouseExited(with event: NSEvent) {
        // The frozen Mac cursor never leaves while captured; ignore spurious
        // exits from tracking-area rebuilds.
        if isCaptured { return }
        super.mouseExited(with: event)
    }

    /// Advances the virtual cursor by the event's delta, then re-addresses it.
    private func moved(_ event: NSEvent) -> NSEvent {
        guard isCaptured else { return event }
        let dy = isFlipped ? event.deltaY : -event.deltaY
        virtualPoint = clamped(NSPoint(x: virtualPoint.x + event.deltaX, y: virtualPoint.y + dy))
        placeCursorOverlay()
        return relocated(event)
    }

    /// The same event, located at the virtual cursor.
    ///
    /// Built with `mouseEvent(with:…windowNumber:)` so it belongs to this
    /// window and its `locationInWindow` is in window coordinates, which is
    /// what VZ maps onto the guest's absolute pointer. (An event rebuilt with
    /// `NSEvent(cgEvent:)` has no window, and the guest pointer ended up
    /// pinned to its top-left corner.) The guest pointer is absolute, so the
    /// deltas the rebuilt event drops aren't needed.
    private func relocated(_ event: NSEvent) -> NSEvent {
        guard isCaptured, let window else { return event }
        let clickCount: Int
        let pressure: Float
        switch event.type {
        case .leftMouseDown, .leftMouseUp, .rightMouseDown, .rightMouseUp, .otherMouseDown, .otherMouseUp:
            clickCount = event.clickCount
            pressure = event.pressure
        case .leftMouseDragged, .rightMouseDragged, .otherMouseDragged:
            clickCount = 0
            pressure = 1
        case .mouseMoved:
            clickCount = 0
            pressure = 0
        default:
            return event
        }
        return NSEvent.mouseEvent(
            with: event.type,
            location: convert(virtualPoint, to: nil),
            modifierFlags: event.modifierFlags,
            timestamp: event.timestamp,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: event.eventNumber,
            clickCount: clickCount,
            pressure: pressure
        ) ?? event
    }

    // MARK: - Cursor overlay

    private func showCursorOverlay() {
        if cursorOverlay.superview !== self { addSubview(cursorOverlay) }
        placeCursorOverlay()
    }

    /// Puts the arrow's hot spot on the virtual cursor.
    private func placeCursorOverlay() {
        guard cursorOverlay.superview === self else { return }
        let size = cursorOverlay.image?.size ?? .zero
        let hot = NSCursor.arrow.hotSpot // From the image's top-left corner.
        let y = isFlipped ? virtualPoint.y - hot.y : virtualPoint.y - (size.height - hot.y)
        cursorOverlay.frame = NSRect(origin: NSPoint(x: virtualPoint.x - hot.x, y: y), size: size)
    }

    private func clamped(_ p: NSPoint) -> NSPoint {
        let maxX = max(bounds.minX, bounds.maxX - 1)
        let maxY = max(bounds.minY, bounds.maxY - 1)
        return NSPoint(x: min(max(p.x, bounds.minX), maxX), y: min(max(p.y, bounds.minY), maxY))
    }

    private func warpHostCursor(to point: NSPoint) {
        guard let window else { return }
        let screen = window.convertPoint(toScreen: convert(point, to: nil))
        CGWarpMouseCursorPosition(Self.cgGlobalPoint(fromScreen: screen))
    }

    /// AppKit screen coordinates (origin bottom-left of the primary display)
    /// to Quartz global coordinates (origin top-left).
    private static func cgGlobalPoint(fromScreen p: NSPoint) -> CGPoint {
        let primaryHeight = NSScreen.screens.first?.frame.height ?? 0
        return CGPoint(x: p.x, y: primaryHeight - p.y)
    }

    // MARK: - Keyboard

    private var shortcutModifiers: NSEvent.ModifierFlags {
        var m: NSEvent.ModifierFlags = []
        if releaseShortcut.control { m.insert(.control) }
        if releaseShortcut.option { m.insert(.option) }
        if releaseShortcut.command { m.insert(.command) }
        if releaseShortcut.shift { m.insert(.shift) }
        return m
    }

    override func flagsChanged(with event: NSEvent) {
        super.flagsChanged(with: event)
        guard isCaptured, releaseShortcut.keyCode == nil else { return }
        let mods = event.modifierFlags.intersection(Self.shortcutMask)
        let wanted = shortcutModifiers
        if mods == wanted {
            releaseArmed = true
        } else if releaseArmed, mods.isSubset(of: wanted) {
            // Letting go of the chord with nothing typed in between.
            releaseArmed = false
            release()
        } else {
            releaseArmed = false
        }
    }

    override func keyDown(with event: NSEvent) {
        if isCaptured, matchesKeyShortcut(event) {
            release()
            return
        }
        releaseArmed = false
        super.keyDown(with: event)
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if isCaptured, event.type == .keyDown, matchesKeyShortcut(event) {
            release()
            return true
        }
        return super.performKeyEquivalent(with: event)
    }

    private func matchesKeyShortcut(_ event: NSEvent) -> Bool {
        guard let code = releaseShortcut.keyCode else { return false }
        return event.keyCode == code && event.modifierFlags.intersection(Self.shortcutMask) == shortcutModifiers
    }
}

/// The arrow drawn at the virtual cursor. Transparent to the mouse, so clicks
/// still reach the console underneath.
private final class CursorOverlayView: NSImageView {
    init() {
        super.init(frame: .zero)
        image = NSCursor.arrow.image
        imageScaling = .scaleNone
        wantsLayer = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

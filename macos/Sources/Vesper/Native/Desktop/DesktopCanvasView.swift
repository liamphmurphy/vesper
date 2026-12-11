import AppKit
import Metal
import MetalKit
import SwiftUI
import VesperCore

/// Native Apple Metal (`MTKView`) viewport rendering BGRA8888 dirty-rectangle
/// tiles from `DesktopConnection.decoder` and forwarding macOS pointer, scroll,
/// keyboard, Retina resize, and clipboard events back to the guest.
struct DesktopCanvasView: NSViewRepresentable {
    let connection: DesktopConnection
    let interactive: Bool
    var autoTakeOverOnInput: Bool = false
    let onTakeOver: (() -> Void)?

    func makeNSView(context: Context) -> DesktopMetalNSView {
        let view = DesktopMetalNSView(connection: connection)
        view.interactive = interactive
        view.autoTakeOverOnInput = autoTakeOverOnInput
        view.onTakeOver = onTakeOver
        return view
    }

    func updateNSView(_ nsView: DesktopMetalNSView, context: Context) {
        nsView.interactive = interactive
        nsView.autoTakeOverOnInput = autoTakeOverOnInput
        nsView.onTakeOver = onTakeOver
        nsView.attach(connection: connection)
    }

    static func dismantleNSView(_ nsView: DesktopMetalNSView, coordinator: ()) {
        nsView.detach()
    }
}

private let desktopQuadShaderSource = """
#include <metal_stdlib>
using namespace metal;

struct VertexOut {
    float4 position [[position]];
    float2 uv;
};

vertex VertexOut desktop_vertex(uint vid [[vertex_id]]) {
    const float2 pos[4] = {
        float2(-1.0, -1.0),
        float2( 1.0, -1.0),
        float2(-1.0,  1.0),
        float2( 1.0,  1.0)
    };
    const float2 uv[4] = {
        float2(0.0, 1.0),
        float2(1.0, 1.0),
        float2(0.0, 0.0),
        float2(1.0, 0.0)
    };
    VertexOut out;
    out.position = float4(pos[vid], 0.0, 1.0);
    out.uv = uv[vid];
    return out;
}

fragment float4 desktop_fragment(VertexOut in [[stage_in]],
                                 texture2d<float> tex [[texture(0)]]) {
    constexpr sampler s(mag_filter::linear, min_filter::linear);
    float4 c = tex.sample(s, in.uv);
    return float4(c.rgb, 1.0);
}
"""

/// `MTKView` subclass owning the Metal pipeline, backing `MTLTexture`, dirty-rect
/// upload path, and native AppKit keyboard/pointer/resize forwarding.
@MainActor
final class DesktopMetalNSView: MTKView, MTKViewDelegate {
    var interactive = true {
        didSet {
            if oldValue != interactive {
                window?.invalidateCursorRects(for: self)
            }
        }
    }
    var autoTakeOverOnInput = false
    var onTakeOver: (() -> Void)?

    /// Transparent 1x1 cursor used inside the active VM canvas so only the guest's
    /// Wayland cursor is shown (avoiding double cursors while AppKit automatically
    /// restores the macOS arrow the instant the pointer leaves the canvas).
    private static let hiddenCursor: NSCursor = {
        let img = NSImage(size: NSSize(width: 1, height: 1))
        return NSCursor(image: img, hotSpot: .zero)
    }()

    private weak var connection: DesktopConnection?
    private var frameObserverId: UUID?
    private var stateObserverId: UUID?
    private var commandQueue: MTLCommandQueue?
    private var pipelineState: MTLRenderPipelineState?
    private var backingTexture: MTLTexture?
    private var trackingArea: NSTrackingArea?
    private var resizeDebounce: Task<Void, Never>?
    private var lastSentPixelSize: (Int, Int, Int) = (0, 0, 0)
    private var lastSentPointer: (Int, Int) = (-1, -1)

    init(connection: DesktopConnection) {
        let dev = MTLCreateSystemDefaultDevice()
        super.init(frame: .zero, device: dev)
        colorPixelFormat = .bgra8Unorm
        clearColor = MTLClearColor(red: 0.08, green: 0.09, blue: 0.11, alpha: 1.0)
        // Event-driven rendering: zero GPU/CPU wakeups while the guest screen is static.
        isPaused = true
        enableSetNeedsDisplay = true
        delegate = self
        setupMetalPipeline()
        attach(connection: connection)
    }

    @available(*, unavailable)
    required init(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    override var acceptsFirstResponder: Bool { true }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        window?.acceptsMouseMovedEvents = true
        window?.invalidateCursorRects(for: self)
        scheduleResizeSync()
    }

    override func resetCursorRects() {
        discardCursorRects()
        let shouldHideHostCursor = interactive && connection?.state == .connected
        addCursorRect(bounds, cursor: shouldHideHostCursor ? Self.hiddenCursor : .arrow)
    }

    override func cursorUpdate(with event: NSEvent) {
        if interactive && connection?.state == .connected {
            Self.hiddenCursor.set()
        } else {
            NSCursor.arrow.set()
        }
    }

    func attach(connection: DesktopConnection) {
        if self.connection === connection { return }
        if let prevId = frameObserverId {
            self.connection?.removeFrameObserver(prevId)
            frameObserverId = nil
        }
        if let prevStateId = stateObserverId {
            self.connection?.removeStateObserver(prevStateId)
            stateObserverId = nil
        }
        self.connection = connection
        lastSentPixelSize = (0, 0, 0)
        lastSentPointer = (-1, -1)
        frameObserverId = connection.addFrameObserver { [weak self] dirtyRects, resized in
            self?.uploadTiles(dirtyRects, resized: resized)
        }
        stateObserverId = connection.addStateObserver { [weak self] newState in
            guard let self else { return }
            self.window?.invalidateCursorRects(for: self)
            if newState == .connected {
                self.lastSentPixelSize = (0, 0, 0)
                self.scheduleResizeSync()
            }
        }
        window?.invalidateCursorRects(for: self)
        uploadFullFramebuffer()
        if connection.state == .connected {
            scheduleResizeSync()
        }
    }

    func detach() {
        resizeDebounce?.cancel()
        resizeDebounce = nil
        if let prevId = frameObserverId {
            connection?.removeFrameObserver(prevId)
            frameObserverId = nil
        }
        if let prevStateId = stateObserverId {
            connection?.removeStateObserver(prevStateId)
            stateObserverId = nil
        }
        connection = nil
        window?.invalidateCursorRects(for: self)
    }

    private func setupMetalPipeline() {
        guard let device else { return }
        commandQueue = device.makeCommandQueue()
        guard let library = try? device.makeLibrary(source: desktopQuadShaderSource, options: nil),
              let vf = library.makeFunction(name: "desktop_vertex"),
              let ff = library.makeFunction(name: "desktop_fragment") else { return }
        let desc = MTLRenderPipelineDescriptor()
        desc.vertexFunction = vf
        desc.fragmentFunction = ff
        desc.colorAttachments[0].pixelFormat = colorPixelFormat
        pipelineState = try? device.makeRenderPipelineState(descriptor: desc)
    }

    private func ensureTexture(width: Int, height: Int) -> MTLTexture? {
        guard width > 0, height > 0, let device else { return nil }
        if let existing = backingTexture, existing.width == width, existing.height == height {
            return existing
        }
        let desc = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm,
            width: width,
            height: height,
            mipmapped: false
        )
        desc.usage = [.shaderRead]
        desc.storageMode = .shared
        backingTexture = device.makeTexture(descriptor: desc)
        return backingTexture
    }

    private func uploadFullFramebuffer() {
        guard let connection else { return }
        let w = Int(connection.decoder.framebufferWidth())
        let h = Int(connection.decoder.framebufferHeight())
        guard w > 0, h > 0 else { return }
        uploadTiles([DtTileRect(x: 0, y: 0, width: UInt32(w), height: UInt32(h))], resized: true)
    }

    private func uploadTiles(_ dirtyRects: [DtTileRect], resized: Bool) {
        guard let connection else { return }
        let fbW = Int(connection.decoder.framebufferWidth())
        let fbH = Int(connection.decoder.framebufferHeight())
        guard let tex = ensureTexture(width: fbW, height: fbH) else { return }

        let rectsToUpload: [DtTileRect] = resized
            ? [DtTileRect(x: 0, y: 0, width: UInt32(fbW), height: UInt32(fbH))]
            : dirtyRects

        for r in rectsToUpload {
            let bytes = connection.decoder.copyRegionBgra(
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height
            )
            let rowBytes = Int(r.width) * 4
            guard bytes.count >= rowBytes * Int(r.height), rowBytes > 0, r.height > 0 else { continue }
            let region = MTLRegionMake2D(Int(r.x), Int(r.y), Int(r.width), Int(r.height))
            bytes.withUnsafeBytes { ptr in
                guard let base = ptr.baseAddress else { return }
                tex.replace(region: region, mipmapLevel: 0, withBytes: base, bytesPerRow: rowBytes)
            }
        }
        needsDisplay = true
    }

    // MARK: - MTKViewDelegate

    func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
        scheduleResizeSync()
    }

    func draw(in view: MTKView) {
        guard let drawable = currentDrawable,
              let pass = currentRenderPassDescriptor,
              let queue = commandQueue,
              let pipeline = pipelineState,
              let cmd = queue.makeCommandBuffer(),
              let enc = cmd.makeRenderCommandEncoder(descriptor: pass) else { return }
        if let tex = backingTexture {
            enc.setRenderPipelineState(pipeline)
            enc.setFragmentTexture(tex, index: 0)
            enc.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
        }
        enc.endEncoding()
        cmd.present(drawable)
        cmd.commit()
    }

    // MARK: - Resize & Tracking

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingArea { removeTrackingArea(trackingArea) }
        let area = NSTrackingArea(
            rect: bounds,
            options: [
                .activeInActiveApp,
                .mouseMoved,
                .mouseEnteredAndExited,
                .cursorUpdate,
                .inVisibleRect,
            ],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingArea = area
        window?.invalidateCursorRects(for: self)
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        scheduleResizeSync()
    }

    private func scheduleResizeSync() {
        guard bounds.width > 0, bounds.height > 0 else { return }
        let backingScale = window?.backingScaleFactor ?? 2.0
        // Software pixman compositing + BGRA streaming is 4x lighter at 1x when
        // 2x Retina would exceed 1920x1200 physical pixels; keep crisp integer
        // 2x Retina for compact panes and 1x logical pixels for large windows.
        let useRetina = backingScale >= 1.5
            && (bounds.width * 2.0) <= 1920.0
            && (bounds.height * 2.0) <= 1200.0
        let effectiveScale: CGFloat = useRetina ? 2.0 : 1.0
        let pixelW = max(320, min(2560, Int((bounds.width * effectiveScale).rounded())))
        let pixelH = max(240, min(1600, Int((bounds.height * effectiveScale).rounded())))
        let scaleX100 = Int((effectiveScale * 100.0).rounded())
        guard (pixelW, pixelH, scaleX100) != lastSentPixelSize else { return }

        resizeDebounce?.cancel()
        resizeDebounce = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(90))
            guard !Task.isCancelled, let self, let connection = self.connection,
                  connection.state == .connected else { return }
            self.lastSentPixelSize = (pixelW, pixelH, scaleX100)
            connection.sendResize(width: pixelW, height: pixelH, scaleX100: scaleX100)
        }
    }

    // MARK: - Input Forwarding

    private func sendPointerLocation(for event: NSEvent, force: Bool = false) {
        guard interactive, let connection, bounds.width > 0, bounds.height > 0 else { return }
        let pt = convert(event.locationInWindow, from: nil)
        let normX = max(0, min(bounds.width, pt.x))
        // AppKit origin is bottom-left; Wayland origin is top-left.
        let normY = max(0, min(bounds.height, bounds.height - pt.y))
        let scaledX = Int((normX * 1000).rounded())
        let scaledY = Int((normY * 1000).rounded())
        if !force && (scaledX, scaledY) == lastSentPointer {
            return
        }
        lastSentPointer = (scaledX, scaledY)
        connection.sendPointerMove(
            x: scaledX,
            y: scaledY,
            extentW: Int((bounds.width * 1000).rounded()),
            extentH: Int((bounds.height * 1000).rounded())
        )
    }

    private func handleMouseClick(evdevButton: UInt32, pressed: Bool, event: NSEvent) {
        if pressed {
            window?.makeFirstResponder(self)
            connection?.syncHostClipboardIfChanged()
            if !interactive {
                onTakeOver?()
                return
            }
            if autoTakeOverOnInput {
                onTakeOver?()
            }
        }
        guard interactive else { return }
        sendPointerLocation(for: event, force: true)
        connection?.sendPointerButton(evdevButton: evdevButton, pressed: pressed)
    }

    override func mouseEntered(with event: NSEvent) {
        if interactive && connection?.state == .connected {
            Self.hiddenCursor.set()
            sendPointerLocation(for: event, force: true)
        }
    }

    override func mouseExited(with event: NSEvent) {
        NSCursor.arrow.set()
    }

    override func mouseMoved(with event: NSEvent) { sendPointerLocation(for: event) }
    override func mouseDragged(with event: NSEvent) { sendPointerLocation(for: event) }
    override func rightMouseDragged(with event: NSEvent) { sendPointerLocation(for: event) }
    override func otherMouseDragged(with event: NSEvent) { sendPointerLocation(for: event) }

    override func mouseDown(with event: NSEvent) { handleMouseClick(evdevButton: 0x110, pressed: true, event: event) }
    override func mouseUp(with event: NSEvent) { handleMouseClick(evdevButton: 0x110, pressed: false, event: event) }
    override func rightMouseDown(with event: NSEvent) { handleMouseClick(evdevButton: 0x111, pressed: true, event: event) }
    override func rightMouseUp(with event: NSEvent) { handleMouseClick(evdevButton: 0x111, pressed: false, event: event) }
    override func otherMouseDown(with event: NSEvent) { handleMouseClick(evdevButton: 0x112, pressed: true, event: event) }
    override func otherMouseUp(with event: NSEvent) { handleMouseClick(evdevButton: 0x112, pressed: false, event: event) }

    override func scrollWheel(with event: NSEvent) {
        guard interactive, let connection else { return }
        let dy = event.hasPreciseScrollingDeltas ? event.scrollingDeltaY * 4.0 : event.scrollingDeltaY * 120.0
        let dx = event.hasPreciseScrollingDeltas ? event.scrollingDeltaX * 4.0 : event.scrollingDeltaX * 120.0
        if abs(dy) >= 1 {
            connection.sendPointerScroll(vertical: true, delta120: Int32((-dy).rounded()))
        }
        if abs(dx) >= 1 {
            connection.sendPointerScroll(vertical: false, delta120: Int32((-dx).rounded()))
        }
    }

    override func keyDown(with event: NSEvent) {
        guard interactive else {
            onTakeOver?()
            return
        }
        if autoTakeOverOnInput {
            onTakeOver?()
        }
        connection?.syncHostClipboardIfChanged()
        connection?.sendKey(macosKeyCode: event.keyCode, pressed: true)
    }

    override func keyUp(with event: NSEvent) {
        guard interactive else { return }
        connection?.sendKey(macosKeyCode: event.keyCode, pressed: false)
    }

    override func flagsChanged(with event: NSEvent) {
        guard interactive else { return }
        let f = event.modifierFlags
        connection?.sendModifiers(
            shift: f.contains(.shift),
            capsLock: f.contains(.capsLock),
            control: f.contains(.control),
            option: f.contains(.option),
            command: f.contains(.command)
        )
    }
}

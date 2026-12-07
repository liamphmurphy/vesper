import CoreGraphics
import Foundation
import VesperClient

// MARK: - Canvas Scroll Wheel Logic (Cmd/Ctrl+Scroll Zoom & Trackpad Pan)

/// Normalized scroll-wheel event data extracted from `NSEvent` in local top-left canvas coordinates.
public struct CanvasScrollInput: Sendable, Equatable {
    public var deltaX: Double
    public var deltaY: Double
    public var hasPreciseDeltas: Bool
    public var isMomentum: Bool
    public var command: Bool
    public var control: Bool
    public var shift: Bool
    public var locationX: Double
    public var locationY: Double

    public init(
        deltaX: Double,
        deltaY: Double,
        hasPreciseDeltas: Bool,
        isMomentum: Bool = false,
        command: Bool = false,
        control: Bool = false,
        shift: Bool = false,
        locationX: Double = 0,
        locationY: Double = 0
    ) {
        self.deltaX = deltaX
        self.deltaY = deltaY
        self.hasPreciseDeltas = hasPreciseDeltas
        self.isMomentum = isMomentum
        self.command = command
        self.control = control
        self.shift = shift
        self.locationX = locationX
        self.locationY = locationY
    }
}

/// Interpreted canvas viewport action from a scroll-wheel event.
public enum CanvasScrollAction: Sendable, Equatable {
    case zoom(factor: Double, anchorX: Double, anchorY: Double)
    case pan(dx: Double, dy: Double)
    case ignore
}

public enum CanvasScrollLogic: Sendable {
    /// Exponential zoom gain per point of scroll delta (matches smooth Figma/Vesper feel).
    public static let defaultZoomSensitivity: Double = 0.0035
    /// Line-to-point multiplier for non-precise (notched) scroll wheels.
    public static let lineScrollScale: Double = 16.0
    /// Per-event exponent clamp so a rogue scroll spike cannot jump zoom wildly.
    public static let maxExponentMagnitude: Double = 0.5

    private struct InterpretRequest: Encodable {
        let deltaX: Double
        let deltaY: Double
        let hasPreciseDeltas: Bool
        let isMomentum: Bool
        let command: Bool
        let control: Bool
        let shift: Bool
        let locationX: Double
        let locationY: Double
        let zoomSensitivity: Double
    }

    private struct InterpretResponse: Decodable {
        let kind: String
        let factor: Double?
        let anchorX: Double?
        let anchorY: Double?
        let dx: Double?
        let dy: Double?
    }

    /// Interprets an AppKit scroll-wheel event into either a pointer-anchored zoom (when Command
    /// or Control is held) or a screen-space pan (otherwise).
    public static func interpret(
        _ input: CanvasScrollInput,
        zoomSensitivity: Double = defaultZoomSensitivity
    ) -> CanvasScrollAction {
        let req = InterpretRequest(
            deltaX: input.deltaX,
            deltaY: input.deltaY,
            hasPreciseDeltas: input.hasPreciseDeltas,
            isMomentum: input.isMomentum,
            command: input.command,
            control: input.control,
            shift: input.shift,
            locationX: input.locationX,
            locationY: input.locationY,
            zoomSensitivity: zoomSensitivity
        )
        let json = knPanelsCall(op: "canvas.interpret_scroll", inputJson: RustBridge.encode(req))
        guard let res = RustBridge.decode(InterpretResponse.self, from: json) else {
            return .ignore
        }
        switch res.kind {
        case "zoom":
            return .zoom(factor: res.factor ?? 1, anchorX: res.anchorX ?? 0, anchorY: res.anchorY ?? 0)
        case "pan":
            return .pan(dx: res.dx ?? 0, dy: res.dy ?? 0)
        default:
            return .ignore
        }
    }
}

// MARK: - Canvas Backdrop Theme Resolution

public enum CanvasBackdropColor: Sendable, Equatable {
    case explicitHex(String)
    case themeSurfaceSunken
}

public enum CanvasBackdropLogic: Sendable {
    private struct BackdropReq: Encodable { let pageBackgroundHex: String? }
    private struct BackdropRes: Decodable { let kind: String; let hex: String? }
    private struct HexReq: Encodable { let hex: String }
    private struct BoolRes: Decodable { let result: Bool }

    /// Resolves the infinite canvas backdrop color. When a design page does not declare an explicit
    /// `background`, falls back to Vesper's current theme (`surface-sunken`) rather than the
    /// document's content token `mode`, so canvases stay dark on dark themes.
    public static func resolveDesignBackdrop(pageBackgroundHex: String?) -> CanvasBackdropColor {
        let json = knPanelsCall(
            op: "canvas.resolve_design_backdrop",
            inputJson: RustBridge.encode(BackdropReq(pageBackgroundHex: pageBackgroundHex))
        )
        if let res = RustBridge.decode(BackdropRes.self, from: json),
           res.kind == "explicitHex",
           let hex = res.hex {
            return .explicitHex(hex)
        }
        return .themeSurfaceSunken
    }

    /// Returns true when an RGB/RRGGBB/RRGGBBAA hex color has perceived luminance below 0.5.
    public static func isHexDark(_ hex: String) -> Bool {
        let json = knPanelsCall(op: "canvas.is_hex_dark", inputJson: RustBridge.encode(HexReq(hex: hex)))
        return RustBridge.decode(BoolRes.self, from: json)?.result ?? false
    }
}

// MARK: - Design Infinite Canvas Camera

public struct DesignCamera: Sendable, Equatable {
    public static let minZoom: Double = 0.02
    public static let maxZoom: Double = 8.0

    public var x: Double // world x at top-left of viewport
    public var y: Double // world y at top-left of viewport
    public var z: Double // zoom scale (0.02 ... 8.0)

    public static let initial = DesignCamera(x: -80, y: -80, z: 1)

    public init(x: Double, y: Double, z: Double) {
        self.x = x
        self.y = y
        self.z = z
    }

    private struct CamDTO: Codable { let x: Double; let y: Double; let z: Double }
    private struct PtDTO: Codable { let x: Double; let y: Double }
    private struct CamPtReq: Encodable { let camera: CamDTO; let point: PtDTO }
    private struct CamZoomReq: Encodable { let camera: CamDTO; let factor: Double; let anchor: PtDTO }
    private struct CamPanReq: Encodable { let camera: CamDTO; let dx: Double; let dy: Double }
    private struct CamFitReq: Encodable {
        let boxX: Double; let boxY: Double; let boxW: Double; let boxH: Double
        let viewportW: Double; let viewportH: Double; let pad: Double
    }

    private var dto: CamDTO { CamDTO(x: x, y: y, z: z) }

    public func worldToScreen(_ pt: CGPoint) -> CGPoint {
        let json = knPanelsCall(
            op: "canvas.camera_world_to_screen",
            inputJson: RustBridge.encode(CamPtReq(camera: dto, point: PtDTO(x: pt.x, y: pt.y)))
        )
        guard let res = RustBridge.decode(PtDTO.self, from: json) else {
            return CGPoint(x: (pt.x - x) * z, y: (pt.y - y) * z)
        }
        return CGPoint(x: res.x, y: res.y)
    }

    public func screenToWorld(_ pt: CGPoint) -> CGPoint {
        let json = knPanelsCall(
            op: "canvas.camera_screen_to_world",
            inputJson: RustBridge.encode(CamPtReq(camera: dto, point: PtDTO(x: pt.x, y: pt.y)))
        )
        guard let res = RustBridge.decode(PtDTO.self, from: json) else {
            return CGPoint(x: pt.x / z + x, y: pt.y / z + y)
        }
        return CGPoint(x: res.x, y: res.y)
    }

    /// Zooms by `factor` around a screen-space `anchor`, keeping the world point beneath it stationary.
    public func zoomed(by factor: Double, around anchor: CGPoint) -> DesignCamera {
        let json = knPanelsCall(
            op: "canvas.camera_zoomed",
            inputJson: RustBridge.encode(CamZoomReq(camera: dto, factor: factor, anchor: PtDTO(x: anchor.x, y: anchor.y)))
        )
        guard let res = RustBridge.decode(CamDTO.self, from: json) else { return self }
        return DesignCamera(x: res.x, y: res.y, z: res.z)
    }

    /// Pans by a screen-space delta `(dx, dy)` in points (positive shifts content right/down).
    public func panned(dx: Double, dy: Double) -> DesignCamera {
        let json = knPanelsCall(
            op: "canvas.camera_panned",
            inputJson: RustBridge.encode(CamPanReq(camera: dto, dx: dx, dy: dy))
        )
        guard let res = RustBridge.decode(CamDTO.self, from: json) else { return self }
        return DesignCamera(x: res.x, y: res.y, z: res.z)
    }

    public static func fit(box: DesignBox, viewport: CGSize, pad: Double = 64) -> DesignCamera {
        let req = CamFitReq(
            boxX: box.x,
            boxY: box.y,
            boxW: box.w,
            boxH: box.h,
            viewportW: viewport.width,
            viewportH: viewport.height,
            pad: pad
        )
        let json = knPanelsCall(op: "canvas.camera_fit", inputJson: RustBridge.encode(req))
        guard let res = RustBridge.decode(CamDTO.self, from: json) else { return .initial }
        return DesignCamera(x: res.x, y: res.y, z: res.z)
    }
}

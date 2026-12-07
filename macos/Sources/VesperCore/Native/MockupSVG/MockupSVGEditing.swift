import CoreGraphics
import Foundation
import VesperClient

public enum MockupSVGShapeKind: String, CaseIterable, Sendable {
    case rect, ellipse, line, text

    var ms: MsShapeKind {
        switch self {
        case .rect: .rect
        case .ellipse: .ellipse
        case .line: .line
        case .text: .text
        }
    }
}

/// The source after an edit and the element path the editor should select (nil clears it).
public struct MockupSVGEditResult: Equatable, Sendable {
    public var source: String
    public var selection: String?

    public init(source: String, selection: String?) {
        self.source = source
        self.selection = selection
    }

    init(ms: MsEditResult) {
        self.source = ms.source
        self.selection = ms.selection
    }
}

/// The native mockup editor's operations, as pure functions from source to source, backed by
/// `rust/vesper-client` (`scenes::mockup_svg::editing`).
public enum MockupSVGEditing {
    public static func translate(_ source: String, path: String, dx: Double, dy: Double) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .translate(path: path, dx: dx, dy: dy)).map(MockupSVGEditResult.init(ms:))
    }

    public static func setAttribute(_ source: String, path: String, name: String, value: String?) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .setAttribute(path: path, name: name, value: value)).map(MockupSVGEditResult.init(ms:))
    }

    public static func setText(_ source: String, path: String, text: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .setText(path: path, text: text)).map(MockupSVGEditResult.init(ms:))
    }

    public static func duplicate(_ source: String, path: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .duplicate(path: path)).map(MockupSVGEditResult.init(ms:))
    }

    public static func delete(_ source: String, path: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .delete(path: path)).map(MockupSVGEditResult.init(ms:))
    }

    public static func bringForward(_ source: String, path: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .bringForward(path: path)).map(MockupSVGEditResult.init(ms:))
    }

    public static func sendBackward(_ source: String, path: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .sendBackward(path: path)).map(MockupSVGEditResult.init(ms:))
    }

    public static func bringToFront(_ source: String, path: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .bringToFront(path: path)).map(MockupSVGEditResult.init(ms:))
    }

    public static func sendToBack(_ source: String, path: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .sendToBack(path: path)).map(MockupSVGEditResult.init(ms:))
    }

    public static func insert(_ source: String, kind: MockupSVGShapeKind, center: CGPoint?) -> MockupSVGEditResult? {
        msApplyEdit(
            source: source,
            op: .insert(kind: kind.ms, centerX: center.map { Double($0.x) }, centerY: center.map { Double($0.y) })
        ).map(MockupSVGEditResult.init(ms:))
    }

    public static func resize(_ source: String, path: String, from old: CGRect, to new: CGRect) -> MockupSVGEditResult? {
        msApplyEdit(
            source: source,
            op: .resize(
                path: path,
                oldRect: MsRect(x: Double(old.origin.x), y: Double(old.origin.y), width: Double(old.size.width), height: Double(old.size.height)),
                newRect: MsRect(x: Double(new.origin.x), y: Double(new.origin.y), width: Double(new.size.width), height: Double(new.size.height))
            )
        ).map(MockupSVGEditResult.init(ms:))
    }

    public static func number(_ value: Double, fractionDigits: Int = 2) -> String {
        msFormatNumber(value: value, fractionDigits: UInt32(max(fractionDigits, 0)))
    }
}

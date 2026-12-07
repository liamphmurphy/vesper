import CoreGraphics
import Foundation
import VesperClient

public typealias MockupSVGShapeKind = MsShapeKind

extension MsShapeKind: CaseIterable, RawRepresentable {
    public static let allCases: [MockupSVGShapeKind] = [.rect, .ellipse, .line, .text]

    public var rawValue: String {
        switch self {
        case .rect: "rect"
        case .ellipse: "ellipse"
        case .line: "line"
        case .text: "text"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "rect": self = .rect
        case "ellipse": self = .ellipse
        case "line": self = .line
        case "text": self = .text
        default: return nil
        }
    }
}

/// The source after an edit and the element path the editor should select (nil clears it).
public typealias MockupSVGEditResult = MsEditResult

/// The native mockup editor's operations, as pure functions from source to source, backed by
/// `rust/vesper-client` (`scenes::mockup_svg::editing`).
public enum MockupSVGEditing {
    public static func translate(_ source: String, path: String, dx: Double, dy: Double) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .translate(path: path, dx: dx, dy: dy))
    }

    public static func setAttribute(_ source: String, path: String, name: String, value: String?) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .setAttribute(path: path, name: name, value: value))
    }

    public static func setText(_ source: String, path: String, text: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .setText(path: path, text: text))
    }

    public static func duplicate(_ source: String, path: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .duplicate(path: path))
    }

    public static func delete(_ source: String, path: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .delete(path: path))
    }

    public static func bringForward(_ source: String, path: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .bringForward(path: path))
    }

    public static func sendBackward(_ source: String, path: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .sendBackward(path: path))
    }

    public static func bringToFront(_ source: String, path: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .bringToFront(path: path))
    }

    public static func sendToBack(_ source: String, path: String) -> MockupSVGEditResult? {
        msApplyEdit(source: source, op: .sendToBack(path: path))
    }

    public static func insert(_ source: String, kind: MockupSVGShapeKind, center: CGPoint?) -> MockupSVGEditResult? {
        msApplyEdit(
            source: source,
            op: .insert(kind: kind, centerX: center.map { Double($0.x) }, centerY: center.map { Double($0.y) })
        )
    }

    public static func resize(_ source: String, path: String, from old: CGRect, to new: CGRect) -> MockupSVGEditResult? {
        msApplyEdit(
            source: source,
            op: .resize(
                path: path,
                oldRect: MsRect(x: Double(old.origin.x), y: Double(old.origin.y), width: Double(old.size.width), height: Double(old.size.height)),
                newRect: MsRect(x: Double(new.origin.x), y: Double(new.origin.y), width: Double(new.size.width), height: Double(new.size.height))
            )
        )
    }

    public static func number(_ value: Double, fractionDigits: Int = 2) -> String {
        msFormatNumber(value: value, fractionDigits: UInt32(max(fractionDigits, 0)))
    }
}

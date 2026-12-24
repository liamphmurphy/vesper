import Foundation
import VesperClient

public typealias CharacterState = ScCharacterState

extension ScCharacterState: RawRepresentable {
    public var rawValue: String {
        switch self {
        case .staticState: "static"
        case .idle: "idle"
        case .working: "working"
        case .thinking: "thinking"
        case .reading: "reading"
        case .coding: "coding"
        case .creating: "creating"
        case .needsYou: "needs_you"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "static": self = .staticState
        case "idle": self = .idle
        case "working": self = .working
        case "thinking": self = .thinking
        case "reading": self = .reading
        case "coding": self = .coding
        case "creating": self = .creating
        case "needs_you": self = .needsYou
        default: return nil
        }
    }
}

// MARK: - Sanitizer, State Mapper & CSP HTML Serializer

/// Persona characters' sanitizer, rig parsers and reference page, from the Rust client core
/// (`rust/vesper-client`, `scenes::character`). Each call is one FFI crossing, made when a
/// character is built, never per frame. `safeHexColor` and the state tables stay in Swift: views
/// call the former while drawing, and the latter map Swift enums.
public enum PersonaCharacterSanitizer {
    // MARK: - Attribute Parsers

    public static func resolveCharacterNodeStyle(
        _ attrs: [String: String],
        state: CharacterState
    ) -> ResolvedCharacterNodeStyle {
        let style = resolvePersonaCharacterNodeStyle(
            attrs: attrs.map { ScAttr(name: $0.key, value: $0.value) },
            state: state
        )
        return ResolvedCharacterNodeStyle(
            motion: style.motion.flatMap(CharacterMotion.init(rawValue:)),
            hidden: style.hidden,
            transformOrigin: style.transformOrigin,
            animationDelay: style.animationDelay,
            speedMultiplier: style.speedMultiplier
        )
    }

    // MARK: - Whitelist Sanitizer (`character: true`)

    public static func sanitizeCharacterSVG(_ svg: String, prefix: String = "pc-") -> SanitizedSVGResult {
        let result = sanitizePersonaCharacterSvg(svg: svg, prefix: prefix)
        return SanitizedSVGResult(tree: result.tree.map(node), skipped: Int(result.skipped))
    }

    private static func node(_ n: ScSvgNode) -> SanitizedSVGNode {
        SanitizedSVGNode(
            tag: n.tag,
            attrs: Dictionary(n.attrs.map { ($0.name, $0.value) }, uniquingKeysWith: { _, last in last }),
            children: n.children.map(node),
            text: n.text,
            path: n.path
        )
    }

    // MARK: - Self-Contained CSP HTML Output

    public static func safeHexColor(_ raw: String) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        return isValidHex6(trimmed) ? trimmed : "#64748b"
    }

    private static func isValidHex6(_ s: String) -> Bool {
        guard s.count == 7, s.first == "#" else { return false }
        return s.dropFirst().unicodeScalars.allSatisfy { scalar in
            (scalar.value >= 0x30 && scalar.value <= 0x39)
                || (scalar.value >= 0x41 && scalar.value <= 0x46)
                || (scalar.value >= 0x61 && scalar.value <= 0x66)
        }
    }
}

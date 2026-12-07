import Foundation
import VesperClient

// MARK: - Character State & Rig Vocabulary (web/lib/persona-character.ts)

public enum CharacterMotion: String, CaseIterable, Sendable, Equatable, Hashable {
    case none
    case breathe
    case float
    case blink
    case glance
    case tilt
    case nod
    case sway
    case wag
    case wagFast = "wag-fast"
    case tap
    case type
    case bounce
    case wave
    case scan
    case orbit
    case spark
    case pulse
    case shadow
}

public enum CharacterShowToken: String, CaseIterable, Sendable, Equatable, Hashable {
    case idle
    case working
    case thinking
    case reading
    case coding
    case creating
    case needsYou = "needs-you"
}

public enum CharacterSpeed: String, CaseIterable, Sendable, Equatable, Hashable {
    case slow
    case normal
    case fast

    public var multiplierString: String {
        switch self {
        case .slow: "1.5"
        case .normal: "1"
        case .fast: "0.65"
        }
    }
}

public enum CharacterState: String, CaseIterable, Sendable, Equatable, Hashable {
    case staticState = "static"
    case idle
    case working
    case thinking
    case reading
    case coding
    case creating
    case needsYou = "needs_you"

    public static let previewStates: [(state: CharacterState, label: String)] = [
        (.idle, "Idle"),
        (.thinking, "Thinking"),
        (.reading, "Reading"),
        (.coding, "Coding"),
        (.creating, "Creating"),
        (.needsYou, "Needs you"),
    ]
}

public enum PersonaDockState: String, Sendable, Equatable {
    case working
    case replied
    case needsYou = "needs_you"
}

public struct ResolvedCharacterNodeStyle: Sendable, Equatable {
    public var motion: CharacterMotion?
    public var hidden: Bool
    public var transformOrigin: String?
    public var animationDelay: String?
    public var speedMultiplier: String?

    public init(
        motion: CharacterMotion? = nil,
        hidden: Bool = false,
        transformOrigin: String? = nil,
        animationDelay: String? = nil,
        speedMultiplier: String? = nil
    ) {
        self.motion = motion
        self.hidden = hidden
        self.transformOrigin = transformOrigin
        self.animationDelay = animationDelay
        self.speedMultiplier = speedMultiplier
    }
}

public struct SanitizedSVGNode: Sendable, Equatable {
    public var tag: String
    public var attrs: [String: String]
    public var children: [SanitizedSVGNode]
    public var text: String?
    public var path: String

    public init(
        tag: String,
        attrs: [String: String] = [:],
        children: [SanitizedSVGNode] = [],
        text: String? = nil,
        path: String = ""
    ) {
        self.tag = tag
        self.attrs = attrs
        self.children = children
        self.text = text
        self.path = path
    }
}

public struct SanitizedSVGResult: Sendable, Equatable {
    public var tree: SanitizedSVGNode?
    public var skipped: Int

    public init(tree: SanitizedSVGNode?, skipped: Int) {
        self.tree = tree
        self.skipped = skipped
    }
}

// MARK: - Sanitizer, State Mapper & CSP HTML Serializer

/// Persona characters' sanitizer, rig parsers and reference page, from the Rust client core
/// (`rust/vesper-client`, `scenes::character`). Each call is one FFI crossing, made when a
/// character is built, never per frame. `safeHexColor` and the state tables stay in Swift: views
/// call the former while drawing, and the latter map Swift enums.
public enum PersonaCharacterSanitizer {
    public static let svgNamespace = "http://www.w3.org/2000/svg"
    public static let xlinkNamespace = "http://www.w3.org/1999/xlink"

    // MARK: - Status / Dock Mapping

    /// Exhaustive map from every `ActivitySceneKind` (`ChatStatusKind`) to `CharacterState`.
    public static func characterStateForStatus(
        _ kind: ActivitySceneKind,
        awaiting: Bool = false,
        stopping: Bool = false
    ) -> CharacterState {
        if stopping { return .staticState }
        if awaiting { return .needsYou }
        switch kind {
        case .thinking, .nextStep, .memory, .memorySave, .inbox, .choices, .subagent, .learning,
             .recall, .warRoom, .skills:
            return .thinking
        case .readingCode, .searchingCode, .wiki, .ticketLookup, .chatHistory, .repoSearch,
             .web, .webPage, .savedLinks, .research, .library, .projects, .imageView,
             .designView, .repoHistory, .finance, .runs, .schedule, .mail, .sheets, .calendar, .meeting, .reader:
            return .reading
        case .writingCode, .tests, .build, .install, .terminal, .github, .commit, .push,
             .pullRequest, .repoAttach, .playground, .customApp, .database, .http, .workflow, .script, .copilot, .eval, .machine:
            return .coding
        case .writingReply, .canvas, .canvasComment, .design, .image, .video, .videoRender,
             .audioRender, .chart, .diagram, .app, .pdf, .persona, .space, .tickets, .financeSort:
            return .creating
        case .connector, .secret:
            return .needsYou
        }
    }

    public static func characterStateForDock(_ state: PersonaDockState?) -> CharacterState {
        switch state {
        case .needsYou: .needsYou
        case .working: .working
        case .replied, nil: .idle
        }
    }

    // MARK: - Attribute Parsers

    public static func parseCharacterPivot(_ raw: String?) -> String? {
        guard let raw else { return nil }
        return parsePersonaCharacterPivot(raw: raw)
    }

    public static func parseCharacterDelay(_ raw: String?) -> String? {
        guard let raw else { return nil }
        return parsePersonaCharacterDelay(raw: raw)
    }

    public static func isValidCharacterShow(_ raw: String) -> Bool {
        isValidPersonaCharacterShow(raw: raw)
    }

    public static func resolveCharacterNodeStyle(
        _ attrs: [String: String],
        state: CharacterState
    ) -> ResolvedCharacterNodeStyle {
        let style = resolvePersonaCharacterNodeStyle(
            attrs: attrs.map { ScAttr(name: $0.key, value: $0.value) },
            state: state.sc
        )
        return ResolvedCharacterNodeStyle(
            motion: style.motion.flatMap(CharacterMotion.init(rawValue:)),
            hidden: style.hidden,
            transformOrigin: style.transformOrigin,
            animationDelay: style.animationDelay,
            speedMultiplier: style.speedMultiplier
        )
    }

    public static func detectCharacterStates(_ svg: String) -> Set<CharacterState> {
        Set(detectPersonaCharacterStates(svg: svg).map { CharacterState($0) })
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

    /// Renders a self-contained HTML document with strict CSP (`default-src 'none'; style-src 'unsafe-inline'`)
    /// and the exact `.persona-character` keyframes from `web/app/globals.css`: the page WebKit used to
    /// animate characters in the app. `PersonaCharacterRig` draws it natively, and
    /// `PersonaCharacterWebKitParityTests` loads this page as the reference it must match.
    public static func renderHTML(
        svg: String,
        color: String,
        state: CharacterState,
        clipped: Bool = false,
        reduceMotion: Bool = false
    ) -> String? {
        renderPersonaCharacterHtml(svg: svg, color: color, state: state.sc, clipped: clipped, reduceMotion: reduceMotion)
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

// MARK: - Rust records

private extension CharacterState {
    init(_ s: ScCharacterState) {
        switch s {
        case .staticState: self = .staticState
        case .idle: self = .idle
        case .working: self = .working
        case .thinking: self = .thinking
        case .reading: self = .reading
        case .coding: self = .coding
        case .creating: self = .creating
        case .needsYou: self = .needsYou
        }
    }

    var sc: ScCharacterState {
        switch self {
        case .staticState: .staticState
        case .idle: .idle
        case .working: .working
        case .thinking: .thinking
        case .reading: .reading
        case .coding: .coding
        case .creating: .creating
        case .needsYou: .needsYou
        }
    }
}

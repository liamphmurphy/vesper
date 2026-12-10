import CoreGraphics
import Foundation
import VesperClient

// MARK: - CSS timing

/// The CSS easing functions the character keyframes use (`PersonaCharacterSanitizer.characterCSS`).
enum CSSTimingFunction: Equatable, Sendable {
    case linear
    case cubicBezier(Double, Double, Double, Double)

    /// CSS `ease`, the default for an animation that names none (`blink`).
    static let ease = CSSTimingFunction.cubicBezier(0.25, 0.1, 0.25, 1)
    static let easeInOut = CSSTimingFunction.cubicBezier(0.42, 0, 0.58, 1)

    init(_ sc: ScCharTiming) {
        switch sc {
        case .linear: self = .linear
        case let .cubicBezier(x1, y1, x2, y2): self = .cubicBezier(x1, y1, x2, y2)
        }
    }

    var scTiming: ScCharTiming {
        switch self {
        case .linear: .linear
        case let .cubicBezier(x1, y1, x2, y2): .cubicBezier(x1: x1, y1: y1, x2: x2, y2: y2)
        }
    }

    /// The eased output progress for input progress `x` in 0...1.
    func value(at x: Double) -> Double {
        scCharTimingValue(timing: scTiming, x: x)
    }
}

// MARK: - Transform functions

/// A CSS transform function from the character keyframes, in `px` and degrees of the 64×64 viewBox.
enum CharacterTransformFunction: Equatable, Sendable {
    case translate(x: Double, y: Double)
    case rotate(degrees: Double)
    case scale(x: Double, y: Double)

    static func translateX(_ v: Double) -> Self { .translate(x: v, y: 0) }
    static func translateY(_ v: Double) -> Self { .translate(x: 0, y: v) }
    static func scaleX(_ v: Double) -> Self { .scale(x: v, y: 1) }
    static func scaleY(_ v: Double) -> Self { .scale(x: 1, y: v) }
    static func scale(_ v: Double) -> Self { .scale(x: v, y: v) }

    init(_ sc: ScCharTransformFn) {
        switch sc {
        case let .translate(x, y): self = .translate(x: x, y: y)
        case let .rotate(degrees): self = .rotate(degrees: degrees)
        case let .scale(x, y): self = .scale(x: x, y: y)
        }
    }

    var scFn: ScCharTransformFn {
        switch self {
        case let .translate(x, y): .translate(x: x, y: y)
        case let .rotate(degrees): .rotate(degrees: degrees)
        case let .scale(x, y): .scale(x: x, y: y)
        }
    }

    /// The same function doing nothing: what CSS pads a shorter list (or `none`) with.
    var identity: Self {
        switch self {
        case .translate: .translate(x: 0, y: 0)
        case .rotate: .rotate(degrees: 0)
        case .scale: .scale(x: 1, y: 1)
        }
    }

    /// The list about `origin`, CSS's `translate(origin) f1 f2 … translate(-origin)`, in
    /// CoreGraphics' order (the first transform concatenated applies first).
    static func affine(_ list: [Self], origin: CGPoint) -> CGAffineTransform {
        let m = scCharTransformAffine(list: list.map(\.scFn), originX: origin.x, originY: origin.y)
        return CGAffineTransform(a: m.a, b: m.b, c: m.c, d: m.d, tx: m.tx, ty: m.ty)
    }
}

// MARK: - Keyframes

/// One `@keyframes` stop. Every stop in the table sets `transform`; the four motions that fade
/// also set `opacity` on every stop.
struct CharacterKeyframe: Equatable, Sendable {
    var offset: Double
    var transform: [CharacterTransformFunction]
    var opacity: Double?

    init(offset: Double, transform: [CharacterTransformFunction], opacity: Double? = nil) {
        self.offset = offset
        self.transform = transform
        self.opacity = opacity
    }

    init(_ sc: ScCharKeyframe) {
        self.offset = sc.offset
        self.transform = sc.transform.map(CharacterTransformFunction.init)
        self.opacity = sc.opacity
    }

    var scKeyframe: ScCharKeyframe {
        ScCharKeyframe(offset: offset, transform: transform.map(\.scFn), opacity: opacity)
    }
}

/// A motion's CSS animation: `animation: pc-NAME calc(duration * var(--pc-speed, 1)) TIMING infinite`.
struct CharacterMotionSpec: Equatable, Sendable {
    var duration: Double
    var timing: CSSTimingFunction
    /// The stops as written; a missing 0% or 100% takes the element's own value, as CSS does.
    var keyframes: [CharacterKeyframe]

    init(duration: Double, timing: CSSTimingFunction, keyframes: [CharacterKeyframe]) {
        self.duration = duration
        self.timing = timing
        self.keyframes = keyframes
    }

    init(_ sc: ScCharMotionSpec) {
        self.duration = sc.duration
        self.timing = CSSTimingFunction(sc.timing)
        self.keyframes = sc.keyframes.map(CharacterKeyframe.init)
    }

    var scSpec: ScCharMotionSpec {
        ScCharMotionSpec(
            duration: duration,
            timing: timing.scTiming,
            keyframes: keyframes.map(\.scKeyframe)
        )
    }

    var animatesOpacity: Bool { keyframes.contains { $0.opacity != nil } }

    /// The animated transform list and opacity at `progress` (0..<1) of an iteration.
    /// `underlyingOpacity` is the element's `opacity` attribute, which an implicit stop holds.
    func sample(at progress: Double, underlyingOpacity: Double) -> (transform: [CharacterTransformFunction], opacity: Double?) {
        let s = scCharSampleMotion(spec: scSpec, progress: progress, underlyingOpacity: underlyingOpacity)
        return (s.transform.map(CharacterTransformFunction.init), s.opacity)
    }
}

extension CharacterMotion {
    /// The keyframes, durations and easing of `.persona-character` in `web/app/globals.css`
    /// (mirrored by `PersonaCharacterSanitizer.characterCSS`), as data. `nil` for `none`.
    var spec: CharacterMotionSpec? {
        scCharMotionSpec(motionRaw: rawValue).map(CharacterMotionSpec.init)
    }
}

// MARK: - Rig

/// A sanitized persona character compiled once for native drawing, with each state's animated
/// parts resolved, so a frame is only keyframe sampling and a CoreGraphics pass.
///
/// It reproduces the WebKit page `PersonaCharacterSanitizer.renderHTML` builds: every element
/// pivots about `32px 34px` of the viewBox unless it has a `data-pivot`; an animated element's CSS
/// `transform` replaces its `transform` attribute (WebKit ignores the attribute while a CSS
/// transform applies) and an animated `opacity` replaces its `opacity`; `data-show` layers that
/// don't match the state are hidden; animations start at time 0 with `animation-delay`
/// (`data-delay`), `fill-mode: none`, normal direction and infinite iterations; `currentColor`
/// is the persona's colour. `PersonaCharacterWebKitParityTests` holds the two to the same pixels.
public final class PersonaCharacterRig: @unchecked Sendable {
    /// The pivot CSS gives every character element (`transform-origin: 32px 34px`).
    static let defaultOrigin = CGPoint(x: 32, y: 34)

    struct AnimatedPart: Equatable, Sendable {
        var path: String
        var spec: CharacterMotionSpec
        var origin: CGPoint
        /// Seconds; negative starts the loop part-way through, positive holds the element still.
        var delay: Double
        var duration: Double
        var underlyingOpacity: Double
    }

    struct StatePlan: Equatable, Sendable {
        var hidden: [String] = []
        var animated: [AnimatedPart] = []
    }

    public let document: MockupSVGDocument
    let plans: [CharacterState: StatePlan]
    private let rigEvaluator: ScCharRigEvaluator

    /// `nil` when the sanitizer rejects the SVG, which the web view showed as a blank page.
    public init?(svg: String, color: String) {
        guard let root = PersonaCharacterSanitizer.sanitizeCharacterSVG(svg, prefix: "pc-").tree else { return nil }
        var elements: [(path: String, attrs: [String: String])] = []
        let tree = MockupSVGTree(root: Self.convert(root, path: "", color: PersonaCharacterSanitizer.safeHexColor(color), into: &elements))
        let document = MockupSVGDocument(trusted: tree)
        self.document = document

        var plans: [CharacterState: StatePlan] = [:]
        var partSpecs: [ScCharPartSpec] = []
        for state in CharacterState.allCases {
            var plan = StatePlan()
            for element in elements {
                let style = PersonaCharacterSanitizer.resolveCharacterNodeStyle(element.attrs, state: state)
                if style.hidden { plan.hidden.append(element.path) }
                guard let spec = style.motion?.spec else { continue }
                let origin = Self.origin(style.transformOrigin)
                let delay = Self.seconds(style.animationDelay)
                let duration = spec.duration * (style.speedMultiplier.flatMap(Double.init) ?? 1)
                let underlyingOpacity = document.node(at: element.path)?.style.opacity ?? 1
                plan.animated.append(AnimatedPart(
                    path: element.path,
                    spec: spec,
                    origin: origin,
                    delay: delay,
                    duration: duration,
                    underlyingOpacity: underlyingOpacity
                ))
                partSpecs.append(ScCharPartSpec(
                    state: state,
                    path: element.path,
                    spec: spec.scSpec,
                    originX: origin.x,
                    originY: origin.y,
                    delay: delay,
                    duration: duration,
                    underlyingOpacity: underlyingOpacity
                ))
            }
            plans[state] = plan
        }
        self.plans = plans
        self.rigEvaluator = ScCharRigEvaluator(parts: partSpecs)
    }

    /// Whether anything moves in `state`, so a view can skip its display-link timeline.
    public func animates(in state: CharacterState) -> Bool {
        !(plans[state]?.animated.isEmpty ?? true)
    }

    /// Each animated or hidden element's values `t` seconds after the animations started.
    public func overrides(for state: CharacterState, at t: TimeInterval) -> [String: MockupSVGNodeOverride] {
        guard let plan = plans[state] else { return [:] }
        var out: [String: MockupSVGNodeOverride] = [:]
        out.reserveCapacity(plan.hidden.count + plan.animated.count)
        for path in plan.hidden { out[path] = MockupSVGNodeOverride(opacity: 0) }
        if !plan.animated.isEmpty {
            for pose in rigEvaluator.evaluateFrame(state: state, t: t) {
                let m = pose.affine
                out[pose.path] = MockupSVGNodeOverride(
                    transform: CGAffineTransform(a: m.a, b: m.b, c: m.c, d: m.d, tx: m.tx, ty: m.ty),
                    opacity: pose.opacity
                )
            }
        }
        return out
    }

    /// Draws `state` at time `t` into a Y-down context, the viewBox fitted to `rect`.
    public func draw(state: CharacterState, at t: TimeInterval, in ctx: CGContext, rect: CGRect) {
        MockupSVGRenderer.draw(document, in: ctx, rect: rect, options: MockupSVGRenderOptions(nodeOverrides: overrides(for: state, at: t)))
    }

    // MARK: Building

    /// The sanitized node as a renderer tree, collecting every non-root element's path and rig
    /// attributes. Paths index `children` as written, which is how `MockupSVGTree` counts them.
    private static func convert(
        _ node: SanitizedSVGNode,
        path: String,
        color: String,
        into elements: inout [(path: String, attrs: [String: String])]
    ) -> MockupSVGNode {
        var attrs = node.attrs
        if path.isEmpty {
            // renderHTML's root: a fixed viewBox filling the view, coloured by the persona.
            attrs["viewBox"] = "0 0 64 64"
            attrs.removeValue(forKey: "width")
            attrs.removeValue(forKey: "height")
            attrs["color"] = color
        } else {
            elements.append((path, node.attrs))
        }
        let children = node.children.enumerated().map { i, child in
            child.tag == "#text"
                ? MockupSVGNode.text(child.text ?? "")
                : convert(child, path: MockupSVGTree.childPath(path, i), color: color, into: &elements)
        }
        return MockupSVGNode(
            element: node.tag,
            attributes: attrs.keys.sorted().map { MockupSVGAttribute(name: $0, value: attrs[$0] ?? "") },
            children: children
        )
    }

    /// `"Xpx Ypx"` from `parseCharacterPivot`, or CSS's default origin.
    private static func origin(_ css: String?) -> CGPoint {
        guard let css else { return defaultOrigin }
        let v = css.split(separator: " ").compactMap { Double($0.replacingOccurrences(of: "px", with: "")) }
        return v.count == 2 ? CGPoint(x: v[0], y: v[1]) : defaultOrigin
    }

    /// `"Ns"` from `parseCharacterDelay`.
    private static func seconds(_ css: String?) -> Double {
        guard var css else { return 0 }
        if css.hasSuffix("s") { css.removeLast() }
        return Double(css) ?? 0
    }
}

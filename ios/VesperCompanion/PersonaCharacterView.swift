import SwiftUI
import VesperCore

/// A persona's custom 64x64 animated SVG character, drawn natively by VesperCore's
/// `PersonaCharacterRig` like the desktop's `PersonaCharacterView`. Its animations restart from
/// t = 0 whenever the SVG, colour or state changes. When `active` is false, or motion isn't
/// allowed (Reduce Motion, off screen, background, Low Power Mode for idle), it shows the still
/// `static` frame instead.
struct PersonaCharacterView: View {
    let svg: String
    let color: String
    var state: CharacterState = .staticState
    var size: CGFloat = 24
    var active: Bool = false
    /// A tinted circle behind the character, as in the desktop's avatar lane.
    var framed: Bool = false

    @Environment(\.colorScheme) private var colorScheme
    @State private var start = Date().timeIntervalSinceReferenceDate

    var body: some View {
        let pad = framed ? max(1, (size * 0.06).rounded()) : 0
        let rig = PersonaCharacterRigCache.rig(svg: svg, color: color)
        let wanted = active ? state : .staticState
        let working = HarnessCharacterView.isWorking(wanted)
        let startTime = start

        Group {
            if let rig {
                ActivitySceneCanvas(animating: rig.animates(in: wanted), working: working) { cg, canvasSize, time, live in
                    let shown = live ? wanted : .staticState
                    let elapsed = live ? max(0, time - startTime) : 0
                    rig.draw(state: shown, at: elapsed, in: cg, rect: CGRect(origin: .zero, size: canvasSize))
                }
            }
        }
        .padding(pad)
        .frame(width: size, height: size)
        .background {
            if framed {
                Circle()
                    .fill(Color(.systemBackground))
                    .overlay(Circle().fill(Color(personaHex: color).opacity(colorScheme == .dark ? 0.15 : 0.20)))
            }
        }
        .clipShape(framed ? AnyShape(Circle()) : AnyShape(Rectangle()))
        .onChange(of: AnimationRun(svg: svg, color: color, state: wanted)) { _, _ in
            start = Date().timeIntervalSinceReferenceDate
        }
        .accessibilityHidden(true)
    }

    /// What one run of the animations shows; a change starts them over.
    private struct AnimationRun: Equatable {
        var svg: String
        var color: String
        var state: CharacterState
    }
}

/// Compiled characters by SVG and colour, so every row showing a persona shares one parse.
@MainActor
enum PersonaCharacterRigCache {
    private struct Key: Hashable {
        var svg: String
        var color: String
    }

    /// Distinct personas and colours on screen stay far below this; it only bounds a long session.
    private static let limit = 64
    private static var rigs: [Key: PersonaCharacterRig?] = [:]

    static func rig(svg: String, color: String) -> PersonaCharacterRig? {
        let key = Key(svg: svg, color: PersonaCharacterSanitizer.safeHexColor(color).lowercased())
        if let hit = rigs[key] { return hit }
        if rigs.count >= limit { rigs.removeAll(keepingCapacity: true) }
        let rig = PersonaCharacterRig(svg: svg, color: key.color)
        rigs[key] = rig
        return rig
    }
}

/// Persona character SVGs by persona id. Chat sessions and lists carry only a `PersonaSummary`
/// (`hasCharacter`, no SVG), so the first view that needs a character fetches the persona once.
@MainActor
@Observable
final class PersonaCharacterSVGStore {
    static let shared = PersonaCharacterSVGStore()

    /// "" records a persona known to have no character, so it isn't fetched again.
    private var svgs: [String: String] = [:]
    @ObservationIgnored private var inFlight: Set<String> = []

    func svg(for personaId: String) -> String? {
        guard let svg = svgs[personaId], !svg.isEmpty else { return nil }
        return svg
    }

    /// Screens that already hold the full persona fill the cache without a fetch.
    func record(_ persona: API.Persona) {
        svgs[persona.id] = persona.characterSvg ?? ""
    }

    func load(personaId: String, client: APIClient) async {
        guard svgs[personaId] == nil, !inFlight.contains(personaId) else { return }
        inFlight.insert(personaId)
        defer { inFlight.remove(personaId) }
        // A failed fetch stays unrecorded, so the next appearance retries it.
        if let persona = try? await client.send(API.getPersona(id: personaId)) {
            record(persona)
        }
    }
}

/// Who is speaking, drawn the way the desktop's avatar lane does: the persona's own character
/// when it has one, else the harness's character (robot, comet, jet), else a coloured initial.
struct PersonaCharacterAvatarView: View {
    let name: String
    var persona: API.PersonaSummary? = nil
    var harness: API.Harness? = nil
    var client: APIClient? = nil
    var state: CharacterState = .idle
    var size: CGFloat = 24
    var active: Bool = true

    private var store: PersonaCharacterSVGStore { .shared }

    var body: some View {
        Group {
            if let persona, let svg = store.svg(for: persona.id) {
                PersonaCharacterView(svg: svg, color: persona.color, state: state, size: size, active: active, framed: true)
            } else if let kind = harness.flatMap({ HarnessCharacterView.kind(for: $0.rawValue) }) {
                HarnessCharacterView(kind: kind, state: active ? state : .staticState, size: size)
            } else {
                initial
            }
        }
        .task(id: persona?.id) {
            guard let persona, persona.hasCharacter == true, let client else { return }
            await store.load(personaId: persona.id, client: client)
        }
        .accessibilityHidden(true)
    }

    private var initial: some View {
        let tint = persona.map { Color(personaHex: $0.color) } ?? .accentColor
        return Text(name.first.map { String($0).uppercased() } ?? "?")
            .font(.system(size: size * 0.46, weight: .semibold))
            .foregroundStyle(tint)
            .frame(width: size, height: size)
            .background(tint.opacity(0.16), in: Circle())
    }
}

import Foundation
import VesperClient

// Mirrors `characterStateForStatus` in `web/lib/persona-character.ts`, so a persona acts out the
// same thing in the native chat as on the web.
extension CharacterState {
    /// The live character state for a running chat turn whose current scene is `kind`.
    /// Stopping freezes the character; a turn waiting on the person's approval asks for them
    /// whatever its scene is.
    public static func forActivity(_ kind: ActivitySceneKind, awaiting: Bool = false, stopping: Bool = false) -> CharacterState {
        switch ccChatCharacterStateForActivity(kindRaw: kind.rawValue, awaiting: awaiting, stopping: stopping) {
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

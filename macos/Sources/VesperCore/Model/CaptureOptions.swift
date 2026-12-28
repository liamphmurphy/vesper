import Foundation
import VesperClient

// What Quick Capture and the send picker list from the API (desktop/src/native.ts capture-options,
// send-files-get). Parsed leniently: a missing or odd field just drops that entry.

extension ShBrChatSummary: Identifiable {}

public typealias PersonaSummary = ShSetPersonaSummary

public struct PersonaList: Sendable, Equatable {
    public var personas: [PersonaSummary]
    public var defaultPersonaId: String
    public init(personas: [PersonaSummary] = [], defaultPersonaId: String = "") {
        self.personas = personas
        self.defaultPersonaId = defaultPersonaId
    }
}

public enum CaptureOptions {
    /// GET /api/v1/personas → { personas: [{id,name}], default_persona_id }.
    public static func parsePersonas(_ data: Data) -> PersonaList {
        let parsed = shBrCaptureOptionsParsePersonas(data: data)
        return PersonaList(
            personas: parsed.personas.map { PersonaSummary(id: $0.id, name: $0.name) },
            defaultPersonaId: parsed.defaultPersonaId
        )
    }
}

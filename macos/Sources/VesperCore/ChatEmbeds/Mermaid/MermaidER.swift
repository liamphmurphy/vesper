import CoreGraphics
import Foundation
import VesperClient

extension EmErColumn: CaseIterable {
    public static var allCases: [EmErColumn] { [.type, .name, .keys, .comment] }
}

extension EmErAttribute {
    var type: String {
        get { attrType }
        set { attrType = newValue }
    }
}

/// Thin Swift adapter over Rust `scenes/embeds/mermaid/er.rs`.
struct MermaidER {
    typealias Cardinality = EmErCardinality
    typealias Column = EmErColumn
    typealias Attribute = EmErAttribute
    typealias Entity = EmErEntitySummary
    typealias Relationship = EmErRelationship

    struct Box {
        var columns: [(column: Column, width: Double)]
    }

    var entities: [String: Entity] = [:]
    var relationships: [Relationship] = []

    static func parse(_ doc: MermaidSource) throws(NativeMermaidError) -> MermaidER {
        let parsed: EmErParsed
        do {
            parsed = try emMermaidParseEr(doc: doc)
        } catch let e as EmMermaidError {
            throw NativeMermaidError(e)
        } catch {
            throw .syntax(line: Int(doc.headerLine), message: "failed to parse ER diagram")
        }
        return MermaidER(
            entities: Dictionary(parsed.entities.map { ($0.id, $0) }, uniquingKeysWith: { _, new in new }),
            relationships: parsed.relationships
        )
    }

    func box(_ e: Entity) -> Box {
        Box(columns: e.columns.map { ($0, 0) })
    }
}

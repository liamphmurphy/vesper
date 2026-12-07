import CoreGraphics
import Foundation
import VesperClient

/// Thin Swift adapter over Rust `scenes/embeds/mermaid/er.rs`.
struct MermaidER {
    enum Cardinality {
        case zeroOrOne, exactlyOne, zeroOrMore, oneOrMore

        init(_ em: EmErCardinality) {
            switch em {
            case .zeroOrOne: self = .zeroOrOne
            case .exactlyOne: self = .exactlyOne
            case .zeroOrMore: self = .zeroOrMore
            case .oneOrMore: self = .oneOrMore
            }
        }
    }

    enum Column: CaseIterable {
        case type, name, keys, comment

        init(_ em: EmErColumn) {
            switch em {
            case .type: self = .type
            case .name: self = .name
            case .keys: self = .keys
            case .comment: self = .comment
            }
        }
    }

    struct Attribute {
        var type: String
        var name: String
        var keys: [String] = []
        var comment: String?
    }

    struct Entity {
        var id: String
        var label: String
        var attributes: [Attribute] = []
        var columns: [Column] = []
    }

    struct Relationship {
        var from: String
        var to: String
        var fromCardinality: Cardinality
        var toCardinality: Cardinality
        var identifying: Bool
        var label: String?
    }

    struct Box {
        var columns: [(column: Column, width: Double)]
    }

    var entities: [String: Entity] = [:]
    var relationships: [Relationship] = []

    static func parse(_ doc: MermaidSource) throws(NativeMermaidError) -> MermaidER {
        let parsed: EmErParsed
        do {
            parsed = try emMermaidParseEr(doc: doc.emSource)
        } catch let e as EmMermaidError {
            throw NativeMermaidError(e)
        } catch {
            throw .syntax(line: doc.headerLine, message: "failed to parse ER diagram")
        }
        var entities: [String: Entity] = [:]
        for e in parsed.entities {
            entities[e.id] = Entity(
                id: e.id,
                label: e.label,
                attributes: e.attributes.map { Attribute(type: $0.attrType, name: $0.name, keys: $0.keys, comment: $0.comment) },
                columns: e.columns.map(Column.init)
            )
        }
        let relationships = parsed.relationships.map {
            Relationship(
                from: $0.from,
                to: $0.to,
                fromCardinality: Cardinality($0.fromCardinality),
                toCardinality: Cardinality($0.toCardinality),
                identifying: $0.identifying,
                label: $0.label
            )
        }
        return MermaidER(entities: entities, relationships: relationships)
    }

    func box(_ e: Entity) -> Box {
        Box(columns: e.columns.map { ($0, 0) })
    }
}

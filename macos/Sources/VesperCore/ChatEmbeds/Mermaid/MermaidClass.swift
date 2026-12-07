import CoreGraphics
import Foundation
import VesperClient

/// Thin Swift adapter over Rust `scenes/embeds/mermaid/class_diagram.rs`.
struct MermaidClass {
    struct Member {
        var text: String
        var isAbstract = false
        var isStatic = false
    }

    struct Box {
        var id: String
        var label: String?
        var generic: String?
        var annotations: [String] = []
        var attributes: [Member] = []
        var methods: [Member] = []
        var namespace: String?
    }

    enum End {
        case none, inheritance, composition, aggregation, arrow, lollipop

        init(_ em: EmClassEnd) {
            switch em {
            case .none: self = .none
            case .inheritance: self = .inheritance
            case .composition: self = .composition
            case .aggregation: self = .aggregation
            case .arrow: self = .arrow
            case .lollipop: self = .lollipop
            }
        }
    }

    struct Relation {
        var from: String
        var to: String
        var fromEnd: End
        var toEnd: End
        var dashed: Bool
        var fromCardinality: String?
        var toCardinality: String?
        var label: String?
    }

    var boxes: [String: Box] = [:]
    var relations: [Relation] = []

    static func parse(_ doc: MermaidSource) throws(NativeMermaidError) -> MermaidClass {
        let parsed: EmClassParsed
        do {
            parsed = try emMermaidParseClass(doc: doc.emSource)
        } catch let e as EmMermaidError {
            throw NativeMermaidError(e)
        } catch {
            throw .syntax(line: doc.headerLine, message: "failed to parse class diagram")
        }
        var boxMap: [String: Box] = [:]
        for b in parsed.boxes {
            boxMap[b.id] = Box(
                id: b.id,
                label: b.label,
                generic: b.generic,
                annotations: b.annotations,
                attributes: b.attributes.map { Member(text: $0.text, isAbstract: $0.isAbstract, isStatic: $0.isStatic) },
                methods: b.methods.map { Member(text: $0.text, isAbstract: $0.isAbstract, isStatic: $0.isStatic) },
                namespace: b.namespace
            )
        }
        return MermaidClass(
            boxes: boxMap,
            relations: parsed.relations.map {
                Relation(
                    from: $0.from,
                    to: $0.to,
                    fromEnd: End($0.fromEnd),
                    toEnd: End($0.toEnd),
                    dashed: $0.dashed,
                    fromCardinality: $0.fromCardinality,
                    toCardinality: $0.toCardinality,
                    label: $0.label
                )
            }
        )
    }

    static func member(_ raw: String) -> Member {
        let m = emMermaidClassMember(raw: raw)
        return Member(text: m.text, isAbstract: m.isAbstract, isStatic: m.isStatic)
    }

    static func cardinalityCandidates(_ text: String, at pts: [CGPoint], atEnd: Bool) -> (lines: [String], rects: [CGRect]) {
        let emPts = pts.map { EmMermaidPoint(x: $0.x, y: $0.y) }
        let res = emMermaidClassCardinalityCandidates(text: text, pts: emPts, atEnd: atEnd)
        return (res.lines, res.rects.map { CGRect(x: $0.x, y: $0.y, width: $0.width, height: $0.height) })
    }
}

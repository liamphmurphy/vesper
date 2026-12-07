import CoreGraphics
import Foundation
import VesperClient

/// Thin Swift adapter over Rust `scenes/embeds/mermaid/class_diagram.rs`.
struct MermaidClass {
    typealias Member = EmClassMember
    typealias Box = EmClassBox
    typealias End = EmClassEnd
    typealias Relation = EmClassRelation

    var boxes: [String: Box] = [:]
    var relations: [Relation] = []

    static func parse(_ doc: MermaidSource) throws(NativeMermaidError) -> MermaidClass {
        let parsed: EmClassParsed
        do {
            parsed = try emMermaidParseClass(doc: doc)
        } catch let e as EmMermaidError {
            throw NativeMermaidError(e)
        } catch {
            throw .syntax(line: Int(doc.headerLine), message: "failed to parse class diagram")
        }
        return MermaidClass(
            boxes: Dictionary(parsed.boxes.map { ($0.id, $0) }, uniquingKeysWith: { _, new in new }),
            relations: parsed.relations
        )
    }

    static func member(_ raw: String) -> Member {
        emMermaidClassMember(raw: raw)
    }

    static func cardinalityCandidates(_ text: String, at pts: [CGPoint], atEnd: Bool) -> (lines: [String], rects: [CGRect]) {
        let emPts = pts.map { EmMermaidPoint(x: $0.x, y: $0.y) }
        let res = emMermaidClassCardinalityCandidates(text: text, pts: emPts, atEnd: atEnd)
        return (res.lines, res.rects.map { CGRect(x: $0.x, y: $0.y, width: $0.width, height: $0.height) })
    }
}

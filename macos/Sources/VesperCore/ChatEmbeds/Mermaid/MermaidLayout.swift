import Foundation
import VesperClient

typealias MermaidGraphInput = EmGraphInput
typealias MermaidGraphLayout = EmGraphLayout

enum MermaidLayered {
    static func layout(_ g: EmGraphInput, diagram: String) throws(NativeMermaidError) -> EmGraphLayout {
        do {
            return try emMermaidLayoutGraph(input: g, diagram: diagram)
        } catch let e as EmMermaidError {
            throw NativeMermaidError(e)
        } catch {
            throw .unsupportedDiagram(diagram)
        }
    }
}

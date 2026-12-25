import Foundation
import VesperClient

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

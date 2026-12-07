import CoreGraphics
import Foundation
import VesperClient

/// Why a mermaid fence can't be drawn natively. The chat shows the fence's code for every case.
public enum NativeMermaidError: Error, Equatable, Sendable {
    /// A diagram type the native renderer doesn't draw (journey, mindmap, gitGraph, …), named by the
    /// fence's first word. Also used when the bundled graph layout can't run, since the chat's
    /// fallback (show the code) is the same.
    case unsupportedDiagram(String)
    /// The source doesn't parse. `line` is 1-based in the fence as written, front matter included.
    case syntax(line: Int, message: String)
    /// Longer than `NativeMermaid.maxSource`, or more nodes, edges or rows than a chat
    /// diagram can sensibly lay out.
    case tooLarge

    init(_ em: EmMermaidError) {
        switch em {
        case .UnsupportedDiagram(let keyword): self = .unsupportedDiagram(keyword)
        case .Syntax(let line, let message): self = .syntax(line: Int(line), message: message)
        case .TooLarge: self = .tooLarge
        }
    }
}

/// Mermaid diagrams drawn without WebKit: parsing, shape geometry, and profile-v1 SVG emission
/// live in Rust (`vesper-client`); graph-shaped diagrams run `MermaidLayered.layout` in between.
public enum NativeMermaid {
    static let maxNodes = 400
    static let maxEdges = 800
    static let maxRows = 600
    public static let maxSource = 20_000

    /// The diagram as an SVG string sized to its content.
    public static func svg(_ source: String, palette: VizPalette) throws(NativeMermaidError) -> String {
        try render(source, palette: palette).svg
    }

    /// The SVG and what was drawn, for tests.
    static func render(_ source: String, palette: VizPalette) throws(NativeMermaidError) -> MermaidDrawing {
        let plan: EmMermaidPlan
        do {
            plan = try emMermaidPlan(source: source, palette: palette)
        } catch let e as EmMermaidError {
            throw NativeMermaidError(e)
        } catch {
            throw .unsupportedDiagram("")
        }
        switch plan {
        case .direct(let drawing):
            return drawing
        case .layered(let diagram, let emInput):
            let laid = try MermaidLayered.layout(emInput, diagram: diagram)
            do {
                return try emMermaidRenderLayered(source: source, palette: palette, layout: laid)
            } catch let e as EmMermaidError {
                throw NativeMermaidError(e)
            } catch {
                throw .unsupportedDiagram(diagram)
            }
        }
    }
}

/// A rendered diagram: the SVG plus the frames of its nodes and the text it drew, which tests use
/// to check that boxes don't overlap and every label made it in.
typealias MermaidDrawing = EmMermaidDrawing

/// One statement line of a fence with its 1-based line number in the original source.
typealias MermaidLine = EmMermaidLine

/// A fence split into its diagram keyword, header remainder and statement lines, with front matter
/// (`---\ntitle: …\n---`), `%%{init}%%` directives and `%%` comments removed.
typealias MermaidSource = EmMermaidSource

extension MermaidSource {
    init(_ source: String) throws(NativeMermaidError) {
        do {
            self = try emMermaidParseSource(source: source)
        } catch let e as EmMermaidError {
            throw NativeMermaidError(e)
        } catch {
            throw .syntax(line: 1, message: "failed to parse diagram")
        }
    }
}

/// The palette mapped the way the web themed mermaid.js (its "base" theme's variables), so native
/// diagrams keep the colours chat diagrams have always had.
typealias MermaidTheme = EmMermaidTheme

extension MermaidTheme {
    init(_ p: VizPalette) {
        self = emMermaidTheme(palette: p)
    }

    func series(_ i: Int) -> String { series[((i % series.count) + series.count) % series.count] }
}

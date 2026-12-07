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
            plan = try emMermaidPlan(source: source, palette: palette.emValue)
        } catch let e as EmMermaidError {
            throw NativeMermaidError(e)
        } catch {
            throw .unsupportedDiagram("")
        }
        switch plan {
        case .direct(let drawing):
            return MermaidDrawing(drawing)
        case .layered(let diagram, let emInput):
            let input = MermaidGraphInput(emInput)
            let laid = try MermaidLayered.layout(input, diagram: diagram)
            let emLayout = EmGraphLayout(laid)
            do {
                return MermaidDrawing(try emMermaidRenderLayered(source: source, palette: palette.emValue, layout: emLayout))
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
struct MermaidDrawing {
    var svg: String
    var nodeFrames: [CGRect] = []
    var texts: [String] = []

    init(svg: String, nodeFrames: [CGRect] = [], texts: [String] = []) {
        self.svg = svg
        self.nodeFrames = nodeFrames
        self.texts = texts
    }

    init(_ em: EmMermaidDrawing) {
        self.svg = em.svg
        self.nodeFrames = em.nodeFrames.map { CGRect(x: $0.x, y: $0.y, width: $0.width, height: $0.height) }
        self.texts = em.texts
    }
}

/// One statement line of a fence with its 1-based line number in the original source.
struct MermaidLine {
    let number: Int
    let text: String
}

/// A fence split into its diagram keyword, header remainder and statement lines, with front matter
/// (`---\ntitle: …\n---`), `%%{init}%%` directives and `%%` comments removed.
struct MermaidSource {
    let keyword: String
    let headerRest: String
    let headerLine: Int
    let lines: [MermaidLine]
    let title: String?
    let emSource: EmMermaidSource

    init(_ source: String) throws(NativeMermaidError) {
        let parsed: EmMermaidSource
        do {
            parsed = try emMermaidParseSource(source: source)
        } catch let e as EmMermaidError {
            throw NativeMermaidError(e)
        } catch {
            throw .syntax(line: 1, message: "failed to parse diagram")
        }
        self.emSource = parsed
        self.keyword = parsed.keyword
        self.headerRest = parsed.headerRest
        self.headerLine = Int(parsed.headerLine)
        self.lines = parsed.lines.map { MermaidLine(number: Int($0.number), text: $0.text) }
        self.title = parsed.title
    }
}

/// The palette mapped the way the web themed mermaid.js (its "base" theme's variables), so native
/// diagrams keep the colours chat diagrams have always had.
struct MermaidTheme {
    let background: String
    let nodeFill: String
    let nodeStroke: String
    let text: String
    let muted: String
    let line: String
    let grid: String
    let clusterFill: String
    let clusterStroke: String
    let edgeLabelBackground: String
    let noteFill: String
    let noteStroke: String
    let series: [String]
    let isDark: Bool

    init(_ p: VizPalette) {
        let em = emMermaidTheme(palette: p.emValue)
        background = em.background
        nodeFill = em.nodeFill
        nodeStroke = em.nodeStroke
        text = em.text
        muted = em.muted
        line = em.line
        grid = em.grid
        clusterFill = em.clusterFill
        clusterStroke = em.clusterStroke
        edgeLabelBackground = em.edgeLabelBackground
        noteFill = em.noteFill
        noteStroke = em.noteStroke
        series = em.series
        isDark = em.isDark
    }

    func series(_ i: Int) -> String { series[((i % series.count) + series.count) % series.count] }
}

// MARK: - Rust FFI Layout Bridges

private extension MermaidGraphInput.Direction {
    init(_ em: EmGraphDirection) {
        switch em {
        case .down: self = .down
        case .up: self = .up
        case .right: self = .right
        case .left: self = .left
        }
    }
}

private extension MermaidGraphInput {
    init(_ em: EmGraphInput) {
        self.init(
            direction: Direction(em.direction),
            nodes: em.nodes.map {
                Node(id: $0.id, size: CGSize(width: $0.size.width, height: $0.size.height), parent: $0.parent, seq: Int($0.seq))
            },
            clusters: em.clusters.map {
                Cluster(id: $0.id, parent: $0.parent, header: $0.header, minWidth: $0.minWidth, seq: Int($0.seq))
            },
            edges: em.edges.map {
                Edge(id: $0.id, source: $0.source, target: $0.target, label: $0.label.map { CGSize(width: $0.width, height: $0.height) })
            },
            nodeSpacing: em.nodeSpacing,
            layerSpacing: em.layerSpacing
        )
    }
}

private extension EmGraphLayout {
    init(_ laid: MermaidGraphLayout) {
        self.init(
            nodes: laid.nodes.map {
                EmLayoutRectEntry(id: $0.key, rect: EmMermaidRect(x: $0.value.minX, y: $0.value.minY, width: $0.value.width, height: $0.value.height))
            },
            clusters: laid.clusters.map {
                EmLayoutRectEntry(id: $0.key, rect: EmMermaidRect(x: $0.value.minX, y: $0.value.minY, width: $0.value.width, height: $0.value.height))
            },
            edges: laid.edges.map {
                EmLayoutEdgeEntry(id: $0.key, points: $0.value.map { EmMermaidPoint(x: $0.x, y: $0.y) })
            },
            labels: laid.labels.map {
                EmLayoutRectEntry(id: $0.key, rect: EmMermaidRect(x: $0.value.minX, y: $0.value.minY, width: $0.value.width, height: $0.value.height))
            },
            size: EmMermaidSize(width: laid.size.width, height: laid.size.height)
        )
    }
}

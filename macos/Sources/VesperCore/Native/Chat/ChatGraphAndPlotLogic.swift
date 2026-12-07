import CoreGraphics
import Foundation
import VesperClient

// MARK: - Relationship Graph Block (LAZYAGENTS-326)

public struct ChatGraphNode: Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var label: String
    public var group: String?
    public var size: Double

    public init(id: String, label: String, group: String? = nil, size: Double = 1.0) {
        self.id = id
        self.label = label
        self.group = group
        self.size = size
    }
}

public struct ChatGraphEdge: Sendable, Equatable, Hashable, Identifiable {
    public var id: Int
    public var from: String
    public var to: String
    public var label: String?
    public var directed: Bool

    public init(id: Int, from: String, to: String, label: String? = nil, directed: Bool = false) {
        self.id = id
        self.from = from
        self.to = to
        self.label = label
        self.directed = directed
    }
}

public struct ChatGraphPosition: Sendable, Equatable {
    public var x: Double
    public var y: Double

    public init(x: Double, y: Double) {
        self.x = x
        self.y = y
    }
}

public struct ChatGraphSpec: Sendable, Equatable, Hashable {
    public static let maxNodes = 80
    public static let maxEdges = 250

    public var title: String?
    public var subtitle: String?
    public var nodes: [ChatGraphNode]
    public var edges: [ChatGraphEdge]
    public var groups: [String]

    public init(
        title: String? = nil,
        subtitle: String? = nil,
        nodes: [ChatGraphNode],
        edges: [ChatGraphEdge],
        groups: [String]
    ) {
        self.title = title
        self.subtitle = subtitle
        self.nodes = nodes
        self.edges = edges
        self.groups = groups
    }

    public static func isGraphFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "graph"
    }

    /// Parsed by the Rust core (`rich_blocks/graphs/graph.rs`); the layout below stays here.
    public static func parse(_ code: String) -> Result<ChatGraphSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbGraph(source: code) }, map: { graph in
            ChatGraphSpec(
                title: graph.title,
                subtitle: graph.subtitle,
                nodes: graph.nodes.map { ChatGraphNode(id: $0.id, label: $0.label, group: $0.group, size: $0.size) },
                edges: graph.edges.map {
                    ChatGraphEdge(id: Int($0.id), from: $0.from, to: $0.to, label: $0.label, directed: $0.directed)
                },
                groups: graph.groups
            )
        })
    }

    public func neighbors(of nodeID: String) -> Set<String> {
        var out: Set<String> = [nodeID]
        for edge in edges {
            if edge.from == nodeID { out.insert(edge.to) }
            if edge.to == nodeID { out.insert(edge.from) }
        }
        return out
    }

    /// Deterministic force-directed layout with label-clearance collision resolution so a 40-node
    /// graph renders cleanly without overlapping labels at default zoom.
    public func computeLayout(width: Double = 720, height: Double = 460, iterations: Int = 140) -> [String: ChatGraphPosition] {
        let n = nodes.count
        guard n > 0 else { return [:] }
        if n == 1 {
            return [nodes[0].id: ChatGraphPosition(x: width / 2, y: height / 2)]
        }

        // Golden-angle spiral initial placement (deterministic & well-spaced)
        var xs = Array(repeating: 0.0, count: n)
        var ys = Array(repeating: 0.0, count: n)
        let cx = width / 2
        let cy = height / 2
        let maxR = min(width, height) * 0.42
        let goldenAngle = Double.pi * (3.0 - sqrt(5.0))
        for i in 0..<n {
            let r = maxR * sqrt(Double(i + 1) / Double(n))
            let theta = Double(i) * goldenAngle
            xs[i] = cx + r * cos(theta)
            ys[i] = cy + r * sin(theta)
        }

        var indexByID: [String: Int] = [:]
        for (i, node) in nodes.enumerated() { indexByID[node.id] = i }
        let edgePairs: [(Int, Int)] = edges.compactMap { e in
            guard let u = indexByID[e.from], let v = indexByID[e.to], u != v else { return nil }
            return (u, v)
        }

        // Scale virtual canvas area gently with node count so dense graphs stay legible.
        let area = max(width * height, Double(n) * 6_400)
        let k = sqrt(area / Double(n))
        let minLabelSepX = 68.0
        let minLabelSepY = 30.0

        var dispX = Array(repeating: 0.0, count: n)
        var dispY = Array(repeating: 0.0, count: n)
        var temp = min(width, height) * 0.14

        for _ in 0..<iterations {
            for i in 0..<n { dispX[i] = 0; dispY[i] = 0 }

            // Pairwise repulsion
            for i in 0..<n {
                for j in (i + 1)..<n {
                    let dx = xs[i] - xs[j]
                    let dy = ys[i] - ys[j]
                    let dist = max(sqrt(dx * dx + dy * dy), 0.01)
                    let force = (k * k) / dist
                    let fx = (dx / dist) * force
                    let fy = (dy / dist) * force
                    dispX[i] += fx; dispY[i] += fy
                    dispX[j] -= fx; dispY[j] -= fy
                }
            }

            // Spring attraction along edges
            for (u, v) in edgePairs {
                let dx = xs[u] - xs[v]
                let dy = ys[u] - ys[v]
                let dist = max(sqrt(dx * dx + dy * dy), 0.01)
                let force = (dist * dist) / k
                let fx = (dx / dist) * force * 0.7
                let fy = (dy / dist) * force * 0.7
                dispX[u] -= fx; dispY[u] -= fy
                dispX[v] += fx; dispY[v] += fy
            }

            // Gentle gravity toward center
            for i in 0..<n {
                dispX[i] += (cx - xs[i]) * 0.08
                dispY[i] += (cy - ys[i]) * 0.08
            }

            for i in 0..<n {
                let len = max(sqrt(dispX[i] * dispX[i] + dispY[i] * dispY[i]), 0.01)
                let step = min(len, temp)
                xs[i] += (dispX[i] / len) * step
                ys[i] += (dispY[i] / len) * step
            }

            temp *= 0.965
        }

        // Dedicated label-box collision resolution pass so node labels never overlap.
        for _ in 0..<45 {
            var moved = false
            for i in 0..<n {
                for j in (i + 1)..<n {
                    let dx = xs[j] - xs[i]
                    let dy = ys[j] - ys[i]
                    let overlapX = minLabelSepX - abs(dx)
                    let overlapY = minLabelSepY - abs(dy)
                    if overlapX > 0 && overlapY > 0 {
                        moved = true
                        if overlapX < overlapY {
                            let push = (overlapX / 2.0) + 1.0
                            let sign = dx >= 0 ? 1.0 : -1.0
                            xs[i] -= sign * push
                            xs[j] += sign * push
                        } else {
                            let push = (overlapY / 2.0) + 1.0
                            let sign = dy >= 0 ? 1.0 : -1.0
                            ys[i] -= sign * push
                            ys[j] += sign * push
                        }
                    }
                }
            }
            if !moved { break }
        }

        // Normalize into padded viewport preserving aspect ratio and label spacing.
        let minX = xs.min() ?? 0
        let maxX = xs.max() ?? width
        let minY = ys.min() ?? 0
        let maxY = ys.max() ?? height
        let spanX = max(maxX - minX, 1)
        let spanY = max(maxY - minY, 1)
        let padX = 56.0
        let padY = 34.0
        let targetW = max(width - padX * 2, spanX)
        let targetH = max(height - padY * 2, spanY)
        let scale = min(1.0, min(targetW / spanX, targetH / spanY))
        let offsetX = (width - spanX * scale) / 2 - minX * scale
        let offsetY = (height - spanY * scale) / 2 - minY * scale

        var result: [String: ChatGraphPosition] = [:]
        for (i, node) in nodes.enumerated() {
            result[node.id] = ChatGraphPosition(x: xs[i] * scale + offsetX, y: ys[i] * scale + offsetY)
        }
        return result
    }
}

// MARK: - Math Function Plotter (LAZYAGENTS-327)

public indirect enum MathAST: Sendable, Equatable, Hashable {
    case number(Double)
    case variable(String)
    case unaryMinus(MathAST)
    case binary(op: MathBinaryOp, MathAST, MathAST)
    case call(name: String, args: [MathAST])

    public func evaluate(variables: [String: Double]) -> Double {
        switch self {
        case .number(let n):
            return n
        case .variable(let name):
            switch name.lowercased() {
            case "pi", "π": return Double.pi
            case "e": return M_E
            case "tau": return Double.pi * 2
            default: return variables[name] ?? variables[name.lowercased()] ?? .nan
            }
        case .unaryMinus(let inner):
            return -inner.evaluate(variables: variables)
        case .binary(let op, let lhs, let rhs):
            let l = lhs.evaluate(variables: variables)
            let r = rhs.evaluate(variables: variables)
            switch op {
            case .add: return l + r
            case .sub: return l - r
            case .mul: return l * r
            case .div: return r == 0 ? .nan : l / r
            case .pow: return Foundation.pow(l, r)
            }
        case .call(let name, let args):
            let vals = args.map { $0.evaluate(variables: variables) }
            guard let a = vals.first else { return .nan }
            switch name.lowercased() {
            case "sin": return Foundation.sin(a)
            case "cos": return Foundation.cos(a)
            case "tan": return Foundation.tan(a)
            case "asin": return Foundation.asin(a)
            case "acos": return Foundation.acos(a)
            case "atan": return Foundation.atan(a)
            case "sinh": return Foundation.sinh(a)
            case "cosh": return Foundation.cosh(a)
            case "tanh": return Foundation.tanh(a)
            case "sqrt": return a < 0 ? .nan : Foundation.sqrt(a)
            case "abs": return abs(a)
            case "ln": return a <= 0 ? .nan : Foundation.log(a)
            case "log", "log10": return a <= 0 ? .nan : Foundation.log10(a)
            case "log2": return a <= 0 ? .nan : Foundation.log2(a)
            case "exp": return Foundation.exp(a)
            case "floor": return Foundation.floor(a)
            case "ceil": return Foundation.ceil(a)
            case "round": return Foundation.round(a)
            case "sign": return a > 0 ? 1 : (a < 0 ? -1 : 0)
            case "min": return vals.count >= 2 ? Swift.min(vals[0], vals[1]) : .nan
            case "max": return vals.count >= 2 ? Swift.max(vals[0], vals[1]) : .nan
            default: return .nan
            }
        }
    }
}

public enum MathBinaryOp: String, Sendable, Equatable, Hashable {
    case add = "+"
    case sub = "-"
    case mul = "*"
    case div = "/"
    case pow = "^"
}

/// Safe recursive-descent math expression parser, in the Rust core
/// (`rich_blocks/graphs/math.rs`). It only builds a tree and never executes anything; the tree is
/// evaluated here, per sample, by `MathAST.evaluate`.
public enum MathExpressionParser {
    public static func parse(_ source: String) -> Result<MathAST, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbMathExpression(source: source) }, map: ast(from:))
    }

    /// Rebuilds the recursive tree from the Rust arena. A node's children always come before it
    /// in the arena, so one pass in order has every child built when its parent needs it.
    static func ast(from expr: RbMathExpression) -> MathAST {
        var built: [MathAST] = []
        built.reserveCapacity(expr.nodes.count)
        for node in expr.nodes {
            switch node {
            case .number(let value):
                built.append(.number(value))
            case .variable(let name):
                built.append(.variable(name))
            case .unaryMinus(let operand):
                built.append(.unaryMinus(built[Int(operand)]))
            case .binary(let op, let lhs, let rhs):
                built.append(.binary(op: binaryOp(op), built[Int(lhs)], built[Int(rhs)]))
            case .call(let name, let args):
                built.append(.call(name: name, args: args.map { built[Int($0)] }))
            }
        }
        return built[Int(expr.root)]
    }

    private static func binaryOp(_ op: RbMathBinaryOp) -> MathBinaryOp {
        switch op {
        case .add: return .add
        case .sub: return .sub
        case .mul: return .mul
        case .div: return .div
        case .pow: return .pow
        }
    }
}

public struct ChatPlotFunction: Sendable, Equatable, Hashable, Identifiable {
    public var id: Int
    public var expr: String
    public var label: String
    public var ast: MathAST?
    public var error: String?

    public init(id: Int, expr: String, label: String, ast: MathAST?, error: String?) {
        self.id = id
        self.expr = expr
        self.label = label
        self.ast = ast
        self.error = error
    }
}

public struct ChatPlotParameter: Sendable, Equatable, Hashable, Identifiable {
    public var id: String { name }
    public var name: String
    public var value: Double
    public var min: Double
    public var max: Double
    public var step: Double

    public init(name: String, value: Double, min: Double, max: Double, step: Double) {
        self.name = name
        self.value = value
        self.min = min
        self.max = max
        self.step = step
    }
}

public struct ChatPlotSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var subtitle: String?
    public var xMin: Double
    public var xMax: Double
    public var yMin: Double?
    public var yMax: Double?
    public var functions: [ChatPlotFunction]
    public var parameters: [ChatPlotParameter]

    public init(
        title: String? = nil,
        subtitle: String? = nil,
        xMin: Double,
        xMax: Double,
        yMin: Double? = nil,
        yMax: Double? = nil,
        functions: [ChatPlotFunction],
        parameters: [ChatPlotParameter] = []
    ) {
        self.title = title
        self.subtitle = subtitle
        self.xMin = xMin
        self.xMax = xMax
        self.yMin = yMin
        self.yMax = yMax
        self.functions = functions
        self.parameters = parameters
    }

    public static func isPlotFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "plot"
    }

    /// Parsed by the Rust core (`rich_blocks/graphs/plot.rs`), expressions included.
    public static func parse(_ code: String) -> Result<ChatPlotSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbPlot(source: code) }, map: { plot in
            ChatPlotSpec(
                title: plot.title,
                subtitle: plot.subtitle,
                xMin: plot.xMin,
                xMax: plot.xMax,
                yMin: plot.yMin,
                yMax: plot.yMax,
                functions: plot.functions.map {
                    ChatPlotFunction(
                        id: Int($0.id),
                        expr: $0.expr,
                        label: $0.label,
                        ast: $0.ast.map(MathExpressionParser.ast(from:)),
                        error: $0.error
                    )
                },
                parameters: plot.parameters.map {
                    ChatPlotParameter(name: $0.name, value: $0.value, min: $0.min, max: $0.max, step: $0.step)
                }
            )
        })
    }
}

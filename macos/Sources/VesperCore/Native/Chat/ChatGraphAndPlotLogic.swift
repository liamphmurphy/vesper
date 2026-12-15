import CoreGraphics
import Foundation
import VesperClient

// MARK: - Relationship Graph Block (LAZYAGENTS-326)

public typealias ChatGraphNode = RbGraphNode

extension RbGraphNode: Identifiable {
    public init(id: String, label: String) {
        self.init(id: id, label: label, group: nil, size: 1.0)
    }
}

public typealias ChatGraphEdge = RbGraphEdge

extension RbGraphEdge: Identifiable {
    public init(id: Int, from: String, to: String, label: String? = nil, directed: Bool = false) {
        self.init(id: UInt32(clamping: id), from: from, to: to, label: label, directed: directed)
    }
}


public typealias ChatGraphSpec = RbGraphSpec
public typealias ChatGraphPosition = CcChatGraphPosition

extension RbGraphSpec {
    public static let maxNodes = 80
    public static let maxEdges = 250

    public init(nodes: [ChatGraphNode], edges: [ChatGraphEdge], groups: [String]) {
        self.init(title: nil, subtitle: nil, nodes: nodes, edges: edges, groups: groups)
    }

    public static func isGraphFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "graph"
    }

    /// Parsed by the Rust core (`rich_blocks/graphs/graph.rs`); laid out by `ccChatGraphLayout`.
    public static func parse(_ code: String) -> Result<ChatGraphSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbGraph(source: code) }, map: { $0 })
    }

    public func neighbors(of nodeID: String) -> Set<String> {
        var out: Set<String> = [nodeID]
        for edge in edges {
            if edge.from == nodeID { out.insert(edge.to) }
            if edge.to == nodeID { out.insert(edge.from) }
        }
        return out
    }
}

// MARK: - Math Function Plotter (LAZYAGENTS-327)

public typealias MathBinaryOp = RbMathBinaryOp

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
                built.append(.binary(op: op, built[Int(lhs)], built[Int(rhs)]))
            case .call(let name, let args):
                built.append(.call(name: name, args: args.map { built[Int($0)] }))
            }
        }
        return built[Int(expr.root)]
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

public typealias ChatPlotParameter = RbPlotParameter

extension RbPlotParameter: Identifiable {
    public var id: String { name }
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
        RustRichBlock.parse({ try parseRbPlot(source: code) }) { plot in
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
                parameters: plot.parameters
            )
        }
    }
}

import Foundation
import VesperClient

/// A small, order-preserving XML tree for mockup SVGs, shared by the profile validator, the
/// native renderer and the editor's operations.
///
/// Parsing and serialization live in the Rust client core (`rust/vesper-client`,
/// `scenes::mockup_svg::tree`); this file adapts the flat-arena `MsTree` onto `MockupSVGTree`.
public struct MockupSVGAttribute: Equatable, Sendable {
    public var name: String
    public var value: String

    public init(name: String, value: String) {
        self.name = name
        self.value = value
    }
}

public struct MockupSVGNode: Equatable, Sendable {
    public enum Kind: Equatable, Sendable {
        case element
        case text
        case comment
        case cdata
    }

    public var kind: Kind
    /// The qualified element name as written (`svg`, `rect`), empty for non-elements.
    public var name: String
    public var attributes: [MockupSVGAttribute]
    public var children: [MockupSVGNode]
    /// The decoded content of a text, comment or CDATA node.
    public var text: String

    public init(element name: String, attributes: [MockupSVGAttribute] = [], children: [MockupSVGNode] = []) {
        self.kind = .element
        self.name = name
        self.attributes = attributes
        self.children = children
        self.text = ""
    }

    public static func text(_ value: String) -> MockupSVGNode {
        var n = MockupSVGNode(element: "")
        n.kind = .text
        n.text = value
        return n
    }

    public static func comment(_ value: String) -> MockupSVGNode {
        var n = MockupSVGNode(element: "")
        n.kind = .comment
        n.text = value
        return n
    }

    public static func cdata(_ value: String) -> MockupSVGNode {
        var n = MockupSVGNode(element: "")
        n.kind = .cdata
        n.text = value
        return n
    }

    public var isElement: Bool { kind == .element }

    /// The element name without a namespace prefix.
    public var localName: String {
        guard let colon = name.lastIndex(of: ":") else { return name }
        return String(name[name.index(after: colon)...])
    }

    public func attribute(_ name: String) -> String? {
        attributes.first { $0.name == name }?.value
    }

    /// Sets, replaces in place (keeping its position) or, with `nil`, removes an attribute.
    public mutating func setAttribute(_ name: String, _ value: String?) {
        if let i = attributes.firstIndex(where: { $0.name == name }) {
            if let value { attributes[i].value = value } else { attributes.remove(at: i) }
        } else if let value {
            attributes.append(MockupSVGAttribute(name: name, value: value))
        }
    }

    /// The concatenated text of this node and its descendants.
    public var textContent: String {
        switch kind {
        case .text, .cdata: return text
        case .comment: return ""
        case .element: return children.map(\.textContent).joined()
        }
    }

    public var elementChildren: [MockupSVGNode] { children.filter(\.isElement) }
}

public struct MockupSVGParseError: Error, Equatable, Sendable, CustomStringConvertible {
    public let message: String
    public let line: Int

    public var description: String { "line \(line): \(message)" }
}

public struct MockupSVGTree: Equatable, Sendable {
    /// Nodes before the root element (the `<?xml ?>` declaration is kept separately).
    public var leading: [MockupSVGNode]
    public var root: MockupSVGNode
    /// Nodes after the root element.
    public var trailing: [MockupSVGNode]
    /// The `<?xml …?>` declaration's content, when the source had one.
    public var declaration: String?

    public init(root: MockupSVGNode, leading: [MockupSVGNode] = [], trailing: [MockupSVGNode] = [], declaration: String? = nil) {
        self.root = root
        self.leading = leading
        self.trailing = trailing
        self.declaration = declaration
    }

    public static func parse(_ source: String) throws(MockupSVGParseError) -> MockupSVGTree {
        do {
            return MockupSVGTree(ms: try msParseTree(source: source))
        } catch let MsError.Parse(message, line) {
            throw MockupSVGParseError(message: message, line: Int(line))
        } catch {
            throw MockupSVGParseError(message: String(describing: error), line: 1)
        }
    }

    public func serialized() -> String {
        msSerializeTree(tree: toMsTree())
    }

    // MARK: Rust arena conversion

    init(ms: MsTree) {
        func build(_ id: UInt32) -> MockupSVGNode {
            let raw = ms.nodes[Int(id)]
            let kind: MockupSVGNode.Kind = switch raw.kind {
            case .element: .element
            case .text: .text
            case .comment: .comment
            case .cdata: .cdata
            }
            var node = MockupSVGNode(
                element: raw.name,
                attributes: raw.attributes.map { MockupSVGAttribute(name: $0.name, value: $0.value) },
                children: raw.children.map(build)
            )
            node.kind = kind
            node.text = raw.text
            return node
        }
        self.leading = ms.leading.map(build)
        self.root = build(ms.root)
        self.trailing = ms.trailing.map(build)
        self.declaration = ms.declaration
    }

    func toMsTree() -> MsTree {
        var nodes: [MsNode] = []
        func push(_ n: MockupSVGNode) -> UInt32 {
            let idx = UInt32(nodes.count)
            let kind: MsNodeKind = switch n.kind {
            case .element: .element
            case .text: .text
            case .comment: .comment
            case .cdata: .cdata
            }
            nodes.append(MsNode(
                kind: kind,
                name: n.name,
                attributes: n.attributes.map { MsAttribute(name: $0.name, value: $0.value) },
                children: [],
                text: n.text
            ))
            let childIds = n.children.map(push)
            nodes[Int(idx)].children = childIds
            return idx
        }
        let leadingIds = leading.map(push)
        let rootId = push(root)
        let trailingIds = trailing.map(push)
        return MsTree(
            nodes: nodes,
            root: rootId,
            leading: leadingIds,
            trailing: trailingIds,
            declaration: declaration
        )
    }

    // MARK: Paths
    //
    // A path names an element by its child indices from the root, joined with ".": "" is the root,
    // "3" its fourth child node, "3.1" that node's second child. Indices count every child node,
    // text and comments included, so a path stays valid while only attributes change.

    public static func childPath(_ parent: String, _ index: Int) -> String {
        parent.isEmpty ? String(index) : "\(parent).\(index)"
    }

    public static func indices(of path: String) -> [Int]? {
        if path.isEmpty { return [] }
        var out: [Int] = []
        for seg in path.split(separator: ".", omittingEmptySubsequences: false) {
            guard let i = Int(seg), i >= 0 else { return nil }
            out.append(i)
        }
        return out
    }

    public static func parentPath(of path: String) -> String? {
        guard !path.isEmpty else { return nil }
        guard let dot = path.lastIndex(of: ".") else { return "" }
        return String(path[..<dot])
    }

    public func node(at path: String) -> MockupSVGNode? {
        guard let idx = Self.indices(of: path) else { return nil }
        var n = root
        for i in idx {
            guard n.children.indices.contains(i) else { return nil }
            n = n.children[i]
        }
        return n
    }

    /// Applies `body` to the node at `path`; returns false when there is none.
    @discardableResult
    public mutating func update(at path: String, _ body: (inout MockupSVGNode) -> Void) -> Bool {
        guard let idx = Self.indices(of: path) else { return false }
        return Self.update(&root, idx[...], body)
    }

    private static func update(_ node: inout MockupSVGNode, _ idx: ArraySlice<Int>, _ body: (inout MockupSVGNode) -> Void) -> Bool {
        guard let first = idx.first else {
            body(&node)
            return true
        }
        guard node.children.indices.contains(first) else { return false }
        return update(&node.children[first], idx.dropFirst(), body)
    }

    /// Every element's path in document order, the root ("") first.
    public func elementPaths() -> [String] {
        var out: [String] = []
        func walk(_ n: MockupSVGNode, _ path: String) {
            out.append(path)
            for (i, c) in n.children.enumerated() where c.isElement {
                walk(c, Self.childPath(path, i))
            }
        }
        walk(root, "")
        return out
    }
}

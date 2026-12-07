import CoreGraphics
import Foundation
import VesperClient

// MARK: - Design Tree Edits & Hit Testing (thin Swift adapters over rust/vesper-client)

public struct DesignFound: Sendable {
    public var node: DesignNode
    public var parentId: String?
    public var pageId: String
    public var index: Int
    public var depth: Int
}

public struct DesignDevicePreset: Sendable, Equatable, Identifiable {
    public let id: String
    public let label: String
    public let w: Double
    public let h: Double
}

public enum DesignEditLogic: Sendable {
    public static let presets: [DesignDevicePreset] = dsDevicePresets().map {
        DesignDevicePreset(id: $0.id, label: $0.label, w: $0.w, h: $0.h)
    }

    public static func find(_ d: DesignDocument, id: String) -> DesignFound? {
        guard let dj = dsEncodeJSON(d),
              let hit = dsFindNode(designJson: dj, id: id),
              let node = dsDecodeJSON(DesignNode.self, from: hit.nodeJson) else {
            return nil
        }
        return DesignFound(
            node: node,
            parentId: hit.parentId,
            pageId: hit.pageId,
            index: Int(hit.index),
            depth: Int(hit.depth)
        )
    }

    public static func ancestors(_ d: DesignDocument, id: String) -> [DesignNode] {
        guard let dj = dsEncodeJSON(d) else { return [] }
        return dsAncestors(designJson: dj, id: id).compactMap { dsDecodeJSON(DesignNode.self, from: $0) }
    }

    public static func mapTree(_ d: DesignDocument, _ fn: (DesignNode) -> DesignNode?) -> DesignDocument {
        func mapList(_ list: [DesignNode]) -> [DesignNode] {
            var out: [DesignNode] = []
            for n in list {
                guard var m = fn(n) else { continue }
                if let ch = m.children { m.children = mapList(ch) }
                out.append(m)
            }
            return out
        }
        var out = d
        for i in out.pages.indices { out.pages[i].children = mapList(out.pages[i].children) }
        return out
    }

    public static func mapNode(_ d: DesignDocument, id: String, _ fn: (DesignNode) -> DesignNode) -> DesignDocument {
        mapTree(d) { $0.id == id ? fn($0) : $0 }
    }

    public static func mapPage(_ d: DesignDocument, pageId: String, _ fn: (DesignPage) -> DesignPage) -> DesignDocument {
        var out = d
        for i in out.pages.indices where out.pages[i].id == pageId { out.pages[i] = fn(out.pages[i]) }
        return out
    }

    public static func subtreeIds(_ n: DesignNode) -> Set<String> {
        var ids: Set<String> = [n.id]
        for c in n.children ?? [] { ids.formUnion(subtreeIds(c)) }
        return ids
    }

    public static func removeNodes(_ d: DesignDocument, ids: Set<String>) -> DesignDocument {
        guard let dj = dsEncodeJSON(d),
              let out = try? dsRemoveNodes(designJson: dj, ids: Array(ids)),
              let decoded = dsDecodeJSON(DesignDocument.self, from: out) else {
            return d
        }
        return decoded
    }

    public static func insertNodes(_ d: DesignDocument, parent: String, nodes: [DesignNode], at index: Int? = nil) -> DesignDocument {
        guard let dj = dsEncodeJSON(d),
              let nj = dsEncodeJSON(nodes),
              let out = try? dsInsertNodes(designJson: dj, parent: parent, nodesJson: nj, index: index.map(Int32.init)),
              let decoded = dsDecodeJSON(DesignDocument.self, from: out) else {
            return d
        }
        return decoded
    }

    public static func cloneFresh(_ n: DesignNode) -> DesignNode {
        guard let nj = dsEncodeJSON(n),
              let out = try? dsCloneFresh(nodeJson: nj),
              let decoded = dsDecodeJSON(DesignNode.self, from: out) else {
            return n
        }
        return decoded
    }

    public static func duplicateNodes(_ d: DesignDocument, ids: [String], offset: Double = 24) -> (design: DesignDocument, ids: [String]) {
        guard let dj = dsEncodeJSON(d),
              let res = try? dsDuplicateNodes(designJson: dj, ids: ids, offset: offset),
              let decoded = dsDecodeJSON(DesignDocument.self, from: res.designJson) else {
            return (d, [])
        }
        return (decoded, res.ids)
    }

    public static func reorder(_ d: DesignDocument, ids: Set<String>, op: SlideZOrder) -> DesignDocument {
        guard let dj = dsEncodeJSON(d),
              let out = try? dsReorderNodes(designJson: dj, ids: Array(ids), op: op.rawValue),
              let decoded = dsDecodeJSON(DesignDocument.self, from: out) else {
            return d
        }
        return decoded
    }

    public static func resizeNode(_ n: DesignNode, to b: DesignBox) -> DesignNode {
        guard let nj = dsEncodeJSON(n),
              let out = try? dsResizeNode(nodeJson: nj, to: b.dsBox),
              let decoded = dsDecodeJSON(DesignNode.self, from: out) else {
            return n
        }
        return decoded
    }

    public static func groupNodes(_ d: DesignDocument, ids: [String]) -> (design: DesignDocument, id: String)? {
        guard let dj = dsEncodeJSON(d),
              let res = dsGroupNodes(designJson: dj, ids: ids),
              let decoded = dsDecodeJSON(DesignDocument.self, from: res.designJson) else {
            return nil
        }
        return (decoded, res.id)
    }

    public static func ungroupNodes(_ d: DesignDocument, ids: [String]) -> (design: DesignDocument, ids: [String]) {
        guard let dj = dsEncodeJSON(d),
              let res = try? dsUngroupNodes(designJson: dj, ids: ids),
              let decoded = dsDecodeJSON(DesignDocument.self, from: res.designJson) else {
            return (d, [])
        }
        return (decoded, res.ids)
    }

    public static func connectNodes(_ d: DesignDocument, from: String, to: String) -> (design: DesignDocument, id: String)? {
        guard let dj = dsEncodeJSON(d),
              let res = dsConnectNodes(designJson: dj, from: from, to: to),
              let decoded = dsDecodeJSON(DesignDocument.self, from: res.designJson) else {
            return nil
        }
        return (decoded, res.id)
    }

    public static func pathFrom(points: [DesignPt], closed: Bool, name: String = "Path") -> DesignNode? {
        guard let json = dsPathFromPoints(points: points.map(\.dsPt), closed: closed, name: name) else {
            return nil
        }
        return dsDecodeJSON(DesignNode.self, from: json)
    }

    public static func plainText(_ ps: [DesignParagraph]) -> String {
        guard let pj = dsEncodeJSON(ps) else { return "" }
        return dsPlainText(paragraphsJson: pj)
    }

    public static func withPlainText(_ ps: [DesignParagraph], text: String) -> [DesignParagraph] {
        guard let pj = dsEncodeJSON(ps),
              let out = try? dsWithPlainText(paragraphsJson: pj, text: text),
              let decoded = dsDecodeJSON([DesignParagraph].self, from: out) else {
            return ps
        }
        return decoded
    }

    public static func labelOf(_ n: DesignNode) -> String {
        guard let nj = dsEncodeJSON(n) else { return n.type.rawValue.capitalized }
        return dsLabelOf(nodeJson: nj)
    }

    public static func newFrame(_ b: DesignBox, preset: String? = nil, name: String = "Frame") -> DesignNode {
        DesignNode(id: DesignSchema.newId(prefix: "n"), type: .frame, name: name, x: b.x, y: b.y, w: b.w, h: b.h, fill: .color("#FFFFFF"), children: [], clip: true, preset: preset)
    }

    public static func newShape(_ shape: String, _ b: DesignBox) -> DesignNode {
        DesignNode(id: DesignSchema.newId(prefix: "n"), type: .shape, name: shape == "ellipse" ? "Ellipse" : "Rectangle", x: b.x, y: b.y, w: b.w, h: b.h, fill: .color("#D9D9E3"), shape: shape)
    }

    public static func newText(x: Double, y: Double, text: String = "Text", size: Double = 16) -> DesignNode {
        DesignNode(id: DesignSchema.newId(prefix: "n"), type: .text, name: "Text", x: x, y: y, w: max(60, Double(text.count) * size * 0.6), h: size * 1.4, sizing: DesignSizing(w: "hug", h: "hug"), paragraphs: [DesignParagraph(runs: [DesignRun(text: text, size: size)])])
    }

    public static func newSticky(x: Double, y: Double, text: String = "", author: String? = nil) -> DesignNode {
        DesignNode(id: DesignSchema.newId(prefix: "n"), type: .sticky, x: x, y: y, w: 200, h: 200, stickyText: text, stickyColor: "yellow", author: author)
    }

    public static func newSection(in design: DesignDocument, _ b: DesignBox, name: String = "Section") -> DesignNode {
        let fill = design.mode == .dark ? "#1B1A27" : "#F6F5FA"
        return DesignNode(id: DesignSchema.newId(prefix: "n"), type: .section, name: name, x: b.x, y: b.y, w: b.w, h: b.h, fill: .color(fill), children: [])
    }
}

// MARK: - Hit Testing

public enum DesignHitTest: Sendable {
    public static func hitPath(page: DesignPage, boxes: [String: DesignBox], x: Double, y: Double, slop: Double = 0) -> [DesignNode] {
        guard let pj = dsEncodeJSON(page) else { return [] }
        let dsBoxes = boxes.mapValues(\.dsBox)
        return dsHitPath(pageJson: pj, boxes: dsBoxes, x: x, y: y, slop: slop).compactMap {
            dsDecodeJSON(DesignNode.self, from: $0)
        }
    }

    public static func pick(path: [DesignNode], selected: [String], deeper: Bool = false, deep: Bool = false) -> DesignNode? {
        guard !path.isEmpty else { return nil }
        if deep { return path.last }
        if deeper, let idx = path.firstIndex(where: { selected.contains($0.id) }) {
            return path[min(idx + 1, path.count - 1)]
        }
        if let sel = path.first(where: { selected.contains($0.id) }) { return sel }
        return path[0].type.isBoard && path.count > 1 ? path[1] : path[0]
    }

    public static func connectTarget(path: [DesignNode]) -> DesignNode? {
        path.reversed().first { $0.type != .section && $0.type != .group } ?? path.last
    }
}

// MARK: - 3-Way Merge (backed by rust/vesper-client)

public enum DesignMergeLogic: Sendable {
    public static func mergeDesigns(base: DesignDocument, mine: DesignDocument, theirs: DesignDocument) -> DesignDocument? {
        guard let bj = dsEncodeJSON(base),
              let mj = dsEncodeJSON(mine),
              let tj = dsEncodeJSON(theirs),
              let out = dsMergeDesigns(baseJson: bj, mineJson: mj, theirsJson: tj) else {
            return nil
        }
        return dsDecodeJSON(DesignDocument.self, from: out)
    }
}

// MARK: - Design Proposal Review (backed by rust/vesper-client)

public struct DesignReviewChange: Sendable, Identifiable {
    public enum Kind: String, Sendable { case added, changed, removed }
    public let id: Int
    public let op: [String: JSONValue]
    public let kind: Kind
    public let title: String
    public let why: String
    public let target: String?
    public let page: String?
    public let box: DesignBox?
    public let needs: [Int]
}

public struct DesignOpDecision: Sendable, Equatable {
    public var state: API.ResolveDesignProposalBody.DecisionsItem.State
    public var reason: String?

    public init(state: API.ResolveDesignProposalBody.DecisionsItem.State, reason: String? = nil) {
        self.state = state
        self.reason = reason
    }
}

public enum DesignReviewLogic: Sendable {
    public static func dependencies(ops: [[String: JSONValue]]) -> [[Int]] {
        guard let oj = dsEncodeJSON(ops) else { return [] }
        return dsReviewDependencies(opsJson: oj).map { $0.map(Int.init) }
    }

    public static func creates(_ op: [String: JSONValue]) -> [String] {
        guard let oj = dsEncodeJSON(op) else { return [] }
        return dsReviewCreates(opJson: oj)
    }

    public static func decide(deps: [[Int]], decisions: [Int: DesignOpDecision], index i: Int, state: API.ResolveDesignProposalBody.DecisionsItem.State, reason: String? = nil) -> [Int: DesignOpDecision] {
        let dsDeps = deps.map { $0.map(Int32.init) }
        var dsDecisions: [Int32: DsOpDecision] = [:]
        for (k, v) in decisions {
            dsDecisions[Int32(k)] = DsOpDecision(state: v.state.rawValue, reason: v.reason)
        }
        let updated = dsReviewDecide(
            deps: dsDeps,
            decisions: dsDecisions,
            index: Int32(i),
            state: state.rawValue,
            reason: reason
        )
        var out: [Int: DesignOpDecision] = [:]
        for (k, v) in updated {
            let st: API.ResolveDesignProposalBody.DecisionsItem.State = v.state == "accepted" ? .accepted : .rejected
            out[Int(k)] = DesignOpDecision(state: st, reason: v.reason)
        }
        return out
    }

    public static func applyOps(_ d: DesignDocument, ops: [[String: JSONValue]], keep: (Int) -> Bool = { _ in true }) -> DesignDocument {
        guard let dj = dsEncodeJSON(d), let oj = dsEncodeJSON(ops) else { return d }
        let kept = ops.indices.filter(keep).map(Int32.init)
        guard let out = try? dsReviewApplyOps(designJson: dj, opsJson: oj, keepIndices: kept),
              let decoded = dsDecodeJSON(DesignDocument.self, from: out) else {
            return d
        }
        return decoded
    }

    public static func classify(before: DesignDocument, ops: [[String: JSONValue]], deps: [[Int]]? = nil) -> [DesignReviewChange] {
        guard let bj = dsEncodeJSON(before), let oj = dsEncodeJSON(ops) else { return [] }
        let dsDeps = deps?.map { $0.map(Int32.init) }
        guard let raw = try? dsReviewClassify(beforeJson: bj, opsJson: oj, deps: dsDeps) else {
            return []
        }
        return raw.map { c in
            let idx = Int(c.id)
            let kind = DesignReviewChange.Kind(rawValue: c.kind) ?? .changed
            return DesignReviewChange(
                id: idx,
                op: idx < ops.count ? ops[idx] : [:],
                kind: kind,
                title: c.title,
                why: c.why,
                target: c.target,
                page: c.page,
                box: c.boxRect.map(DesignBox.init),
                needs: c.needs.map(Int.init)
            )
        }
    }
}

// MARK: - Prototype Player (backed by rust/vesper-client)

public struct DesignPrototypeScreen: Sendable, Equatable, Identifiable {
    public let id: String
    public let name: String
    public let pageId: String
    public let pageName: String
}

public struct DesignPrototypePlayer: Sendable, Equatable {
    public var at: String
    public var back: [String]
    public var start: String

    public init(start: String) {
        self.at = start
        self.back = []
        self.start = start
    }

    public mutating func follow(to: String) {
        guard to != at else { return }
        back.append(at)
        if back.count > 100 { back.removeFirst() }
        at = to
    }

    public mutating func goBack() -> String? {
        guard let prev = back.popLast() else { return nil }
        let from = at
        at = prev
        return from
    }

    public mutating func restart() {
        at = start
        back = []
    }
}

public enum DesignPrototypeLogic: Sendable {
    public static func screens(_ d: DesignDocument) -> [DesignPrototypeScreen] {
        guard let dj = dsEncodeJSON(d) else { return [] }
        return dsPrototypeScreens(designJson: dj).map {
            DesignPrototypeScreen(id: $0.id, name: $0.name, pageId: $0.pageId, pageName: $0.pageName)
        }
    }

    public static func screenOf(_ d: DesignDocument, nodeId: String) -> DesignNode? {
        guard let dj = dsEncodeJSON(d),
              let nj = dsPrototypeScreenOf(designJson: dj, nodeId: nodeId) else {
            return nil
        }
        return dsDecodeJSON(DesignNode.self, from: nj)
    }

    public static func startScreen(_ d: DesignDocument, wanted: String?, pageId: String?) -> DesignPrototypeScreen? {
        guard let dj = dsEncodeJSON(d),
              let s = dsPrototypeStartScreen(designJson: dj, wanted: wanted, pageId: pageId) else {
            return nil
        }
        return DesignPrototypeScreen(id: s.id, name: s.name, pageId: s.pageId, pageName: s.pageName)
    }

    public static func hotspotsOf(_ d: DesignDocument, frameId: String) -> [DesignLink] {
        guard let dj = dsEncodeJSON(d),
              let json = try? dsPrototypeHotspotsOf(designJson: dj, frameId: frameId),
              let links = dsDecodeJSON([DesignLink].self, from: json) else {
            return []
        }
        return links
    }

    public static func addLink(in d: DesignDocument, from: String) -> (design: DesignDocument, id: String)? {
        guard let dj = dsEncodeJSON(d),
              let res = dsPrototypeAddLink(designJson: dj, from: from),
              let decoded = dsDecodeJSON(DesignDocument.self, from: res.designJson) else {
            return nil
        }
        return (decoded, res.id)
    }
}

// MARK: - Inspect Codegen (CSS / Tailwind / React) & SVG / PDF Exporters

public enum DesignInspectTarget: String, Sendable, CaseIterable {
    case css, tailwind, react

    public var label: String {
        switch self {
        case .css: "CSS"
        case .tailwind: "Tailwind"
        case .react: "React"
        }
    }
}

public enum DesignInspectLogic: Sendable {
    public static func generateCode(design: DesignDocument, node: DesignNode, box: DesignBox, target: DesignInspectTarget) -> String {
        guard let dj = dsEncodeJSON(design),
              let nj = dsEncodeJSON(node),
              let code = try? dsInspectGenerateCode(designJson: dj, nodeJson: nj, b: box.dsBox, target: target.rawValue) else {
            return ""
        }
        return code
    }
}

public enum DesignExporters {
    /// Exports a laid page or frame box + ops to a vector PDF via `CGPDFContext` (1 px = 0.75 pt).
    public static func exportPDF(items: [(box: DesignBox, ops: [DesignDrawOp], background: String?)], images: [String: CGImage]) -> Data {
        let pt = 0.75
        guard let first = items.first else { return Data() }
        var mediaBox = CGRect(x: 0, y: 0, width: max(1, first.box.w * pt), height: max(1, first.box.h * pt))
        let data = NSMutableData()
        guard let consumer = CGDataConsumer(data: data as CFMutableData),
              let ctx = CGContext(consumer: consumer, mediaBox: &mediaBox, nil) else { return Data() }

        for item in items {
            let pw = max(1, item.box.w * pt), ph = max(1, item.box.h * pt)
            var box = CGRect(x: 0, y: 0, width: pw, height: ph)
            let pageInfo = [kCGPDFContextMediaBox: Data(bytes: &box, count: MemoryLayout<CGRect>.size)] as CFDictionary
            ctx.beginPDFPage(pageInfo)
            ctx.saveGState()
            ctx.translateBy(x: 0, y: ph)
            ctx.scaleBy(x: pt, y: -pt)
            ctx.translateBy(x: -item.box.x, y: -item.box.y)
            if let bg = item.background {
                ctx.setFillColor(SlideCGDrawer.cgColor(bg))
                ctx.fill(item.box.cgRect)
            }
            DesignCGDrawer.draw(ops: item.ops, images: images, in: ctx)
            ctx.restoreGState()
            ctx.endPDFPage()
        }
        ctx.closePDF()
        return data as Data
    }

    /// Exports ops within `box` to a clean standalone SVG document (backed by rust/vesper-client).
    public static func exportSVG(box: DesignBox, ops: [DesignDrawOp], background: String?) -> String {
        dsExportSvg(b: box.dsBox, ops: ops.map(\.dsOp), background: background)
    }
}

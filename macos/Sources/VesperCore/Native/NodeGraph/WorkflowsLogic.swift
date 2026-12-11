import Foundation
import VesperClient

/// Pure Swift port of `web/lib/workflows.ts`, `web/lib/native-shell/models/workflows.ts`,
/// and `web/lib/native-shell/models/workflow-inspector.ts`.
public enum WorkflowsLogic {
    public static let workflowsNavId = "workflows"
    public static let paletteNavId = "workflow-palette"
    public static let workflowRunNavId = "workflow-run"
    public static let runBackAction = "back"
    public static let runOpenWorkflowAction = "open-workflow"
    public static let runStepPrefix = "step:"
    public static let defaultNodeWidth: Double = 176
    public static let defaultNodeHeight: Double = 72

    public typealias PaletteItem = NgPaletteItem
    public typealias PaletteGroup = NgPaletteGroup

    public static let palette: [PaletteGroup] = ngWorkflowPalette()

    public static func nodeLabel(_ type: API.WorkflowNode.TypeValue) -> String {
        ngWorkflowNodeLabel(nodeType: type.rawValue)
    }

    public static func isOutput(_ type: API.WorkflowNode.TypeValue) -> Bool {
        ngWorkflowIsOutput(nodeType: type.rawValue)
    }

    public static func imageEngineName(_ engine: String?) -> String {
        ngWorkflowImageEngineName(engine: engine)
    }

    private static func configFingerprint<T: Encodable>(_ config: T) -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        guard let data = try? encoder.encode(config),
              let str = String(data: data, encoding: .utf8) else { return "" }
        return str
    }

    private static func projectNode(_ n: API.WorkflowNode) -> NgWorkflowNodeInput {
        let c = n.config
        return NgWorkflowNodeInput(
            id: n.id,
            title: n.title,
            nodeType: n.type.rawValue,
            x: n.x,
            y: n.y,
            triggerKind: c.triggerKind,
            check: c.check,
            retryFrom: c.retryFrom,
            images: c.images,
            imageEngine: c.imageEngine,
            harnessOverride: c.harnessOverride,
            web: c.web,
            toolScopes: c.toolScopes ?? [],
            conditionOp: c.conditionOp,
            conditionField: c.conditionField,
            conditionValue: c.conditionValue,
            actionKind: c.actionKind,
            requiresCheck: c.requiresCheck,
            maxAttempts: c.maxAttempts.map(Int64.init),
            show: c.show ?? [],
            path: c.path,
            itemTitle: c.title,
            configFingerprint: configFingerprint(c)
        )
    }

    private static func projectEdge(_ e: API.WorkflowEdge) -> NgWorkflowEdgeInput {
        NgWorkflowEdgeInput(from: e.from, to: e.to, label: e.label, condition: e.condition)
    }

    private static func projectGraph(_ g: API.WorkflowGraph) -> NgWorkflowGraphInput {
        NgWorkflowGraphInput(nodes: g.nodes.map(projectNode), edges: g.edges.map(projectEdge))
    }

    public static func nodeSummary(_ node: API.WorkflowNode) -> String {
        ngWorkflowNodeSummary(node: projectNode(node))
    }

    public static func edgeDisplayLabel(_ edge: API.WorkflowEdge) -> String? {
        ngWorkflowEdgeDisplayLabel(label: edge.label, condition: edge.condition)
    }

    public static func newNodeId(in graph: API.WorkflowGraph, type: API.WorkflowNode.TypeValue) -> String {
        ngWorkflowNewNodeId(existingIds: graph.nodes.map(\.id), nodeType: type.rawValue)
    }

    /// Every node that runs before `id`.
    public static func ancestors(in graph: API.WorkflowGraph, of id: String) -> [API.WorkflowNode] {
        let ids = Set(ngWorkflowAncestors(graph: projectGraph(graph), id: id))
        return graph.nodes.filter { ids.contains($0.id) }
    }

    /// Whether connecting `from -> to` is allowed (no self-loop, no output source, no trigger target, no cycle).
    public static func canConnect(in graph: API.WorkflowGraph, from: String, to: String) -> Bool {
        ngWorkflowCanConnect(graph: projectGraph(graph), from: from, to: to)
    }

    /// Removes a node, its incident edges, and any `retryFrom`/`requiresCheck`/`show` references to it.
    public static func removeNode(from graph: API.WorkflowGraph, id: String) -> API.WorkflowGraph {
        let nextNodes = graph.nodes
            .filter { $0.id != id }
            .map { node -> API.WorkflowNode in
                var copy = node
                if copy.config.retryFrom == id { copy.config.retryFrom = nil }
                if copy.config.requiresCheck == id { copy.config.requiresCheck = nil }
                if let show = copy.config.show, show.contains(id) {
                    copy.config.show = show.filter { $0 != id }
                }
                return copy
            }
        let nextEdges = graph.edges.filter { $0.from != id && $0.to != id }
        return API.WorkflowGraph(edges: nextEdges, nodes: nextNodes)
    }

    public struct GraphDiff: Sendable, Equatable {
        public var nodeDiffs: [String: NodeGraphDiffKind]
        public var removedNodes: [API.WorkflowNode]
        public var addedEdges: [API.WorkflowEdge]
        public var removedEdges: [API.WorkflowEdge]
    }

    public static func diffGraphs(base: API.WorkflowGraph, next: API.WorkflowGraph) -> GraphDiff {
        let res = ngWorkflowDiffGraphs(base: projectGraph(base), next: projectGraph(next))
        var nodeDiffs: [String: NodeGraphDiffKind] = [:]
        for entry in res.nodeDiffs {
            nodeDiffs[entry.nodeId] = entry.kind
        }
        let removedIds = Set(res.removedNodeIds)
        let removedNodes = base.nodes.filter { removedIds.contains($0.id) }
        let addedKeys = Set(res.addedEdges.map { "\($0.from)->\($0.to)" })
        let removedKeys = Set(res.removedEdges.map { "\($0.from)->\($0.to)" })
        return GraphDiff(
            nodeDiffs: nodeDiffs,
            removedNodes: removedNodes,
            addedEdges: next.edges.filter { addedKeys.contains("\($0.from)->\($0.to)") },
            removedEdges: base.edges.filter { removedKeys.contains("\($0.from)->\($0.to)") }
        )
    }

    public static func runActive(_ state: API.WorkflowRun.State) -> Bool {
        ngWorkflowRunActive(state: state.rawValue)
    }

    public static func runStateLabel(_ state: API.WorkflowRun.State) -> String {
        ngWorkflowRunStateLabel(state: state.rawValue)
    }

    public static func runStateTone(_ state: API.WorkflowRun.State) -> String {
        ngWorkflowRunStateTone(state: state.rawValue)
    }

    public static func gateSources(in graph: API.WorkflowGraph, gate: API.WorkflowNode) -> [String] {
        ngWorkflowGateSources(graph: projectGraph(graph), gateId: gate.id, gateShow: gate.config.show ?? [])
    }

    public static func parentChecks(in graph: API.WorkflowGraph, of id: String) -> [API.WorkflowNode] {
        let ids = Set(ngWorkflowParentChecks(graph: projectGraph(graph), id: id))
        return graph.nodes.filter { ids.contains($0.id) }
    }

    public static func failedGateCheck(
        in graph: API.WorkflowGraph,
        gate: API.WorkflowNode,
        steps: [API.WorkflowStep]
    ) -> API.WorkflowNode? {
        let projectedSteps = steps.map {
            NgWorkflowStepInput(nodeId: $0.nodeId, state: $0.state.rawValue, checkResult: $0.checkResult)
        }
        guard let checkId = ngWorkflowFailedGateCheck(requiresCheck: gate.config.requiresCheck, steps: projectedSteps) else {
            return nil
        }
        return graph.nodes.first(where: { $0.id == checkId })
            ?? API.WorkflowNode(config: .init(), id: checkId, title: checkId, type: .agent, x: nil, y: nil)
    }

    public static func canRequestChanges(gate: API.WorkflowNode, attempt: Int) -> Bool {
        ngWorkflowCanRequestChanges(
            retryFrom: gate.config.retryFrom,
            maxAttempts: gate.config.maxAttempts.map(Int64.init),
            attempt: Int64(attempt)
        )
    }

    public static func imagesByAttempt(_ images: [API.WorkflowImage]) -> [(attempt: Int, images: [API.WorkflowImage])] {
        let grouped = Dictionary(grouping: images, by: \.attempt)
        return grouped.keys.sorted(by: >).map { ($0, grouped[$0] ?? []) }
    }

    // MARK: - Graph <-> NodeGraphDocument & ELK Conversion

    public static func toNodeGraphDocument(
        graph: API.WorkflowGraph,
        selectedNodeId: String? = nil,
        selectedEdgeId: String? = nil,
        stepStatusByNodeId: [String: API.WorkflowStep.State] = [:],
        diff: GraphDiff? = nil
    ) -> NodeGraphDocument {
        let statuses = stepStatusByNodeId.map { NgNodeStepStatus(nodeId: $0.key, status: $0.value.rawValue) }
        let overlay = diff.map { d in
            NgWorkflowDiffOverlay(
                nodeDiffs: d.nodeDiffs.map { NgNodeDiffEntry(nodeId: $0.key, kind: $0.value) },
                removedNodes: d.removedNodes.map(projectNode),
                addedEdges: d.addedEdges.map(projectEdge),
                removedEdges: d.removedEdges.map(projectEdge)
            )
        }
        return ngWorkflowToDocument(
            graph: projectGraph(graph),
            selectedNodeId: selectedNodeId,
            selectedEdgeId: selectedEdgeId,
            stepStatuses: statuses,
            diff: overlay
        )
    }

    public static func toELKGraph(_ graph: API.WorkflowGraph) -> ELKGraph {
        let children = graph.nodes.map {
            ELKNode(id: $0.id, width: defaultNodeWidth, height: defaultNodeHeight)
        }
        let edges = graph.edges.map {
            ELKEdge(id: "\($0.from)->\($0.to)", sources: [$0.from], targets: [$0.to])
        }
        return ELKGraph(id: "workflow", layoutOptions: ELKGraph.defaultLayeredOptions, children: children, edges: edges)
    }

    public static func applyingELKLayout(_ layout: ELKGraph, to graph: API.WorkflowGraph) -> API.WorkflowGraph {
        let posById = Dictionary(layout.children.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        let updatedNodes = graph.nodes.map { node -> API.WorkflowNode in
            var copy = node
            if let laid = posById[node.id], let x = laid.x, let y = laid.y {
                copy.x = x
                copy.y = y
            }
            return copy
        }
        return API.WorkflowGraph(edges: graph.edges, nodes: updatedNodes)
    }

    // MARK: - NavModel & Inspector Builders

    public static func buildWorkflowsNavModel(
        workflows: [API.Workflow],
        runs: [API.WorkflowRun],
        selectedId: String? = nil
    ) -> NavModel {
        var sections: [NavSection] = [
            NavSection(
                id: "workflows",
                items: workflows.map { w in
                    NavItem(
                        id: w.id,
                        title: w.name,
                        trailing: w.publishedVersion > 0 ? "v\(w.publishedVersion)" : "Draft",
                        href: "/workflows/\(w.id)"
                    )
                },
                emptyText: "No workflows yet"
            ),
        ]
        if !runs.isEmpty {
            sections.append(NavSection(
                id: "runs",
                title: "Recent runs",
                items: runs.prefix(20).map { r in
                    NavItem(id: "run:\(r.id)", title: r.name, href: "/workflows/runs/\(r.id)")
                }
            ))
        }
        return NavModel(id: workflowsNavId, title: "Workflows", sections: sections, selectedId: selectedId)
    }

    public static func buildWorkflowPaletteNavModel(disabled: Bool = false) -> NavModel {
        NavModel(
            id: paletteNavId,
            title: "Node types",
            sections: palette.map { group in
                NavSection(
                    id: group.id,
                    title: group.group,
                    items: group.items.map { item in
                        NavItem(id: item.type.rawValue, title: item.label, icon: "plus", disabled: disabled ? true : nil)
                    }
                )
            }
        )
    }

    public static func buildWorkflowRunNavModel(
        run: API.WorkflowRun,
        selectedNodeId: String?,
        selectedArtifactId: String? = nil
    ) -> NavModel {
        let progress = runProgress(for: run)
        let runTone: Tone = switch run.state {
        case .done: .done
        case .waiting: .human
        case .failed: .blocked
        case .running: .accent
        default: .neutral
        }
        var actions: [NavAction] = [
            NavAction(id: runBackAction, label: "Back to Workflows", icon: "chevl"),
        ]
        if let wfId = run.workflowId, !wfId.isEmpty {
            actions.append(NavAction(id: runOpenWorkflowAction, label: "Edit workflow", icon: "edit"))
        }

        let stepItems: [NavItem] = progress.items.map { item in
            let node = item.node
            let step = item.step
            let tone: Tone? = step.map { s in
                switch s.state {
                case .done: .done
                case .waiting: .human
                case .failed: .blocked
                case .running: .accent
                default: .neutral
                }
            }
            let subtitle: String = {
                guard let step else { return nodeLabel(node.type) }
                let label = step.checkResult.isEmpty ? step.state.rawValue : step.checkResult
                return step.attempt > 1 ? "\(label) \u{00B7} attempt \(step.attempt)" : label
            }()
            let trailing: String? = {
                if item.imageCount > 0 {
                    return "\(item.imageCount) img"
                }
                if let secs = item.durationSeconds, item.state == .done {
                    return "\(secs)s"
                }
                return nil
            }()
            return NavItem(
                id: "\(runStepPrefix)\(node.id)",
                title: node.title,
                subtitle: subtitle,
                trailing: trailing,
                status: tone
            )
        }

        let artifacts = runArtifacts(for: run)
        var sections: [NavSection] = [
            NavSection(id: "summary", items: [
                NavItem(
                    id: "run-state",
                    title: "v\(run.version) \u{00B7} \(runStateLabel(run.state))",
                    status: runTone,
                    disabled: true
                ),
            ]),
            NavSection(
                id: "steps",
                title: "Steps",
                items: stepItems,
                badge: stepItems.isEmpty ? nil : NavBadge(text: "\(progress.completedCount)/\(progress.totalCount)"),
                emptyText: "No steps."
            ),
        ]

        if !artifacts.isEmpty {
            let artifactItems = artifacts.map { img in
                NavItem(
                    id: "\(runArtifactPrefix)\(img.id)",
                    title: img.filename.isEmpty ? "Image \(img.id.prefix(6))" : img.filename,
                    subtitle: ChatCardDisplay.formattedFileSize(img.sizeBytes),
                    icon: "image"
                )
            }
            sections.append(NavSection(
                id: "artifacts",
                title: "Artifacts",
                items: artifactItems,
                badge: NavBadge(text: "\(artifacts.count)")
            ))
        }

        let selectedId: String? = if let selectedArtifactId, !selectedArtifactId.isEmpty {
            "\(runArtifactPrefix)\(selectedArtifactId)"
        } else {
            selectedNodeId.map { "\(runStepPrefix)\($0)" }
        }

        return NavModel(
            id: workflowRunNavId,
            title: run.name,
            actions: actions,
            sections: sections,
            selectedId: selectedId
        )
    }

    public enum WorkflowRunNavAction: Sendable, Equatable {
        case back
        case openWorkflow
        case selectNode(String)
        case selectArtifact(String)
    }

    public static func workflowRunNavAction(for command: NativeCommand) -> WorkflowRunNavAction? {
        switch command {
        case .navAction(workflowRunNavId, runBackAction, _, _):
            return .back
        case .navAction(workflowRunNavId, runOpenWorkflowAction, _, _):
            return .openWorkflow
        case .navActivate(workflowRunNavId, let itemId, _):
            if itemId.hasPrefix(runStepPrefix) {
                return .selectNode(String(itemId.dropFirst(runStepPrefix.count)))
            }
            if itemId.hasPrefix(runArtifactPrefix) {
                return .selectArtifact(String(itemId.dropFirst(runArtifactPrefix.count)))
            }
            return nil
        default:
            return nil
        }
    }

    public static func buildWorkflowInspectorSections(
        workflow: API.Workflow,
        graph: API.WorkflowGraph,
        selectedNode: API.WorkflowNode?,
        personas: [API.Persona],
        preview: Bool,
        error: String? = nil
    ) -> [InspectorSection] {
        var sections: [InspectorSection] = []
        let disabled = preview

        if let error, !error.isEmpty {
            sections.append(InspectorSection(
                id: "error",
                items: [InspectorItem(id: "workflow_error", kind: .note, label: "Error", detail: error, tone: .blocked)]
            ))
        }

        if let n = selectedNode {
            let c = n.config
            let before = ancestors(in: graph, of: n.id)
            let rerunnable = [InspectorOption(value: "", label: n.type == .gate ? "Only approve or reject" : "Don’t retry")]
                + before.filter { $0.type == .enrich || $0.type == .agent }
                    .map { InspectorOption(value: $0.id, label: "Re-run from \($0.title)") }
            let checkOptions = [InspectorOption(value: "", label: "No check")]
                + parentChecks(in: graph, of: n.id).map { InspectorOption(value: $0.id, label: $0.title) }
            let personaOptions = [InspectorOption(value: "", label: "The chat’s persona")]
                + personas.map { InspectorOption(value: $0.id, label: $0.name) }

            var items: [InspectorItem] = [
                InspectorItem(id: "node.title", kind: .text, label: "Title", value: n.title, disabled: disabled),
                InspectorItem(id: "node.output", kind: .fact, label: "Output token", value: "{{\(n.id).output}}", mono: true),
            ]
            if n.type != .trigger {
                let promptLabel: String = switch n.type {
                case .enrich: "Extra instructions (optional)"
                case .agent: "What this step should do"
                case .gate: "Message to the reviewer"
                default: "Body (empty uses previous output)"
                }
                items.append(InspectorItem(id: "node.prompt", kind: .text, label: promptLabel, value: c.prompt ?? "", multiline: true, disabled: disabled))
            }
            if n.type == .agent {
                items.append(InspectorItem(id: "node.persona_id", kind: .picker, label: "Persona", value: c.personaId ?? "", disabled: disabled, options: personaOptions))
                items.append(InspectorItem(id: "node.web", kind: .toggle, label: "Read the web", detail: "Disables workspace access for this step.", checked: c.web ?? false, disabled: disabled))
                items.append(InspectorItem(id: "node.images", kind: .toggle, label: "Generate images", checked: c.images ?? false, disabled: disabled))
                if c.images == true {
                    items.append(InspectorItem(
                        id: "node.image_engine",
                        kind: .picker,
                        label: "Image engine",
                        value: c.imageEngine ?? "",
                        disabled: disabled,
                        options: [
                            InspectorOption(value: "", label: "Persona / workspace default"),
                            InspectorOption(value: "auto", label: "Auto (first connected)"),
                            InspectorOption(value: "codex", label: "Codex"),
                            InspectorOption(value: "antigravity", label: "Antigravity"),
                            InspectorOption(value: "gemini", label: "Gemini API"),
                        ]
                    ))
                }
                items.append(InspectorItem(id: "node.check", kind: .toggle, label: "Pass/fail check", detail: "Stops downstream steps unless it passes.", checked: c.check ?? false, disabled: disabled))
                if c.check == true {
                    items.append(InspectorItem(id: "node.retry_from", kind: .picker, label: "If check fails", value: c.retryFrom ?? "", disabled: disabled, options: rerunnable))
                    if let rf = c.retryFrom, !rf.isEmpty {
                        items.append(InspectorItem(id: "node.max_attempts", kind: .text, label: "Failures allowed", value: String(c.maxAttempts ?? 3), placeholder: "1-5", disabled: disabled))
                    }
                }
            }
            if n.type == .gate {
                items.append(InspectorItem(id: "node.retry_from", kind: .picker, label: "If changes requested", value: c.retryFrom ?? "", disabled: disabled, options: rerunnable))
                if let rf = c.retryFrom, !rf.isEmpty {
                    items.append(InspectorItem(id: "node.max_attempts", kind: .text, label: "Reviews allowed", value: String(c.maxAttempts ?? 3), placeholder: "1-5", disabled: disabled))
                }
                items.append(InspectorItem(id: "node.requires_check", kind: .picker, label: "Needs check", value: c.requiresCheck ?? "", disabled: disabled, options: checkOptions))
            }
            if n.type == .wiki {
                items.append(InspectorItem(id: "node.path", kind: .text, label: "Page path", value: c.path ?? "", placeholder: "Research/Findings", mono: true, disabled: disabled))
                items.append(InspectorItem(id: "node.mode", kind: .picker, label: "If page exists", value: c.mode ?? "replace", disabled: disabled, options: [
                    InspectorOption(value: "replace", label: "Replace (keeps history)"),
                    InspectorOption(value: "append", label: "Append to end"),
                ]))
            }
            if n.type == .library || n.type == .ticket {
                items.append(InspectorItem(id: "node.item_title", kind: .text, label: n.type == .ticket ? "Ticket title" : "Item title", value: c.title ?? "", disabled: disabled))
            }
            if n.type != .trigger {
                items.append(InspectorItem(id: "node_actions", kind: .actions, actions: [
                    InspectorAction(id: "delete_node", label: "Delete node", icon: "trash", destructive: true, disabled: disabled),
                ]))
            }
            sections.append(InspectorSection(id: "node", title: "Step · \(n.type.rawValue)", items: items))
        } else {
            let versionText = workflow.publishedVersion > 0
                ? "v\(workflow.publishedVersion)\(workflow.unpublishedChanges ? " · edited" : "")"
                : "Draft"
            sections.append(InspectorSection(
                id: "workflow",
                title: "Workflow settings",
                items: [
                    InspectorItem(id: "workflow.status", kind: .fact, label: "Version", value: versionText, mono: true),
                    InspectorItem(id: "workflow.name", kind: .text, label: "Name", value: workflow.name, disabled: disabled),
                    InspectorItem(id: "workflow.description", kind: .text, label: "When to use", value: workflow.description, placeholder: "Personas read this to recognize a request", multiline: true, disabled: disabled),
                    InspectorItem(id: "workflow.hint", kind: .note, detail: "Select a node on the canvas to configure it.", tone: .neutral),
                ]
            ))
        }

        if !workflow.issues.isEmpty {
            sections.append(InspectorSection(
                id: "issues",
                title: "Before you can publish",
                aside: String(workflow.issues.count),
                items: [
                    InspectorItem(
                        id: "issue_list",
                        kind: .list,
                        actionId: "select_issue_node",
                        rows: workflow.issues.enumerated().map { idx, issue in
                            NavItem(id: issue.node ?? "issue:\(idx)", title: issue.message, status: .human)
                        }
                    ),
                ]
            ))
        }

        return sections
    }

    // MARK: - Publish State

    public static func canPublish(workflow: API.Workflow, publishing: Bool, preview: Bool) -> Bool {
        ngWorkflowCanPublish(
            issuesCount: Int64(workflow.issues.count),
            publishing: publishing,
            preview: preview,
            unpublishedChanges: workflow.unpublishedChanges
        )
    }

    public static func publishButtonLabel(publishing: Bool) -> String {
        ngWorkflowPublishButtonLabel(publishing: publishing)
    }

    public static func publishHelpText(workflow: API.Workflow, publishing: Bool, preview: Bool) -> String {
        ngWorkflowPublishHelpText(
            publishedVersion: Int64(workflow.publishedVersion),
            unpublishedChanges: workflow.unpublishedChanges,
            firstIssue: workflow.issues.first?.message,
            publishing: publishing,
            preview: preview
        )
    }
}

extension NgPaletteItem: Identifiable {
    public var id: String { nodeType }
    public var type: API.WorkflowNode.TypeValue { API.WorkflowNode.TypeValue(rawValue: nodeType) }

    public init(type: API.WorkflowNode.TypeValue, label: String) {
        self.init(nodeType: type.rawValue, label: label)
    }
}

extension NgPaletteGroup: Identifiable {
    public var id: String { group.lowercased() }
}

import SwiftUI
import VesperCore

/// `/workflows/:id`: interactive native node-graph workflow editor with palette sidebar,
/// drag/connect `NodeGraphCanvasView`, ELK auto-layout, branch/action/edge/local-model inspector,
/// attached event trigger management, debounced save, and Publish.
struct WorkflowEditorScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var draftGraph: API.WorkflowGraph?
    @State private var loadedWorkflowId: String?
    @State private var selectedNodeId: String?
    @State private var selectedEdgeId: String?
    @State private var inspectorOpen = false
    @State private var viewport = NodeGraphViewport()
    @State private var saving = false
    @State private var publishing = false
    @State private var resolvingProposal = false
    @State private var actionError: String?
    @State private var saveTask: Task<Void, Never>?

    @State private var showTriggerBuilder = false
    @State private var editingTrigger: WorkflowTrigger?
    @State private var testingTrigger: WorkflowTrigger?

    private var workflowId: String { context.match.params["id"] ?? "" }
    private var workflowRequest: APIRequest<API.Workflow> { API.getWorkflow(id: workflowId) }
    private static let personasRequest = API.listPersonas()
    private static let triggersRequest = AutomationsAPI.listTriggers()
    private static let localModelsRequest = LocalModelsAPI.getStatus()
    private static let spacesRequest = API.listChatSpaces()

    private var workflowEntry: QueryEntry<API.Workflow> {
        context.store.entry(workflowRequest)
    }

    private var personas: [API.Persona] {
        context.store.entry(Self.personasRequest).data?.personas ?? []
    }

    private var workflowTriggers: [WorkflowTrigger] {
        (context.store.entry(Self.triggersRequest).data?.triggers ?? [])
            .filter { $0.workflowId == workflowId }
    }

    private var localModels: [CatalogLocalModel] {
        context.store.entry(Self.localModelsRequest).data?.models ?? []
    }

    private var spaces: [API.ChatSpace] {
        context.store.entry(Self.spacesRequest).data?.spaces ?? []
    }

    var body: some View {
        Group {
            if let error = workflowEntry.error, workflowEntry.data == nil {
                QueryErrorView(message: error.userMessage) {
                    Task { _ = await context.store.refetch(workflowRequest) }
                }
            } else if let workflow = workflowEntry.data {
                editorBody(workflow: workflow)
            } else {
                SkeletonBar(height: 360)
                    .padding(24)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task(id: workflowId) {
            guard !workflowId.isEmpty else { return }
            context.store.observe(workflowRequest)
            context.store.observe(Self.triggersRequest)
            context.store.load(workflowRequest)
            context.store.load(Self.personasRequest)
            context.store.load(Self.triggersRequest)
            context.store.load(Self.localModelsRequest)
            context.store.load(Self.spacesRequest)
        }
        .onDisappear {
            flushPendingSave()
            context.store.stopObserving(workflowRequest.key)
            context.store.stopObserving(Self.triggersRequest.key)
        }
    }

    @ViewBuilder
    private func editorBody(workflow: API.Workflow) -> some View {
        let graph = activeGraph(for: workflow)
        let proposal = workflow.proposals.first
        let diff = proposal.map { WorkflowsLogic.diffGraphs(base: graph, next: $0.graph) }
        let shownGraph = proposal?.graph ?? graph
        let document = WorkflowsLogic.toNodeGraphDocument(
            graph: shownGraph,
            selectedNodeId: selectedNodeId,
            selectedEdgeId: selectedEdgeId,
            diff: diff
        )

        HStack(spacing: 0) {
            VStack(spacing: 0) {
                if let proposal {
                    proposalBanner(proposal, workflow: workflow)
                }
                if let err = actionError {
                    Text(err)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                        .padding(.horizontal, 12)
                        .padding(.vertical, 6)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.1)))
                }

                ZStack(alignment: .topTrailing) {
                    NodeGraphCanvasView(
                        document: document,
                        viewport: $viewport,
                        interactive: proposal == nil,
                        onSelectNode: { id in
                            selectedNodeId = id
                            selectedEdgeId = nil
                        },
                        onSelectEdge: { id in
                            selectedEdgeId = id
                            selectedNodeId = nil
                        },
                        onMoveNode: { nodeId, origin in
                            moveNode(id: nodeId, to: origin, workflow: workflow)
                        },
                        onConnect: { source, target in
                            connect(from: source, to: target, workflow: workflow)
                        }
                    )

                    canvasActionBar(workflow: workflow, graph: graph, preview: proposal != nil)
                        .padding(10)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            Divider()

            inspectorSidebar(workflow: workflow, graph: graph, preview: proposal != nil)
                .frame(width: 320)
                .background(theme.palette.background)
        }
        .sheet(isPresented: $showTriggerBuilder) {
            TriggerBuilderSheet(
                workflows: [workflow],
                spaces: spaces,
                existing: editingTrigger,
                preselectedWorkflowId: workflow.id
            ) { _ in
                Task { _ = await context.store.refetch(Self.triggersRequest) }
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .sheet(item: $testingTrigger) { trig in
            TriggerTestSheet(trigger: trig) { runId in
                context.navigate("/workflows/runs/\(runId)")
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .onAppear {
            syncDraftIfNeeded(workflow)
            publishChrome(workflow: workflow, graph: graph)
            context.onCommand = { handleCommand($0, workflow: workflow) }
        }
        .onChange(of: workflow) { _, updated in
            if loadedWorkflowId != updated.id {
                syncDraftIfNeeded(updated)
            }
            context.onCommand = { handleCommand($0, workflow: updated) }
            publishChrome(workflow: updated, graph: activeGraph(for: updated))
        }
        .onChange(of: selectedNodeId) { _, _ in
            publishChrome(workflow: workflow, graph: graph)
        }
        .onChange(of: saving) { _, _ in
            publishChrome(workflow: workflow, graph: graph)
        }
        .onChange(of: publishing) { _, _ in
            publishChrome(workflow: workflow, graph: graph)
        }
        .onChange(of: actionError) { _, _ in
            publishChrome(workflow: workflow, graph: graph)
        }
    }

    private func canvasActionBar(workflow: API.Workflow, graph: API.WorkflowGraph, preview: Bool) -> some View {
        let canPublish = WorkflowsLogic.canPublish(workflow: workflow, publishing: publishing, preview: preview)
        return HStack(spacing: 6) {
            if !preview, let edgeId = selectedEdgeId {
                Button("Delete edge") {
                    deleteEdge(id: edgeId, workflow: workflow)
                }
                .buttonStyle(.vesper(.danger))
            }
            if !preview {
                Button {
                    editingTrigger = nil
                    showTriggerBuilder = true
                } label: {
                    let count = workflowTriggers.count
                    Label(count > 0 ? "Triggers (\(count))" : "Add Trigger", systemImage: "bolt")
                }
                .buttonStyle(.vesper(.outline))

                Button("Auto-layout") {
                    Task { await autoLayout(workflow: workflow, graph: graph) }
                }
                .buttonStyle(.vesper(.outline))

                Button(WorkflowsLogic.publishButtonLabel(publishing: publishing)) {
                    Task { await publishWorkflow(workflow) }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(!canPublish)
                .help(WorkflowsLogic.publishHelpText(workflow: workflow, publishing: publishing, preview: preview))
            }
        }
    }

    private func proposalBanner(_ proposal: API.WorkflowProposal, workflow: API.Workflow) -> some View {
        HStack(spacing: 10) {
            Text(proposal.summary)
                .vesperText(.body, theme)
                .lineLimit(2)
            Spacer()
            Button("Apply") {
                Task { await resolveProposal(proposal.id, action: .apply, workflow: workflow) }
            }
            .buttonStyle(.vesper(.primary))
            .disabled(resolvingProposal)

            Button("Discard") {
                Task { await resolveProposal(proposal.id, action: .discard, workflow: workflow) }
            }
            .buttonStyle(.vesper(.outline))
            .disabled(resolvingProposal)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(theme.swiftUIColor("accent-soft", fallback: theme.palette.accent.opacity(0.12)))
    }

    // MARK: - Inspector Sidebar

    @ViewBuilder
    private func inspectorSidebar(workflow: API.Workflow, graph: API.WorkflowGraph, preview: Bool) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if let edgeId = selectedEdgeId,
                   let edge = graph.edges.first(where: { "\($0.from)->\($0.to)" == edgeId }) {
                    edgeInspector(workflow: workflow, graph: graph, edge: edge, preview: preview)
                } else if let nodeId = selectedNodeId,
                          let node = graph.nodes.first(where: { $0.id == nodeId }) {
                    nodeInspector(workflow: workflow, graph: graph, node: node, preview: preview)
                } else {
                    workflowSettingsInspector(workflow: workflow, preview: preview)
                }

                if !workflow.issues.isEmpty {
                    Divider()
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Before you can publish")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        ForEach(Array(workflow.issues.enumerated()), id: \.offset) { _, issue in
                            Button {
                                if let nodeId = issue.node {
                                    selectedEdgeId = nil
                                    selectedNodeId = nodeId
                                }
                            } label: {
                                Text(issue.message)
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                                    .multilineTextAlignment(.leading)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
            .padding(14)
        }
    }

    private func workflowSettingsInspector(workflow: API.Workflow, preview: Bool) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 12) {
            Text("Workflow settings")
                .vesperText(.heading, theme)

            VStack(alignment: .leading, spacing: 6) {
                Text("Add node")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                ForEach(WorkflowsLogic.palette) { group in
                    Text(group.group.uppercased())
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                        .padding(.top, 4)
                    LazyVGrid(columns: [GridItem(.flexible(), spacing: 6), GridItem(.flexible(), spacing: 6)], spacing: 6) {
                        ForEach(group.items) { item in
                            Button {
                                addNode(type: item.type, label: item.label, workflow: workflow)
                            } label: {
                                HStack(spacing: 4) {
                                    Image(systemName: paletteIcon(for: item.type))
                                        .font(.system(size: 10.5, weight: .semibold))
                                    Text(item.label)
                                        .font(.system(size: theme.pointSize(.micro) + 0.5, weight: .medium))
                                        .lineLimit(1)
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 6)
                                .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                                .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))
                            }
                            .buttonStyle(.plain)
                            .disabled(preview)
                        }
                    }
                }
            }

            Divider()

            attachedTriggersSection(workflow: workflow, p: p)

            Divider()

            Text("Select a node or connection on the canvas to configure it. Drag from a right port to a left port to wire steps together.")
                .vesperText(.small, theme)
                .foregroundStyle(p.tertiaryText)
        }
    }

    // MARK: - Edge Inspector (Branch Routing Conditions & Labels)

    private func edgeInspector(workflow: API.Workflow, graph: API.WorkflowGraph, edge: API.WorkflowEdge, preview: Bool) -> some View {
        let p = theme.palette
        let fromNode = graph.nodes.first(where: { $0.id == edge.from })
        let toNode = graph.nodes.first(where: { $0.id == edge.to })
        let isFromBranch = fromNode?.type == .branch
        let currentCond = edge.condition ?? ""
        let isMatchMode = currentCond.lowercased().hasPrefix("match:")
        let pickerValue: String = isMatchMode ? "match" : currentCond.lowercased()
        let matchValue: String = isMatchMode ? String(currentCond.dropFirst(6)) : ""

        return VStack(alignment: .leading, spacing: 12) {
            HStack {
                Label("Connection", systemImage: "arrow.right.circle")
                    .vesperText(.heading, theme)
                Spacer()
                Button { selectedEdgeId = nil } label: {
                    Image(systemName: "xmark")
                }
                .buttonStyle(.plain)
            }

            HStack(spacing: 6) {
                Text(fromNode?.title ?? edge.from)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .lineLimit(1)
                Image(systemName: "arrow.right")
                    .font(.system(size: 10))
                    .foregroundStyle(p.tertiaryText)
                Text(toNode?.title ?? edge.to)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .lineLimit(1)
            }
            .padding(8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))

            VStack(alignment: .leading, spacing: 5) {
                Text("Route condition")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                Picker("Condition", selection: Binding(
                    get: { pickerValue },
                    set: { next in
                        patchEdge(from: edge.from, to: edge.to, workflow: workflow) { e in
                            if next.isEmpty {
                                e.condition = nil
                            } else if next == "match" {
                                e.condition = "match:"
                            } else {
                                e.condition = next
                            }
                        }
                    }
                )) {
                    Text("Always follow").tag("")
                    Text("True (branch matched)").tag("true")
                    Text("False (branch did not match)").tag("false")
                    Text("Default (else fallback)").tag("default")
                    Text("Match switch value\u{2026}").tag("match")
                }
                .labelsHidden()
                .disabled(preview)

                if !isFromBranch && !currentCond.isEmpty {
                    Text("Tip: connect this edge from a Branch node to evaluate routing conditions.")
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                }
            }

            if isMatchMode {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Match value")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                    TextField("e.g. travel or expense", text: Binding(
                        get: { matchValue },
                        set: { val in
                            patchEdge(from: edge.from, to: edge.to, workflow: workflow) { e in
                                e.condition = "match:\(val)"
                            }
                        }
                    ))
                    .textFieldStyle(.roundedBorder)
                    .disabled(preview)
                }
            }

            VStack(alignment: .leading, spacing: 4) {
                Text("Canvas label (optional)")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                TextField("e.g. Has actions", text: Binding(
                    get: { edge.label ?? "" },
                    set: { val in
                        patchEdge(from: edge.from, to: edge.to, workflow: workflow) { e in
                            let clean = val.trimmingCharacters(in: .whitespaces)
                            e.label = clean.isEmpty ? nil : val
                        }
                    }
                ))
                .textFieldStyle(.roundedBorder)
                .disabled(preview)
            }

            Button("Delete connection") {
                deleteEdge(id: "\(edge.from)->\(edge.to)", workflow: workflow)
            }
            .buttonStyle(.vesper(.danger))
            .disabled(preview)
        }
    }

    // MARK: - Node Inspector (Trigger, Agent, Branch, Action, Gate, Outputs)

    private func nodeInspector(workflow: API.Workflow, graph: API.WorkflowGraph, node: API.WorkflowNode, preview: Bool) -> some View {
        let p = theme.palette
        let disabled = preview

        return VStack(alignment: .leading, spacing: 12) {
            HStack {
                HStack(spacing: 6) {
                    Image(systemName: paletteIcon(for: node.type))
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(p.accent)
                    Text("Step \u{00B7} \(WorkflowsLogic.nodeLabel(node.type))")
                        .vesperText(.heading, theme)
                }
                Spacer()
                Button { selectedNodeId = nil } label: {
                    Image(systemName: "xmark")
                }
                .buttonStyle(.plain)
            }

            Text("{{\(node.id).output}}")
                .font(.system(size: 11, design: .monospaced))
                .foregroundStyle(p.tertiaryText)

            VStack(alignment: .leading, spacing: 4) {
                Text("Title").vesperText(.small, theme).foregroundStyle(p.secondaryText)
                TextField("Title", text: Binding(
                    get: { node.title },
                    set: { newTitle in patchNode(node.id, workflow: workflow) { $0.title = newTitle } }
                ))
                .textFieldStyle(.roundedBorder)
                .disabled(disabled)
            }

            // Trigger-specific inspector
            if node.type == .trigger {
                VStack(alignment: .leading, spacing: 5) {
                    Text("Default trigger source")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                    Picker("Trigger kind", selection: Binding(
                        get: { node.config.triggerKind ?? "chat" },
                        set: { val in
                            patchNode(node.id, workflow: workflow) {
                                $0.config.triggerKind = val == "chat" ? nil : val
                            }
                        }
                    )) {
                        Text("Chat Message / Manual").tag("chat")
                        Text("Schedule (Cron)").tag("schedule")
                        Divider()
                        ForEach(AutomationsCatalog.eventTriggerKinds) { meta in
                            Text(meta.label).tag(meta.kind)
                        }
                    }
                    .labelsHidden()
                    .disabled(disabled)
                }

                Divider()
                attachedTriggersSection(workflow: workflow, p: p)
            }

            // Branch-specific inspector
            if node.type == .branch {
                branchInspector(workflow: workflow, node: node, disabled: disabled, p: p)
            }

            // Deterministic Action inspector
            if node.type == .action {
                actionInspector(workflow: workflow, node: node, disabled: disabled, p: p)
            }

            // Prompt / body for enrich, agent, gate, outputs
            if node.type != .trigger && node.type != .branch && node.type != .action {
                VStack(alignment: .leading, spacing: 4) {
                    Text(node.type == .gate ? "Message to reviewer" : "Instructions / prompt")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                    TextEditor(text: Binding(
                        get: { node.config.prompt ?? "" },
                        set: { val in patchNode(node.id, workflow: workflow) { $0.config.prompt = val } }
                    ))
                    .font(.system(size: 12))
                    .frame(minHeight: 84)
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                    .disabled(disabled)
                }
            }

            // Agent-specific inspector: persona, capabilities, tool scopes, harness/local model override
            if node.type == .agent {
                agentInspector(workflow: workflow, node: node, disabled: disabled, p: p)
            }

            if node.type == .wiki {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Page path").vesperText(.small, theme).foregroundStyle(p.secondaryText)
                    TextField("Research/Findings", text: Binding(
                        get: { node.config.path ?? "" },
                        set: { val in patchNode(node.id, workflow: workflow) { $0.config.path = val } }
                    ))
                    .textFieldStyle(.roundedBorder)
                    .disabled(disabled)
                }
            }

            if node.type == .library || node.type == .ticket {
                VStack(alignment: .leading, spacing: 4) {
                    Text(node.type == .ticket ? "Ticket title" : "Item title")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                    TextField("Title", text: Binding(
                        get: { node.config.title ?? "" },
                        set: { val in patchNode(node.id, workflow: workflow) { $0.config.title = val } }
                    ))
                    .textFieldStyle(.roundedBorder)
                    .disabled(disabled)
                }
            }

            if node.type != .trigger {
                Divider()
                Button("Delete node") {
                    let next = WorkflowsLogic.removeNode(from: graph, id: node.id)
                    selectedNodeId = nil
                    scheduleSave(next, workflow: workflow)
                }
                .buttonStyle(.vesper(.danger))
                .disabled(disabled)
            }
        }
    }

    private func branchInspector(workflow: API.Workflow, node: API.WorkflowNode, disabled: Bool, p: NativePalette) -> some View {
        let opKey = node.config.conditionOp ?? "contains"
        let opMeta = AutomationsCatalog.conditionOps.first(where: { $0.op == opKey }) ?? AutomationsCatalog.conditionOps[0]

        return VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Condition operator")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                Picker("Operator", selection: Binding(
                    get: { opKey },
                    set: { val in patchNode(node.id, workflow: workflow) { $0.config.conditionOp = val } }
                )) {
                    ForEach(AutomationsCatalog.conditionOps) { op in
                        Text(op.label).tag(op.op)
                    }
                }
                .labelsHidden()
                .disabled(disabled)
            }

            VStack(alignment: .leading, spacing: 4) {
                Text(opMeta.fieldLabel)
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                TextField(opMeta.fieldPlaceholder, text: Binding(
                    get: { node.config.conditionField ?? "" },
                    set: { val in patchNode(node.id, workflow: workflow) { $0.config.conditionField = val.isEmpty ? nil : val } }
                ))
                .textFieldStyle(.roundedBorder)
                .font(.system(size: 12, design: .monospaced))
                .disabled(disabled)
            }

            if opKey != "check_passed" {
                VStack(alignment: .leading, spacing: 4) {
                    Text(opMeta.valueLabel)
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                    TextField(opMeta.valuePlaceholder, text: Binding(
                        get: { node.config.conditionValue ?? "" },
                        set: { val in patchNode(node.id, workflow: workflow) { $0.config.conditionValue = val.isEmpty ? nil : val } }
                    ))
                    .textFieldStyle(.roundedBorder)
                    .disabled(disabled)
                }

                Toggle("Case sensitive", isOn: Binding(
                    get: { node.config.caseSensitive ?? false },
                    set: { val in patchNode(node.id, workflow: workflow) { $0.config.caseSensitive = val ? true : nil } }
                ))
                .disabled(disabled)
            }

            HStack(alignment: .top, spacing: 6) {
                Image(systemName: "arrow.triangle.branch")
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.accent)
                Text("Click any outgoing edge on the canvas to tag it True, False, Default, or Match value.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.secondaryText)
            }
            .padding(8)
            .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 7))
        }
    }

    private func actionInspector(workflow: API.Workflow, node: API.WorkflowNode, disabled: Bool, p: NativePalette) -> some View {
        let currentKind = node.config.actionKind ?? ""
        let meta = AutomationsCatalog.actionMeta(for: currentKind)

        return VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Deterministic action (no LLM)")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                Picker("Action kind", selection: Binding(
                    get: { currentKind },
                    set: { next in
                        patchNode(node.id, workflow: workflow) {
                            $0.config.actionKind = next.isEmpty ? nil : next
                        }
                    }
                )) {
                    Text("Select an action\u{2026}").tag("")
                    ForEach(AutomationsCatalog.actionKinds) { action in
                        Text(action.approvalGated ? "\(action.label) (Approval-Gated)" : action.label)
                            .tag(action.kind)
                    }
                }
                .labelsHidden()
                .disabled(disabled)
            }

            if let meta {
                HStack(alignment: .top, spacing: 6) {
                    Image(systemName: meta.icon)
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(meta.approvalGated ? theme.swiftUIColor("pill-human-fg", fallback: .orange) : theme.swiftUIColor("state-done", fallback: .green))
                    VStack(alignment: .leading, spacing: 2) {
                        if meta.approvalGated {
                            Text("Approval-Gated")
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                        }
                        Text(meta.summary)
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(p.secondaryText)
                    }
                }
                .padding(8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 7))

                ForEach(meta.paramFields) { field in
                    VStack(alignment: .leading, spacing: 3) {
                        Text(field.label)
                            .font(.system(size: theme.pointSize(.micro) + 0.5, weight: .medium))
                            .foregroundStyle(p.secondaryText)
                        if field.multiline {
                            TextEditor(text: Binding(
                                get: { node.config.actionParams?[field.key] ?? "" },
                                set: { val in
                                    patchNode(node.id, workflow: workflow) {
                                        var params = $0.config.actionParams ?? [:]
                                        if val.isEmpty {
                                            params.removeValue(forKey: field.key)
                                        } else {
                                            params[field.key] = val
                                        }
                                        $0.config.actionParams = params.isEmpty ? nil : params
                                    }
                                }
                            ))
                            .font(.system(size: 11.5, design: .monospaced))
                            .frame(minHeight: 62)
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                            .disabled(disabled)
                        } else {
                            TextField(field.placeholder, text: Binding(
                                get: { node.config.actionParams?[field.key] ?? "" },
                                set: { val in
                                    patchNode(node.id, workflow: workflow) {
                                        var params = $0.config.actionParams ?? [:]
                                        if val.isEmpty {
                                            params.removeValue(forKey: field.key)
                                        } else {
                                            params[field.key] = val
                                        }
                                        $0.config.actionParams = params.isEmpty ? nil : params
                                    }
                                }
                            ))
                            .textFieldStyle(.roundedBorder)
                            .font(.system(size: 12))
                            .disabled(disabled)
                        }
                    }
                }
            }
        }
    }

    private func agentInspector(workflow: API.Workflow, node: API.WorkflowNode, disabled: Bool, p: NativePalette) -> some View {
        let webEnabled = node.config.web == true
        let currentScopes = Set(node.config.toolScopes ?? [])
        let harness = node.config.harnessOverride ?? ""

        return VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Persona")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                Picker("Persona", selection: Binding(
                    get: { node.config.personaId ?? "" },
                    set: { val in patchNode(node.id, workflow: workflow) { $0.config.personaId = val.isEmpty ? nil : val } }
                )) {
                    Text("Default chat persona").tag("")
                    ForEach(personas, id: \.id) { person in
                        Text(person.name).tag(person.id)
                    }
                }
                .labelsHidden()
                .disabled(disabled)
            }

            Toggle("Read the web", isOn: Binding(
                get: { webEnabled },
                set: { val in
                    patchNode(node.id, workflow: workflow) {
                        $0.config.web = val ? true : nil
                        if val { $0.config.toolScopes = nil }
                    }
                }
            ))
            .disabled(disabled)

            Toggle("Generate images", isOn: Binding(
                get: { node.config.images ?? false },
                set: { val in patchNode(node.id, workflow: workflow) { $0.config.images = val ? true : nil } }
            ))
            .disabled(disabled)

            Toggle("Pass/fail check", isOn: Binding(
                get: { node.config.check ?? false },
                set: { val in
                    patchNode(node.id, workflow: workflow) {
                        $0.config.check = val ? true : nil
                        if !val { $0.config.retryFrom = nil; $0.config.maxAttempts = nil }
                    }
                }
            ))
            .disabled(disabled)

            Divider()

            // Opt-in Cross-App Tool Scopes
            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text("OPT-IN TOOL SCOPES")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                    Spacer()
                    if !currentScopes.isEmpty {
                        Text("\(currentScopes.count) enabled")
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(p.accent)
                    }
                }

                if webEnabled {
                    Text("Workspace tool scopes are locked off while “Read the web” is enabled (prevents prompt-injection exfiltration).")
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                } else {
                    LazyVGrid(columns: [GridItem(.flexible(), spacing: 5), GridItem(.flexible(), spacing: 5)], spacing: 5) {
                        ForEach(AutomationsCatalog.toolScopes) { scope in
                            let on = currentScopes.contains(scope.scope)
                            Button {
                                patchNode(node.id, workflow: workflow) { n in
                                    var next = n.config.toolScopes ?? []
                                    if let idx = next.firstIndex(of: scope.scope) {
                                        next.remove(at: idx)
                                    } else {
                                        next.append(scope.scope)
                                    }
                                    n.config.toolScopes = next.isEmpty ? nil : next
                                }
                            } label: {
                                HStack(spacing: 4) {
                                    Image(systemName: on ? "checkmark.circle.fill" : scope.icon)
                                        .font(.system(size: 10, weight: .semibold))
                                        .foregroundStyle(on ? p.accent : p.tertiaryText)
                                    Text(scope.label)
                                        .font(.system(size: theme.pointSize(.micro), weight: on ? .semibold : .regular))
                                        .foregroundStyle(on ? p.text : p.secondaryText)
                                        .lineLimit(1)
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(.horizontal, 7)
                                .padding(.vertical, 5)
                                .background(
                                    on ? theme.swiftUIColor("accent-soft", fallback: p.selected) : p.surface,
                                    in: RoundedRectangle(cornerRadius: 6)
                                )
                                .overlay(
                                    RoundedRectangle(cornerRadius: 6)
                                        .stroke(on ? p.accent.opacity(0.6) : p.border)
                                )
                            }
                            .buttonStyle(.plain)
                            .disabled(disabled)
                        }
                    }
                }
            }

            Divider()

            // Model & Local Model Pinning
            VStack(alignment: .leading, spacing: 6) {
                Text("HARNESS & MODEL PINNING")
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(p.tertiaryText)

                Picker("Harness", selection: Binding(
                    get: { harness },
                    set: { val in
                        patchNode(node.id, workflow: workflow) {
                            $0.config.harnessOverride = val.isEmpty ? nil : val
                            if val.isEmpty { $0.config.modelOverride = nil }
                        }
                    }
                )) {
                    Text("Workspace default").tag("")
                    Text("Local (MLX / Ollama / Apple FM)").tag("local")
                    Text("Claude").tag("claude")
                    Text("Codex").tag("codex")
                    Text("Antigravity").tag("antigravity")
                }
                .labelsHidden()
                .disabled(disabled)

                if harness == "local" {
                    HStack(spacing: 5) {
                        Image(systemName: "lock.shield.fill")
                            .font(.system(size: 10))
                            .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                        Text("Runs 100% locally — free and offline.")
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                    }

                    if !localModels.isEmpty {
                        Picker("Local model", selection: Binding(
                            get: { node.config.modelOverride ?? "" },
                            set: { val in
                                patchNode(node.id, workflow: workflow) {
                                    $0.config.modelOverride = val.isEmpty ? nil : val
                                }
                            }
                        )) {
                            Text("Default local model").tag("")
                            ForEach(localModels) { lm in
                                Text("\(lm.modelId) (\(lm.providerName))").tag(lm.modelId)
                            }
                        }
                        .labelsHidden()
                        .disabled(disabled)
                    }
                }

                if !harness.isEmpty {
                    TextField("Optional model ID override", text: Binding(
                        get: { node.config.modelOverride ?? "" },
                        set: { val in
                            patchNode(node.id, workflow: workflow) {
                                $0.config.modelOverride = val.isEmpty ? nil : val
                            }
                        }
                    ))
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 11.5, design: .monospaced))
                    .disabled(disabled)
                }
            }
        }
    }

    private func attachedTriggersSection(workflow: API.Workflow, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("ATTACHED EVENT TRIGGERS")
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                Spacer()
                Button {
                    editingTrigger = nil
                    showTriggerBuilder = true
                } label: {
                    Label("Add", systemImage: "plus")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .foregroundStyle(p.accent)
                }
                .buttonStyle(.plain)
            }

            if workflowTriggers.isEmpty {
                Text("Manual / chat only. Click Add to attach a Recording, Calendar, Mail, PR, Knowledge, or Webhook trigger.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
            } else {
                VStack(spacing: 6) {
                    ForEach(workflowTriggers) { trig in
                        let meta = AutomationsCatalog.triggerMeta(for: trig.kind)
                        HStack(spacing: 6) {
                            Image(systemName: meta.icon)
                                .font(.system(size: 11, weight: .semibold))
                                .foregroundStyle(trig.enabled ? p.accent : p.tertiaryText)
                            VStack(alignment: .leading, spacing: 1) {
                                Text(trig.name)
                                    .font(.system(size: theme.pointSize(.micro) + 0.5, weight: .semibold))
                                    .lineLimit(1)
                                Text(meta.shortLabel + (trig.enabled ? " · Live" : " · Paused"))
                                    .font(.system(size: theme.pointSize(.micro)))
                                    .foregroundStyle(p.tertiaryText)
                            }
                            Spacer(minLength: 4)
                            Button {
                                testingTrigger = trig
                            } label: {
                                Image(systemName: "flask")
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.secondaryText)
                            }
                            .buttonStyle(.plain)
                            .help("Dry-run test trigger")

                            Button {
                                editingTrigger = trig
                                showTriggerBuilder = true
                            } label: {
                                Image(systemName: "pencil")
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.secondaryText)
                            }
                            .buttonStyle(.plain)
                            .help("Edit trigger")
                        }
                        .padding(8)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                        .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))
                    }
                }
            }
        }
    }

    private func paletteIcon(for type: API.WorkflowNode.TypeValue) -> String {
        switch type {
        case .trigger: return "bolt.fill"
        case .enrich: return "wand.and.stars"
        case .agent: return "sparkles"
        case .branch: return "arrow.triangle.branch"
        case .action: return "gearshape.2.fill"
        case .gate: return "hand.raised.fill"
        case .wiki: return "doc.text"
        case .library: return "books.vertical"
        case .ticket: return "checklist"
        case .chat: return "bubble.left"
        default: return "circle"
        }
    }

    // MARK: - Graph Editing & Persistence

    private func activeGraph(for workflow: API.Workflow) -> API.WorkflowGraph {
        if loadedWorkflowId == workflow.id, let draftGraph { return draftGraph }
        return workflow.draft
    }

    private func syncDraftIfNeeded(_ workflow: API.Workflow) {
        loadedWorkflowId = workflow.id
        draftGraph = workflow.draft
    }

    private func addNode(type: API.WorkflowNode.TypeValue, label: String, workflow: API.Workflow) {
        let graph = activeGraph(for: workflow)
        let id = WorkflowsLogic.newNodeId(in: graph, type: type)
        let shift = Double(graph.nodes.count % 6) * 28.0
        let center = viewport.screenToGraph(GraphPoint(x: 280 + shift, y: 180 + shift))
        var config = API.WorkflowNode.Config()
        if type == .branch {
            config.conditionOp = "contains"
        } else if type == .action {
            config.actionKind = "create_reminder"
        }
        let newNode = API.WorkflowNode(config: config, id: id, title: label, type: type, x: center.x, y: center.y)
        let next = API.WorkflowGraph(edges: graph.edges, nodes: graph.nodes + [newNode])
        selectedEdgeId = nil
        selectedNodeId = id
        scheduleSave(next, workflow: workflow)
    }

    private func moveNode(id: String, to origin: GraphPoint, workflow: API.Workflow) {
        patchNode(id, workflow: workflow) {
            $0.x = origin.x
            $0.y = origin.y
        }
    }

    private func connect(from: String, to: String, workflow: API.Workflow) {
        let graph = activeGraph(for: workflow)
        guard WorkflowsLogic.canConnect(in: graph, from: from, to: to) else { return }
        let isBranchSource = graph.nodes.first(where: { $0.id == from })?.type == .branch
        let existingFromBranch = graph.edges.filter { $0.from == from }
        let defaultCondition: String? = {
            guard isBranchSource else { return nil }
            if !existingFromBranch.contains(where: { $0.condition == "true" }) { return "true" }
            if !existingFromBranch.contains(where: { $0.condition == "false" }) { return "false" }
            return "default"
        }()
        let edge = API.WorkflowEdge(condition: defaultCondition, from: from, label: nil, to: to)
        let next = API.WorkflowGraph(edges: graph.edges + [edge], nodes: graph.nodes)
        scheduleSave(next, workflow: workflow)
    }

    private func deleteEdge(id: String, workflow: API.Workflow) {
        let graph = activeGraph(for: workflow)
        let next = API.WorkflowGraph(edges: graph.edges.filter { "\($0.from)->\($0.to)" != id }, nodes: graph.nodes)
        selectedEdgeId = nil
        scheduleSave(next, workflow: workflow)
    }

    private func patchNode(_ id: String, workflow: API.Workflow, mutate: (inout API.WorkflowNode) -> Void) {
        let graph = activeGraph(for: workflow)
        let nodes = graph.nodes.map { node -> API.WorkflowNode in
            guard node.id == id else { return node }
            var copy = node
            mutate(&copy)
            return copy
        }
        scheduleSave(API.WorkflowGraph(edges: graph.edges, nodes: nodes), workflow: workflow)
    }

    private func patchEdge(from: String, to: String, workflow: API.Workflow, mutate: (inout API.WorkflowEdge) -> Void) {
        let graph = activeGraph(for: workflow)
        let edges = graph.edges.map { edge -> API.WorkflowEdge in
            guard edge.from == from && edge.to == to else { return edge }
            var copy = edge
            mutate(&copy)
            return copy
        }
        scheduleSave(API.WorkflowGraph(edges: edges, nodes: graph.nodes), workflow: workflow)
    }

    private func scheduleSave(_ next: API.WorkflowGraph, workflow: API.Workflow) {
        draftGraph = next
        loadedWorkflowId = workflow.id
        saveTask?.cancel()
        saveTask = Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(650))
            guard !Task.isCancelled else { return }
            await saveNow(next, workflowId: workflow.id)
        }
    }

    private func flushPendingSave() {
        saveTask?.cancel()
        saveTask = nil
        if let id = loadedWorkflowId, let graph = draftGraph {
            Task { await saveNow(graph, workflowId: id) }
        }
    }

    private func saveNow(_ graph: API.WorkflowGraph, workflowId: String) async {
        saving = true
        actionError = nil
        defer { saving = false }
        do {
            let updated = try await context.store.mutate(
                API.updateWorkflow(id: workflowId, body: API.WorkflowPatch(description: nil, graph: graph, name: nil))
            )
            context.store.setData(updated, for: API.getWorkflow(id: workflowId))
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func publishWorkflow(_ workflow: API.Workflow) async {
        publishing = true
        actionError = nil
        defer { publishing = false }
        saveTask?.cancel()
        if let graph = draftGraph {
            await saveNow(graph, workflowId: workflow.id)
        }
        do {
            let updated = try await context.store.mutate(API.publishWorkflow(id: workflow.id))
            context.store.setData(updated, for: workflowRequest)
            draftGraph = updated.draft
            _ = await context.store.refetch(Self.triggersRequest)
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func resolveProposal(_ proposalId: String, action: API.ResolveWorkflowProposalAction, workflow: API.Workflow) async {
        resolvingProposal = true
        actionError = nil
        defer { resolvingProposal = false }
        do {
            let updated = try await context.store.mutate(
                API.resolveWorkflowProposal(id: workflow.id, proposalId: proposalId, action: action)
            )
            context.store.setData(updated, for: workflowRequest)
            draftGraph = updated.draft
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func autoLayout(workflow: API.Workflow, graph: API.WorkflowGraph) async {
        do {
            let elk = try await ELKLayoutEngine.shared.layout(graph: WorkflowsLogic.toELKGraph(graph))
            let laid = WorkflowsLogic.applyingELKLayout(elk, to: graph)
            scheduleSave(laid, workflow: workflow)
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func publishChrome(workflow: API.Workflow, graph: API.WorkflowGraph) {
        let preview = !workflow.proposals.isEmpty
        let version = workflow.publishedVersion > 0
            ? "v\(workflow.publishedVersion)\(workflow.unpublishedChanges ? " · edited" : "")"
            : "Draft"
        let status = saving ? "Saving\u{2026}" : "Saved"
        let selectedNode = selectedNodeId.flatMap { id in graph.nodes.first { $0.id == id } }
        let sections = WorkflowsLogic.buildWorkflowInspectorSections(
            workflow: workflow,
            graph: graph,
            selectedNode: selectedNode,
            personas: personas,
            preview: preview,
            error: actionError
        )
        context.chrome = NativeChrome(
            title: workflow.name,
            subtitle: "\(version) · \(status)",
            toolbarItems: [
                ShellToolbarItem(
                    id: "workflow.publish",
                    label: WorkflowsLogic.publishButtonLabel(publishing: publishing),
                    icon: "upload",
                    kind: .button,
                    disabled: !WorkflowsLogic.canPublish(workflow: workflow, publishing: publishing, preview: preview),
                    accent: true,
                    showsLabel: true
                ),
            ],
            inspector: InspectorModel(
                id: "workflow-editor",
                open: inspectorOpen,
                activeTabId: "details",
                tabs: [InspectorTab(id: "details", label: "Details", icon: "sliders", kind: .native, sections: sections)]
            ),
            navigator: WorkflowsLogic.buildWorkflowPaletteNavModel(disabled: preview)
        )
    }

    private func handleCommand(_ command: NativeCommand, workflow: API.Workflow) {
        switch command {
        case .inspectorVisibility(let open):
            inspectorOpen = open
            context.chrome.inspector?.open = open
        case .inspectorSelectTab:
            inspectorOpen = true
            context.chrome.inspector?.open = true
        case .navActivate(let navId, let itemId, _) where navId == WorkflowsLogic.paletteNavId:
            guard workflow.proposals.isEmpty else { return }
            if let item = WorkflowsLogic.palette.flatMap(\.items).first(where: { $0.type.rawValue == itemId }) {
                addNode(type: item.type, label: item.label, workflow: workflow)
            }
        case .toolbarAction(let itemId, _) where itemId == "workflow.publish":
            Task { await publishWorkflow(workflow) }
        case .inspectorAction(_, let actionId, let itemId, _):
            if actionId == "delete_node", let id = selectedNodeId, workflow.proposals.isEmpty {
                let next = WorkflowsLogic.removeNode(from: activeGraph(for: workflow), id: id)
                selectedNodeId = nil
                scheduleSave(next, workflow: workflow)
            } else if actionId == "select_issue_node", let itemId, !itemId.hasPrefix("issue:") {
                selectedEdgeId = nil
                selectedNodeId = itemId
            }
        default:
            break
        }
    }
}

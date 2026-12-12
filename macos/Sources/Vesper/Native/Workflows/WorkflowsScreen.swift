import SwiftUI
import VesperCore

/// `/workflows`: Unified Workflows & Event-Driven Automations Hub.
/// Tabs: Workflows, Event Triggers, Flagship Templates, and Activity Log.
struct WorkflowsScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    private enum HubTab: String, CaseIterable, Identifiable {
        case workflows
        case triggers
        case templates
        case activity

        var id: String { rawValue }
    }

    @State private var activeTab: HubTab = .workflows
    @State private var newName = ""
    @State private var creating = false
    @State private var deletingId: String?
    @State private var pendingDelete: API.Workflow?
    @State private var pendingDeleteTrigger: WorkflowTrigger?
    @State private var triggerBuilderWorkflowId: String?
    @State private var editingTrigger: WorkflowTrigger?
    @State private var showTriggerBuilder = false
    @State private var testingTrigger: WorkflowTrigger?
    @State private var installingTemplateSlug: String?
    @State private var rotatedSecretBanner: (triggerName: String, secret: String)?
    @State private var activityFilter = "all"
    @State private var actionError: String?

    private static let workflowsRequest = API.listWorkflows()
    private static let runsRequest = API.listWorkflowRuns()
    private static let triggersRequest = AutomationsAPI.listTriggers()
    private static let eventsRequest = AutomationsAPI.listEvents(limit: 60)
    private static let templatesRequest = AutomationsAPI.listTemplates()
    private static let spacesRequest = API.listChatSpaces()

    private var workflowsEntry: QueryEntry<API.Workflows> { context.store.entry(Self.workflowsRequest) }
    private var runsEntry: QueryEntry<API.WorkflowRuns> { context.store.entry(Self.runsRequest) }
    private var triggersEntry: QueryEntry<WorkflowTriggersResponse> { context.store.entry(Self.triggersRequest) }
    private var eventsEntry: QueryEntry<AutomationEventsResponse> { context.store.entry(Self.eventsRequest) }
    private var templatesEntry: QueryEntry<AutomationTemplatesResponse> { context.store.entry(Self.templatesRequest) }
    private var spaces: [API.ChatSpace] { context.store.entry(Self.spacesRequest).data?.spaces ?? [] }

    var body: some View {
        let p = theme.palette
        let workflows = workflowsEntry.data?.workflows ?? []
        let runs = Array((runsEntry.data?.runs ?? []).prefix(20))
        let triggers = triggersEntry.data?.triggers ?? []
        let events = eventsEntry.data?.events ?? []
        let templates = templatesEntry.data?.templates ?? []
        let findEntries = buildFindEntries(workflows: workflows, runs: runs, triggers: triggers, events: events, templates: templates)
        let findTexts = findEntries.map(\.text)

        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    header(workflows: workflows, triggers: triggers, events: events, templates: templates, p: p)

                    tabBar(
                        workflowCount: workflows.count,
                        triggerCount: triggers.count,
                        activeTriggerCount: triggers.filter(\.enabled).count,
                        templateCount: templates.count,
                        eventCount: events.count,
                        p: p
                    )

                    if let message = actionError ?? workflowsEntry.error?.userMessage {
                        errorBanner(message)
                    }

                    if let rotated = rotatedSecretBanner {
                        rotatedSecretCard(triggerName: rotated.triggerName, secret: rotated.secret, p: p)
                    }

                    switch activeTab {
                    case .workflows:
                        workflowsTab(workflows: workflows, triggers: triggers, runs: runs, templates: templates, p: p)
                    case .triggers:
                        triggersTab(triggers: triggers, workflows: workflows, p: p)
                    case .templates:
                        templatesTab(templates: templates, p: p)
                    case .activity:
                        activityTab(events: events, p: p)
                    }
                }
                .padding(.horizontal, 28)
                .padding(.vertical, 24)
                .frame(maxWidth: 980, alignment: .leading)
            }
            .onChange(of: context.find.current) { _, idx in
                guard let idx, idx < findEntries.count else { return }
                withAnimation(.easeOut(duration: 0.16)) {
                    proxy.scrollTo(findEntries[idx].id, anchor: .center)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .onChange(of: findTexts, initial: true) { _, next in
            context.find.texts = next
        }
        .task {
            context.store.load(Self.workflowsRequest)
            context.store.load(Self.runsRequest)
            context.store.load(Self.triggersRequest)
            context.store.load(Self.eventsRequest)
            context.store.load(Self.templatesRequest)
            context.store.load(Self.spacesRequest)
        }
        .onAppear {
            context.store.observe(Self.workflowsRequest)
            context.store.observe(Self.runsRequest)
            context.store.observe(Self.triggersRequest)
            context.store.observe(Self.eventsRequest)
            publishChrome(workflows: workflows, runs: runs)
            context.onCommand = { handleCommand($0) }
        }
        .onChange(of: workflows.map(\.id)) { _, _ in
            publishChrome(workflows: workflows, runs: runs)
        }
        .onChange(of: runs.map(\.id)) { _, _ in
            publishChrome(workflows: workflows, runs: runs)
        }
        .onDisappear {
            context.find.texts = []
            context.store.stopObserving(Self.workflowsRequest.key)
            context.store.stopObserving(Self.runsRequest.key)
            context.store.stopObserving(Self.triggersRequest.key)
            context.store.stopObserving(Self.eventsRequest.key)
        }
        .sheet(isPresented: $showTriggerBuilder) {
            TriggerBuilderSheet(
                workflows: workflows,
                spaces: spaces,
                existing: editingTrigger,
                preselectedWorkflowId: triggerBuilderWorkflowId
            ) { _ in
                Task {
                    _ = await context.store.refetch(Self.triggersRequest)
                    _ = await context.store.refetch(Self.eventsRequest)
                }
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .sheet(item: $testingTrigger) { trigger in
            TriggerTestSheet(trigger: trigger) { runId in
                context.navigate("/workflows/runs/\(runId)")
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .confirmationDialog(
            "Delete \(pendingDelete?.name ?? "workflow")?",
            isPresented: Binding(
                get: { pendingDelete != nil },
                set: { if !$0 { pendingDelete = nil } }
            ),
            titleVisibility: .visible
        ) {
            Button("Delete workflow", role: .destructive) {
                if let target = pendingDelete {
                    Task { await deleteWorkflow(target) }
                }
            }
            Button("Cancel", role: .cancel) { pendingDelete = nil }
        } message: {
            Text("Runs already started keep going. Attached event triggers are removed.")
        }
        .confirmationDialog(
            "Delete trigger \u{201C}\(pendingDeleteTrigger?.name ?? "")\u{201D}?",
            isPresented: Binding(
                get: { pendingDeleteTrigger != nil },
                set: { if !$0 { pendingDeleteTrigger = nil } }
            ),
            titleVisibility: .visible
        ) {
            Button("Delete trigger", role: .destructive) {
                if let target = pendingDeleteTrigger {
                    Task { await deleteTrigger(target) }
                }
            }
            Button("Cancel", role: .cancel) { pendingDeleteTrigger = nil }
        } message: {
            Text("The workflow itself stays intact and can still be run manually.")
        }
    }

    // MARK: - Header & Tab Bar

    private func buildFindEntries(
        workflows: [API.Workflow],
        runs: [API.WorkflowRun],
        triggers: [WorkflowTrigger],
        events: [AutomationEvent],
        templates: [AutomationTemplate]
    ) -> [(id: String, text: String)] {
        switch activeTab {
        case .workflows:
            let wf = workflows.map { ("wf:\($0.id)", $0.name) }
            let rn = runs.map { ("wfrun:\($0.id)", "\($0.name) \($0.input)") }
            return wf + rn
        case .triggers:
            return triggers.map { ("trig:\($0.id)", "\($0.name) \($0.workflowName) \($0.kind)") }
        case .templates:
            return templates.map { ("tpl:\($0.slug)", "\($0.name) \($0.tagline) \($0.description) \($0.category)") }
        case .activity:
            let filtered = events.filter { ev in
                switch activityFilter {
                case "fired": return ev.status == "fired"
                case "dry_run": return ev.status == "dry_run"
                case "filtered": return ev.status == "filtered" || ev.status == "deduped"
                case "blocked": return ev.status == "error" || ev.status == "rate_limited" || ev.status == "loop_blocked"
                default: return true
                }
            }
            return filtered.map { ("act:\($0.id)", "\($0.triggerName) \($0.workflowName) \($0.detail) \($0.status)") }
        }
    }

    private func header(
        workflows: [API.Workflow],
        triggers: [WorkflowTrigger],
        events: [AutomationEvent],
        templates: [AutomationTemplate],
        p: NativePalette
    ) -> some View {
        let activeTriggers = triggers.filter(\.enabled).count
        let totalFires = triggers.reduce(0) { $0 + $1.runCount }

        return HStack(alignment: .top, spacing: 16) {
            VStack(alignment: .leading, spacing: 5) {
                Text("Workflows & Automations")
                    .vesperText(.display, theme)
                Text("Wire Recordings, Calendar, Mail, Knowledge, Sheets, and Webhooks into branching cross-app pipelines — or run steps offline on local models.")
                    .vesperText(.reading, theme)
                    .foregroundStyle(p.secondaryText)
            }

            Spacer(minLength: 12)

            HStack(spacing: 8) {
                if activeTriggers > 0 {
                    HStack(spacing: 5) {
                        Circle()
                            .fill(theme.swiftUIColor("state-done", fallback: .green))
                            .frame(width: 6.5, height: 6.5)
                        Text("\(activeTriggers) Live")
                            .font(.system(size: theme.pointSize(.micro) + 1, weight: .semibold))
                            .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                        if totalFires > 0 {
                            Text("\u{00B7} \(totalFires) fired")
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .foregroundStyle(p.secondaryText)
                        }
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(p.surface, in: Capsule())
                    .overlay(Capsule().stroke(p.border))
                }

                Button {
                    openTriggerBuilder(existing: nil, workflowId: workflows.first?.id)
                } label: {
                    Label("New Trigger", systemImage: "bolt.badge.plus")
                }
                .buttonStyle(.vesper(.primary))
                .disabled(workflows.isEmpty)
                .help(workflows.isEmpty ? "Create or install a workflow first" : "Attach an event trigger to a workflow")
            }
        }
    }

    private func tabBar(
        workflowCount: Int,
        triggerCount: Int,
        activeTriggerCount: Int,
        templateCount: Int,
        eventCount: Int,
        p: NativePalette
    ) -> some View {
        HStack(spacing: 6) {
            tabPill(tab: .workflows, title: "Workflows", icon: "point.3.connected.trianglepath.dotted", badge: workflowCount > 0 ? "\(workflowCount)" : nil, p: p)
            tabPill(
                tab: .triggers,
                title: "Event Triggers",
                icon: "bolt.fill",
                badge: triggerCount > 0 ? "\(activeTriggerCount)/\(triggerCount)" : nil,
                p: p
            )
            tabPill(tab: .templates, title: "Flagship Templates", icon: "sparkles", badge: templateCount > 0 ? "\(templateCount)" : nil, p: p)
            tabPill(tab: .activity, title: "Activity Log", icon: "clock.arrow.circlepath", badge: eventCount > 0 ? "\(eventCount)" : nil, p: p)
            Spacer()
        }
        .padding(4)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    private func tabPill(tab: HubTab, title: String, icon: String, badge: String?, p: NativePalette) -> some View {
        let active = activeTab == tab
        return Button {
            activeTab = tab
        } label: {
            HStack(spacing: 6) {
                Image(systemName: icon)
                    .font(.system(size: 11, weight: .semibold))
                Text(title)
                    .font(.system(size: theme.pointSize(.small), weight: active ? .semibold : .medium))
                if let badge {
                    Text(badge)
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                        .foregroundStyle(active ? p.accent : p.tertiaryText)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(
                            active ? p.accent.opacity(0.14) : p.background.opacity(0.7),
                            in: Capsule()
                        )
                }
            }
            .foregroundStyle(active ? p.text : p.secondaryText)
            .padding(.horizontal, 11)
            .padding(.vertical, 6)
            .background(active ? p.background : Color.clear, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).stroke(active ? p.border : Color.clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    // MARK: - Tab 1: Workflows

    @ViewBuilder
    private func workflowsTab(
        workflows: [API.Workflow],
        triggers: [WorkflowTrigger],
        runs: [API.WorkflowRun],
        templates: [AutomationTemplate],
        p: NativePalette
    ) -> some View {
        if !workflows.isEmpty {
            createForm
        }

        if workflowsEntry.data == nil && workflowsEntry.error == nil {
            SkeletonBar(height: 96)
        } else if workflows.isEmpty {
            emptyState(templates: templates, p: p)
        } else {
            workflowList(workflows, triggers: triggers, p: p)
        }

        if !runs.isEmpty {
            recentRunsSection(runs, p: p)
        }
    }

    private var createForm: some View {
        HStack(spacing: 8) {
            TextField("New workflow name", text: $newName)
                .textFieldStyle(.roundedBorder)
                .frame(maxWidth: 380)
                .onSubmit {
                    if !newName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        Task { await createWorkflow() }
                    }
                }
            Button(creating ? "Creating\u{2026}" : "Create Workflow") {
                Task { await createWorkflow() }
            }
            .buttonStyle(.vesper(.primary))
            .disabled(newName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || creating)
        }
    }

    private func emptyState(templates: [AutomationTemplate], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("No workflows yet")
                .vesperText(.heading, theme)
            Text("Create a blank workflow below, or install one of the 1-click flagship automations (Pre-Meeting Brief, Post-Meeting Follow-Up, Receipt & Travel Intake).")
                .vesperText(.body, theme)
                .foregroundStyle(p.secondaryText)
            HStack(spacing: 10) {
                createForm
                if !templates.isEmpty {
                    Button {
                        activeTab = .templates
                    } label: {
                        Label("Browse Flagship Templates", systemImage: "sparkles")
                    }
                    .buttonStyle(.vesper(.outline))
                }
            }
        }
        .padding(20)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(p.border))
    }

    private func workflowList(_ workflows: [API.Workflow], triggers: [WorkflowTrigger], p: NativePalette) -> some View {
        let triggersByWorkflow = Dictionary(grouping: triggers, by: \.workflowId)
        return VStack(spacing: 10) {
            ForEach(workflows, id: \.id) { workflow in
                let wfTriggers = triggersByWorkflow[workflow.id] ?? []
                let hasBranch = workflow.draft.nodes.contains { $0.type == .branch }
                let hasAction = workflow.draft.nodes.contains { $0.type == .action }
                let hasLocal = workflow.draft.nodes.contains { $0.config.harnessOverride == "local" }

                VStack(alignment: .leading, spacing: 8) {
                    HStack(alignment: .center, spacing: 12) {
                        Button {
                            context.navigate("/workflows/\(workflow.id)")
                        } label: {
                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 7) {
                                    Text(workflow.name)
                                        .vesperText(.body, theme)
                                        .fontWeight(.semibold)
                                        .foregroundStyle(p.text)
                                    Text(versionBadge(workflow))
                                        .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                                        .foregroundStyle(workflow.publishedVersion > 0 ? theme.swiftUIColor("state-done", fallback: .green) : p.tertiaryText)
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 1.5)
                                        .background(
                                            (workflow.publishedVersion > 0
                                                ? theme.swiftUIColor("state-done", fallback: .green).opacity(0.12)
                                                : theme.swiftUIColor("surface-sunken", fallback: p.background)),
                                            in: Capsule()
                                        )
                                    Text("\(workflow.draft.nodes.count) nodes")
                                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                        .foregroundStyle(p.tertiaryText)
                                    if hasBranch {
                                        TonePill(label: "Branching", tone: "human")
                                    }
                                    if hasAction {
                                        TonePill(label: "Actions", tone: "done")
                                    }
                                    if hasLocal {
                                        TonePill(label: "Local Model", tone: "accent")
                                    }
                                }
                                if !workflow.description.isEmpty {
                                    Text(workflow.description)
                                        .vesperText(.small, theme)
                                        .foregroundStyle(p.secondaryText)
                                        .lineLimit(2)
                                }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)

                        Button {
                            openTriggerBuilder(existing: nil, workflowId: workflow.id)
                        } label: {
                            Label("Add Trigger", systemImage: "bolt")
                        }
                        .buttonStyle(.vesper(.outline))

                        Button("Edit") {
                            context.navigate("/workflows/\(workflow.id)")
                        }
                        .buttonStyle(.vesper(.outline))

                        Button {
                            pendingDelete = workflow
                        } label: {
                            Image(systemName: "trash")
                                .font(.system(size: 11.5))
                                .foregroundStyle(p.tertiaryText)
                        }
                        .buttonStyle(.plain)
                        .disabled(deletingId == workflow.id)
                        .help("Delete workflow")
                    }

                    if !wfTriggers.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 6) {
                                ForEach(wfTriggers) { trig in
                                    let meta = AutomationsCatalog.triggerMeta(for: trig.kind)
                                    Button {
                                        activeTab = .triggers
                                    } label: {
                                        HStack(spacing: 5) {
                                            Circle()
                                                .fill(trig.enabled ? theme.swiftUIColor("state-done", fallback: .green) : p.tertiaryText)
                                                .frame(width: 5.5, height: 5.5)
                                            Image(systemName: meta.icon)
                                                .font(.system(size: 9.5, weight: .semibold))
                                                .foregroundStyle(trig.enabled ? p.accent : p.tertiaryText)
                                            Text(trig.name)
                                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                                .foregroundStyle(p.secondaryText)
                                                .lineLimit(1)
                                            if trig.runCount > 0 {
                                                Text("(\(trig.runCount))")
                                                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                                    .foregroundStyle(p.tertiaryText)
                                            }
                                        }
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 3)
                                        .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: Capsule())
                                        .overlay(Capsule().stroke(p.border))
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                        }
                    }
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 12)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 11))
                .overlay(RoundedRectangle(cornerRadius: 11).stroke(p.border))
                .id("wf:\(workflow.id)")
            }
        }
    }

    private func recentRunsSection(_ runs: [API.WorkflowRun], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Recent Runs")
                .vesperText(.heading, theme)
            VStack(spacing: 4) {
                ForEach(runs, id: \.id) { run in
                    Button {
                        context.navigate("/workflows/runs/\(run.id)")
                    } label: {
                        HStack(spacing: 12) {
                            Text(run.name)
                                .vesperText(.body, theme)
                                .fontWeight(.medium)
                                .lineLimit(1)
                            Spacer(minLength: 8)
                            Text(run.input)
                                .vesperText(.small, theme)
                                .foregroundStyle(p.tertiaryText)
                                .lineLimit(1)
                                .frame(maxWidth: 320, alignment: .trailing)
                            TonePill(
                                label: WorkflowsLogic.runStateLabel(run.state),
                                tone: WorkflowsLogic.runStateTone(run.state)
                            )
                        }
                        .padding(.horizontal, 12)
                        .padding(.vertical, 8)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .background(p.surface.opacity(0.75), in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border.opacity(0.6)))
                    .id("wfrun:\(run.id)")
                }
            }
        }
    }

    // MARK: - Tab 2: Event Triggers

    @ViewBuilder
    private func triggersTab(triggers: [WorkflowTrigger], workflows: [API.Workflow], p: NativePalette) -> some View {
        if triggersEntry.data == nil && triggersEntry.isFetching {
            SkeletonBar(height: 110)
        } else if triggers.isEmpty {
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 10) {
                    Image(systemName: "bolt.circle")
                        .font(.system(size: 24))
                        .foregroundStyle(p.accent)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("No event triggers yet")
                            .vesperText(.heading, theme)
                        Text("Attach an event trigger so a workflow fires automatically when a recording finishes, a meeting approaches, Mail Butler triages a receipt, a PR fails CI, or a local webhook arrives.")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.secondaryText)
                    }
                }
                HStack(spacing: 8) {
                    Button {
                        openTriggerBuilder(existing: nil, workflowId: workflows.first?.id)
                    } label: {
                        Label("Create Event Trigger", systemImage: "bolt.badge.plus")
                    }
                    .buttonStyle(.vesper(.primary))
                    .disabled(workflows.isEmpty)

                    Button {
                        activeTab = .templates
                    } label: {
                        Label("Install a Flagship Template", systemImage: "sparkles")
                    }
                    .buttonStyle(.vesper(.outline))
                }
            }
            .padding(20)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 12))
            .overlay(RoundedRectangle(cornerRadius: 12).stroke(p.border))
        } else {
            VStack(spacing: 10) {
                ForEach(triggers) { trigger in
                    triggerCard(trigger, p: p)
                        .id("trig:\(trigger.id)")
                }
            }
        }
    }

    private func triggerCard(_ trigger: WorkflowTrigger, p: NativePalette) -> some View {
        let meta = AutomationsCatalog.triggerMeta(for: trigger.kind)
        let base = (context.baseURL()?.absoluteString ?? "http://127.0.0.1:8000").trimmingCharacters(in: CharacterSet(charactersIn: "/"))

        return VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 12) {
                ZStack {
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .fill(
                            trigger.enabled
                                ? theme.swiftUIColor("accent-soft", fallback: p.selected)
                                : theme.swiftUIColor("surface-sunken", fallback: p.background)
                        )
                        .frame(width: 34, height: 34)
                    Image(systemName: meta.icon)
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(trigger.enabled ? p.accent : p.tertiaryText)
                }

                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        Text(trigger.name)
                            .font(.system(size: theme.pointSize(.body), weight: .semibold))
                            .foregroundStyle(p.text)
                        TonePill(label: meta.label, tone: trigger.enabled ? "accent" : "neutral")
                        if meta.untrusted {
                            TonePill(label: "Untrusted framing", tone: "human")
                        }
                        if trigger.workflowPublishedVersion == 0 {
                            TonePill(label: "Workflow is Draft", tone: "human")
                        }
                    }

                    HStack(spacing: 8) {
                        Button {
                            context.navigate("/workflows/\(trigger.workflowId)")
                        } label: {
                            HStack(spacing: 4) {
                                Image(systemName: "arrow.turn.down.right")
                                    .font(.system(size: 9.5))
                                Text(trigger.workflowName.isEmpty ? trigger.workflowId : trigger.workflowName)
                                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                            }
                            .foregroundStyle(p.accent)
                        }
                        .buttonStyle(.plain)

                        Text("\u{00B7} \(trigger.runCount) \(trigger.runCount == 1 ? "run" : "runs")")
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(p.tertiaryText)

                        if let firedAt = trigger.lastFiredAt, !firedAt.isEmpty {
                            Text("\u{00B7} Last fired \(APIDate.shortAgo(firedAt))")
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.tertiaryText)
                        }

                        if trigger.cooldownSeconds > 0 {
                            Text("\u{00B7} \(trigger.cooldownSeconds)s cooldown")
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .foregroundStyle(p.tertiaryText)
                        }
                        Text("\u{00B7} max \(trigger.maxRunsPerHour)/hr")
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                    }

                    if !trigger.filter.isEmpty {
                        HStack(spacing: 5) {
                            ForEach(trigger.filter.keys.sorted(), id: \.self) { key in
                                Text("\(key): \(trigger.filter[key] ?? "")")
                                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                    .foregroundStyle(p.secondaryText)
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 2)
                                    .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: Capsule())
                                    .overlay(Capsule().stroke(p.border))
                            }
                        }
                    }
                }

                Spacer(minLength: 8)

                HStack(spacing: 6) {
                    Toggle(
                        "",
                        isOn: Binding(
                            get: { trigger.enabled },
                            set: { next in toggleTriggerEnabled(trigger, enabled: next) }
                        )
                    )
                    .toggleStyle(.switch)
                    .labelsHidden()
                    .controlSize(.small)
                    .help(trigger.enabled ? "Pause trigger" : "Enable trigger")

                    Button {
                        testingTrigger = trigger
                    } label: {
                        Label("Test", systemImage: "flask")
                    }
                    .buttonStyle(.vesper(.outline))

                    Button("Edit") {
                        openTriggerBuilder(existing: trigger, workflowId: trigger.workflowId)
                    }
                    .buttonStyle(.vesper(.outline))

                    Button {
                        pendingDeleteTrigger = trigger
                    } label: {
                        Image(systemName: "trash")
                            .font(.system(size: 11.5))
                            .foregroundStyle(p.tertiaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Delete trigger")
                }
            }

            if trigger.kind == "webhook", !trigger.webhookPath.isEmpty {
                let fullURL = "\(base)\(trigger.webhookPath)"
                HStack(spacing: 8) {
                    Image(systemName: "link")
                        .font(.system(size: 10.5))
                        .foregroundStyle(p.tertiaryText)
                    Text(fullURL)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer()
                    Button("Copy URL") {
                        context.copyToClipboard(fullURL)
                        context.showToast(ToastItemModel(id: "wh.url.\(trigger.id)", title: "Copied webhook URL", tone: .success))
                    }
                    .buttonStyle(.plain)
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(p.accent)

                    Button("Rotate Secret") {
                        rotateWebhookSecret(trigger)
                    }
                    .buttonStyle(.plain)
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 7))
            }

            if !trigger.lastError.isEmpty {
                HStack(spacing: 6) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.system(size: 11))
                    Text(trigger.lastError)
                        .font(.system(size: theme.pointSize(.small)))
                        .lineLimit(2)
                }
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(
                    theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.10)),
                    in: RoundedRectangle(cornerRadius: 7)
                )
            }
        }
        .padding(14)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 11))
        .overlay(RoundedRectangle(cornerRadius: 11).stroke(p.border))
    }

    // MARK: - Tab 3: Flagship Templates

    private func templatesTab(templates: [AutomationTemplate], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Install a ready-made cross-app loop in one click. Each template creates a published workflow and a pre-wired event trigger you can customize or dry-run immediately.")
                .vesperText(.small, theme)
                .foregroundStyle(p.secondaryText)

            if templatesEntry.data == nil && templatesEntry.isFetching {
                SkeletonBar(height: 160)
            } else {
                VStack(spacing: 12) {
                    ForEach(templates) { tpl in
                        templateCard(tpl, p: p)
                            .id("tpl:\(tpl.slug)")
                    }
                }
            }
        }
    }

    private func templateCard(_ tpl: AutomationTemplate, p: NativePalette) -> some View {
        let trigMeta = AutomationsCatalog.triggerMeta(for: tpl.triggerKind)
        let installing = installingTemplateSlug == tpl.slug

        return VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .top, spacing: 12) {
                ZStack {
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .fill(theme.swiftUIColor("accent-soft", fallback: p.selected))
                        .frame(width: 40, height: 40)
                    Image(systemName: trigMeta.icon)
                        .font(.system(size: 17, weight: .semibold))
                        .foregroundStyle(p.accent)
                }

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 7) {
                        Text(tpl.name)
                            .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                            .foregroundStyle(p.text)
                        TonePill(label: tpl.category, tone: "neutral")
                        TonePill(label: trigMeta.label, tone: "accent")
                        if trigMeta.untrusted {
                            TonePill(label: "Untrusted isolation", tone: "human")
                        }
                    }
                    Text(tpl.tagline)
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.accent)
                    Text(tpl.description)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                        .fixedSize(horizontal: false, vertical: true)
                }

                Spacer(minLength: 10)

                Button {
                    installTemplate(tpl)
                } label: {
                    if installing {
                        HStack(spacing: 5) {
                            ProgressView().controlSize(.mini)
                            Text("Installing\u{2026}")
                        }
                    } else {
                        Label("Install & Open", systemImage: "arrow.down.circle.fill")
                    }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(installing)
            }

            // Mini visual step-chain preview
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach(Array(tpl.graph.nodes.enumerated()), id: \.element.id) { idx, node in
                        if idx > 0 {
                            Image(systemName: "arrow.right")
                                .font(.system(size: 9, weight: .semibold))
                                .foregroundStyle(p.tertiaryText)
                        }
                        HStack(spacing: 5) {
                            Image(systemName: miniNodeIcon(node))
                                .font(.system(size: 10, weight: .semibold))
                                .foregroundStyle(miniNodeColor(node, p: p))
                            Text(node.title)
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                .foregroundStyle(p.text)
                                .lineLimit(1)
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: Capsule())
                        .overlay(Capsule().stroke(miniNodeColor(node, p: p).opacity(0.35)))
                    }
                }
            }
        }
        .padding(16)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(p.border))
    }

    // MARK: - Tab 4: Activity Log

    private func activityTab(events: [AutomationEvent], p: NativePalette) -> some View {
        let filtered = events.filter { ev in
            switch activityFilter {
            case "fired": return ev.status == "fired"
            case "dry_run": return ev.status == "dry_run"
            case "filtered": return ev.status == "filtered" || ev.status == "deduped"
            case "blocked": return ev.status == "error" || ev.status == "rate_limited" || ev.status == "loop_blocked"
            default: return true
            }
        }

        return VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Picker("Status", selection: $activityFilter) {
                    Text("All (\(events.count))").tag("all")
                    Text("Fired").tag("fired")
                    Text("Dry Runs").tag("dry_run")
                    Text("Filtered / Deduped").tag("filtered")
                    Text("Blocked / Errors").tag("blocked")
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(maxWidth: 460)

                Spacer()

                Button {
                    Task { _ = await context.store.refetch(Self.eventsRequest) }
                } label: {
                    Label("Refresh", systemImage: "arrow.clockwise")
                }
                .buttonStyle(.vesper(.outline))
            }

            if filtered.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "clock.arrow.circlepath")
                        .font(.system(size: 22))
                        .foregroundStyle(p.tertiaryText)
                    Text("No automation activity yet")
                        .vesperText(.body, theme)
                        .fontWeight(.semibold)
                    Text("Dry-runs, live trigger fires, rate-limit holds, and loop-guard blocks are audited here.")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }
                .padding(28)
                .frame(maxWidth: .infinity)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).stroke(p.border))
            } else {
                VStack(spacing: 6) {
                    ForEach(filtered) { ev in
                        let st = AutomationsCatalog.eventStatusMeta(ev.status)
                        let kindMeta = AutomationsCatalog.triggerMeta(for: ev.eventKind)
                        HStack(alignment: .center, spacing: 10) {
                            Image(systemName: st.icon)
                                .font(.system(size: 12, weight: .semibold))
                                .foregroundStyle(eventToneColor(st.tone, p: p))
                                .frame(width: 22)

                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 6) {
                                    Text(ev.triggerName.isEmpty ? kindMeta.label : ev.triggerName)
                                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                        .foregroundStyle(p.text)
                                        .lineLimit(1)
                                    TonePill(label: st.label, tone: st.tone)
                                    if !ev.workflowName.isEmpty {
                                        Text("\u{2192} \(ev.workflowName)")
                                            .font(.system(size: theme.pointSize(.micro)))
                                            .foregroundStyle(p.secondaryText)
                                            .lineLimit(1)
                                    }
                                    if ev.causationDepth > 0 {
                                        Text("depth \(ev.causationDepth)")
                                            .font(.system(size: 9.5, design: .monospaced))
                                            .foregroundStyle(p.tertiaryText)
                                            .padding(.horizontal, 5)
                                            .padding(.vertical, 1)
                                            .background(p.background, in: Capsule())
                                    }
                                }
                                if !ev.detail.isEmpty {
                                    Text(ev.detail)
                                        .font(.system(size: theme.pointSize(.micro)))
                                        .foregroundStyle(p.secondaryText)
                                        .lineLimit(2)
                                }
                            }

                            Spacer(minLength: 8)

                            Text(APIDate.shortAgo(ev.createdAt))
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.tertiaryText)

                            if let runId = ev.workflowRunId, !runId.isEmpty {
                                Button("Open Run \u{2192}") {
                                    context.navigate("/workflows/runs/\(runId)")
                                }
                                .buttonStyle(.vesper(.outline))
                            }
                        }
                        .padding(.horizontal, 12)
                        .id("act:\(ev.id)")
                        .padding(.vertical, 9)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 9))
                        .overlay(RoundedRectangle(cornerRadius: 9).stroke(p.border))
                    }
                }
            }
        }
    }

    // MARK: - Helpers & Banners

    private func rotatedSecretCard(triggerName: String, secret: String, p: NativePalette) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "key.fill")
                .foregroundStyle(p.accent)
            VStack(alignment: .leading, spacing: 2) {
                Text("New webhook secret for \(triggerName) (copy now — shown once)")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                Text(secret)
                    .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                    .foregroundStyle(p.accent)
                    .textSelection(.enabled)
            }
            Spacer()
            Button("Copy") {
                context.copyToClipboard(secret)
                context.showToast(ToastItemModel(id: "wh.rot.copy", title: "Copied rotated secret", tone: .success))
            }
            .buttonStyle(.vesper(.primary))
            Button("Dismiss") { rotatedSecretBanner = nil }
                .buttonStyle(.vesper(.outline))
        }
        .padding(12)
        .background(theme.swiftUIColor("accent-soft", fallback: p.selected), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.accent.opacity(0.45)))
    }

    private func errorBanner(_ message: String) -> some View {
        HStack {
            Text(message)
                .vesperText(.body, theme)
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            Spacer()
            Button("Dismiss") { actionError = nil }
                .buttonStyle(.plain)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(theme.palette.secondaryText)
        }
        .padding(12)
        .background(theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.1)), in: RoundedRectangle(cornerRadius: 8))
    }

    private func miniNodeIcon(_ node: API.WorkflowNode) -> String {
        switch node.type {
        case .trigger: return AutomationsCatalog.triggerMeta(for: node.config.triggerKind ?? "chat").icon
        case .branch: return "arrow.triangle.branch"
        case .action: return AutomationsCatalog.actionMeta(for: node.config.actionKind)?.icon ?? "bolt.fill"
        case .gate: return "hand.raised"
        case .agent: return "sparkles"
        case .wiki: return "doc.text"
        case .chat: return "bubble.left"
        default: return "circle"
        }
    }

    private func miniNodeColor(_ node: API.WorkflowNode, p: NativePalette) -> Color {
        switch node.type {
        case .branch, .gate: return theme.swiftUIColor("pill-human-fg", fallback: .orange)
        case .action: return theme.swiftUIColor("state-done", fallback: .green)
        case .trigger, .agent: return p.accent
        default: return p.secondaryText
        }
    }

    private func eventToneColor(_ tone: String, p: NativePalette) -> Color {
        switch tone {
        case "done": return theme.swiftUIColor("state-done", fallback: .green)
        case "accent": return p.accent
        case "human": return theme.swiftUIColor("pill-human-fg", fallback: .orange)
        case "blocked": return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        default: return p.tertiaryText
        }
    }

    private func versionBadge(_ w: API.Workflow) -> String {
        if w.publishedVersion > 0 {
            return "v\(w.publishedVersion)\(w.unpublishedChanges ? " · edited" : "")"
        }
        return "Draft"
    }

    private func openTriggerBuilder(existing: WorkflowTrigger?, workflowId: String?) {
        editingTrigger = existing
        triggerBuilderWorkflowId = workflowId
        showTriggerBuilder = true
    }

    // MARK: - Mutations

    private func createWorkflow() async {
        let trimmed = newName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        creating = true
        actionError = nil
        defer { creating = false }
        do {
            let created = try await context.store.mutate(API.createWorkflow(body: API.NewWorkflow(description: nil, name: trimmed)))
            newName = ""
            context.store.setData(created, for: API.getWorkflow(id: created.id))
            _ = await context.store.refetch(Self.workflowsRequest)
            context.navigate("/workflows/\(created.id)")
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func deleteWorkflow(_ workflow: API.Workflow) async {
        deletingId = workflow.id
        actionError = nil
        defer { deletingId = nil; pendingDelete = nil }
        do {
            _ = try await context.store.mutate(API.deleteWorkflow(id: workflow.id))
            _ = await context.store.refetch(Self.workflowsRequest)
            _ = await context.store.refetch(Self.triggersRequest)
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func toggleTriggerEnabled(_ trigger: WorkflowTrigger, enabled: Bool) {
        guard let client = context.store.client else { return }
        actionError = nil
        Task {
            do {
                _ = try await apiAutomationsUpdateTrigger(
                    config: client.rustSessionConfig,
                    transport: client.asRustTransport(),
                    id: trigger.id,
                    body: ApiUpdateTriggerRequest(
                        name: nil,
                        spaceId: nil,
                        clearSpace: nil,
                        filter: nil,
                        enabled: enabled,
                        cooldownSeconds: nil,
                        maxRunsPerHour: nil
                    )
                )
                context.store.invalidate(AutomationsAPI.invalidation)
                _ = await context.store.refetch(Self.triggersRequest)
            } catch {
                actionError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func deleteTrigger(_ trigger: WorkflowTrigger) async {
        guard let client = context.store.client else { return }
        actionError = nil
        defer { pendingDeleteTrigger = nil }
        do {
            try await apiAutomationsDeleteTrigger(
                config: client.rustSessionConfig,
                transport: client.asRustTransport(),
                id: trigger.id
            )
            context.store.invalidate(AutomationsAPI.invalidation)
            _ = await context.store.refetch(Self.triggersRequest)
            _ = await context.store.refetch(Self.eventsRequest)
        } catch {
            actionError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func rotateWebhookSecret(_ trigger: WorkflowTrigger) {
        guard let client = context.store.client else { return }
        actionError = nil
        Task {
            do {
                let res = try await apiAutomationsRotateSecret(
                    config: client.rustSessionConfig,
                    transport: client.asRustTransport(),
                    id: trigger.id
                )
                if let secret = res.webhookSecret, !secret.isEmpty {
                    rotatedSecretBanner = (triggerName: trigger.name, secret: secret)
                }
                _ = await context.store.refetch(Self.triggersRequest)
            } catch {
                actionError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func installTemplate(_ template: AutomationTemplate) {
        guard installingTemplateSlug == nil else { return }
        installingTemplateSlug = template.slug
        actionError = nil
        Task {
            defer { installingTemplateSlug = nil }
            do {
                let installed = try await context.store.mutate(
                    AutomationsAPI.installTemplate(slug: template.slug),
                    invalidating: AutomationsAPI.invalidation
                )
                context.store.setData(installed.workflow, for: API.getWorkflow(id: installed.workflow.id))
                _ = await context.store.refetch(Self.workflowsRequest)
                _ = await context.store.refetch(Self.triggersRequest)
                context.showToast(ToastItemModel(
                    id: "tpl.installed.\(template.slug)",
                    title: "Installed \(template.name)",
                    description: "Workflow published and event trigger enabled.",
                    tone: .success
                ))
                context.navigate("/workflows/\(installed.workflow.id)")
            } catch {
                actionError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func publishChrome(workflows: [API.Workflow], runs: [API.WorkflowRun]) {
        context.chrome = NativeChrome(
            title: "Workflows",
            navigator: WorkflowsLogic.buildWorkflowsNavModel(workflows: workflows, runs: runs)
        )
    }

    private func handleCommand(_ command: NativeCommand) {
        if case .navActivate(let navId, let itemId, let newTab) = command, navId == WorkflowsLogic.workflowsNavId {
            let path = itemId.hasPrefix("run:")
                ? "/workflows/runs/\(itemId.dropFirst(4))"
                : "/workflows/\(itemId)"
            if newTab { context.openInNewTab(path) } else { context.navigate(path) }
        }
    }
}

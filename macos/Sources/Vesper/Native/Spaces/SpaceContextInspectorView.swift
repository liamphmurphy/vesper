import SwiftUI
import VesperCore

/// A Space's context editors: live Repositories, live Knowledge links, persona/memory/instructions,
/// Coordinator settings, browser tabs, connectors, static sources, and Branches/PRs.
/// `.dock` is the flat inspector a Space chat shows; `.panel` is the Space hub's Context panel,
/// the same editors in collapsible sections plus pending memory proposals and Coordinator spend.
struct SpaceContextInspectorView: View {
    enum Layout { case dock, panel }

    let spaceId: String
    let tabId: String
    let onEditSpace: () -> Void
    let onManageSources: () -> Void
    var layout: Layout = .dock
    var requestedSection: Binding<String?> = .constant(nil)

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var expandedSections: Set<String> = ["instructions"]
    @State private var busyProposalIds: Set<String> = []
    @State private var proposalError: String?

    @State private var addingRepo = false
    @State private var newRepoURL = ""
    @State private var newRepoReadOnly = false
    @State private var savingRepo = false
    @State private var repoError: String?

    @State private var addingPackage = false
    @State private var newPackageInput = ""
    @State private var packageError: String?
    @State private var detectingPackages = false

    @State private var editingPRGates = false
    @State private var settingUpPRGates = false
    @State private var gatePRContract = false
    @State private var gateRequiredSectionsText = "Problem, Change, Verification, Risk"
    @State private var gateMaxTitleLength = 72
    @State private var gateCleanWorktree = false
    @State private var gateDiffBudget = false
    @State private var gateMaxChangedLines = 600
    @State private var gateMaxChangedFiles = 15
    @State private var gateDraftExempt = true
    @State private var gateTestPaired = false
    @State private var gateNoSecretsAndPatterns = false
    @State private var gateBuild = false
    @State private var gateLint = false
    @State private var gateTests = false
    @State private var gateCodegenSync = false
    @State private var gateNoUnwiredExports = false
    @State private var gateBlockAutoPush = true
    @State private var gateRequireOverride = true
    @State private var gateAskBeforeRunning = false
    @State private var gateAutoRemediate = true
    @State private var gateMaxRemediationAttempts = PRGateConfigDisplay.defaultMaxRemediationAttempts

    @State private var addingKnowledge = false
    @State private var newKnowledgeKind: API.ChatSpaceKnowledgeLinkKind = .folder
    @State private var newKnowledgePath = ""
    @State private var newKnowledgePinned = false
    @State private var savingKnowledge = false
    @State private var knowledgeError: String?
    @State private var knowledgePages: [KnowledgePageRow] = []
    @State private var loadingKnowledgePages = false
    @State private var selectedSuggestionIndex = 0
    @State private var suggestionsDismissed = false
    @State private var suppressNextPathChange = false
    @State private var syncingBranches = false
    @State private var showClosedBranches = false
    @State private var addingConnector = false
    @State private var logsTarget: ConnectorLogsTarget?
    @State private var restartingConnectorIds: Set<String> = []
    @FocusState private var knowledgePathFocused: Bool

    private static let personasRequest = API.listPersonas()
    private static let connectorsRequest = API.listConnectors()
    private static let hostNodesRequest = API.listHostNodes()
    private static let knowledgePagesRequest = KnowledgeAPI.listPages(includeAgent: true, limit: 200)

    private var spaceRequest: APIRequest<API.ChatSpace> { API.getChatSpace(spaceId: spaceId) }
    private var reposRequest: APIRequest<API.ListChatSpaceRepositoriesResponse> { API.listChatSpaceRepositories(spaceId: spaceId) }
    private var knowledgeRequest: APIRequest<API.ListChatSpaceKnowledgeLinksResponse> { API.listChatSpaceKnowledgeLinks(spaceId: spaceId) }
    private var sourcesRequest: APIRequest<API.ChatSpaceSourceList> { API.listChatSpaceSources(spaceId: spaceId) }
    private var branchesRequest: APIRequest<API.ListChatSpaceBranchesResponse> { API.listChatSpaceBranches(spaceId: spaceId) }
    private var proposalsRequest: APIRequest<API.SpaceMemoryProposalList> {
        API.listChatSpaceMemoryProposals(spaceId: spaceId, state: .pending)
    }
    private var threadsRequest: APIRequest<API.SpaceCoordinatorThreadsResponse> {
        API.listChatSpaceCoordinatorThreads(spaceId: spaceId)
    }

    var body: some View {
        let p = theme.palette
        let space = context.store.entry(spaceRequest).data
        let repos = context.store.entry(reposRequest).data?.repositories ?? []
        let links = context.store.entry(knowledgeRequest).data?.links ?? []
        let sourcesData = context.store.entry(sourcesRequest).data
        let branches = context.store.entry(branchesRequest).data?.branches ?? []
        let personas = context.store.entry(Self.personasRequest).data?.personas ?? []
        let connectors = context.store.entry(Self.connectorsRequest).data?.connectors ?? []

        ScrollViewReader { proxy in
            ScrollView {
                switch layout {
                case .dock:
                    VStack(alignment: .leading, spacing: 18) {
                        if tabId == "branches" {
                            branchesSection(branches: branches, p: p)
                        } else {
                            if let space {
                                personaAndMemorySection(space: space, personas: personas, p: p)
                                Divider()
                            }
                            repositoriesSection(repos: repos, p: p)
                            Divider()
                            if let space {
                                vmPackagesSection(space: space, repos: repos, p: p)
                                Divider()
                                prGatesSection(space: space, repos: repos, p: p)
                                Divider()
                                executionSection(space: space, p: p)
                                Divider()
                            }
                            knowledgeSection(links: links, p: p)
                            Divider()
                            if let space {
                                connectorsSection(space: space, connectors: connectors, p: p)
                                Divider()
                                sourcesSection(space: space, sourcesData: sourcesData, p: p)
                            }
                        }
                    }
                    .padding(14)
                case .panel:
                    if let space {
                        panelSections(
                            space: space,
                            repos: repos,
                            links: links,
                            sourcesData: sourcesData,
                            branches: branches,
                            personas: personas,
                            connectors: connectors,
                            p: p
                        )
                    } else {
                        ProgressView()
                            .controlSize(.small)
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 24)
                    }
                }
            }
            .onChange(of: requestedSection.wrappedValue, initial: true) { _, section in
                guard layout == .panel, let section else { return }
                expandedSections.insert(section)
                requestedSection.wrappedValue = nil
                DispatchQueue.main.async { proxy.scrollTo(section, anchor: .top) }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .onAppear {
            context.store.load(spaceRequest)
            context.store.load(reposRequest)
            context.store.load(knowledgeRequest)
            context.store.load(sourcesRequest)
            context.store.load(branchesRequest)
            context.store.load(Self.personasRequest)
            context.store.load(Self.connectorsRequest)
            context.store.load(Self.hostNodesRequest)
            if layout == .panel {
                context.store.load(proposalsRequest)
            }
        }
        .task(id: addingKnowledge) {
            guard addingKnowledge else { return }
            await loadKnowledgePages()
        }
        .sheet(item: $logsTarget) { target in
            ConnectorLogsSheet(client: context.store.client, connectorId: target.id, connectorName: target.name)
        }
    }

    // MARK: - Panel Layout

    private func panelSections(
        space: API.ChatSpace,
        repos: [API.ChatSpaceRepository],
        links: [API.ChatSpaceKnowledgeLink],
        sourcesData: API.ChatSpaceSourceList?,
        branches: [API.ChatSpaceBranch],
        personas: [API.Persona],
        connectors: [API.Connector],
        p: NativePalette
    ) -> some View {
        let proposals = (context.store.entry(proposalsRequest).data?.proposals ?? []).filter { $0.state == .pending }
        let hasCoordinator = space.coordinatorChatId?.isEmpty == false
        let budget = hasCoordinator
            ? SpaceBoardLogic.budgetSummary(context.store.entry(threadsRequest).data?.threads ?? [])
            : nil
        let attachedConnectors = attachedConnectors(for: space, from: connectors).count
        let instructions = space.instructions.trimmingCharacters(in: .whitespacesAndNewlines)

        return VStack(alignment: .leading, spacing: 0) {
            panelSection("instructions", title: "Instructions", count: nil, p: p) {
                Button("Edit") { onEditSpace() }
                    .buttonStyle(.plain)
                    .font(.system(size: theme.pointSize(.small) - 1))
                    .foregroundStyle(p.accent)
            } content: {
                if instructions.isEmpty {
                    Text("No instructions yet. Every chat in \(space.name) starts with them once you add some.")
                        .font(.system(size: theme.pointSize(.small) - 0.5))
                        .foregroundStyle(p.tertiaryText)
                } else {
                    instructionsPreview(instructions, lineLimit: 6, p: p)
                }
            }

            panelSection("repository", title: "Repository", count: repos.count, p: p) {
                repositoriesAccessory(p: p)
            } content: {
                repositoriesBody(repos: repos, p: p)
                if !branches.isEmpty {
                    branchesSummary(branches: branches, p: p)
                }
            }

            panelSection("memory", title: "Memory", count: space.memoryCount + proposals.count, p: p) {
                EmptyView()
            } content: {
                if let proposalError {
                    Text(proposalError)
                        .font(.system(size: 11))
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                }
                ForEach(proposals, id: \.id) { proposal in
                    memoryProposalCard(proposal, p: p)
                }
                memoryControls(space: space, p: p)
            }

            panelSection("knowledge", title: "Knowledge", count: links.count, p: p) {
                knowledgeAccessory(p: p)
            } content: {
                knowledgeBody(links: links, p: p)
            }

            panelSection("sources", title: "Sources", count: sourcesData?.sources.count ?? space.sourceCount, p: p) {
                sourcesAccessory(p: p)
            } content: {
                sourcesBody(space: space, sourcesData: sourcesData, p: p)
            }

            panelSection("personas", title: "Personas", count: nil, p: p) {
                EmptyView()
            } content: {
                personaPicker(space: space, personas: personas, p: p)
            }

            panelSection("connectors", title: "Connectors & Plugins", count: attachedConnectors, p: p) {
                connectorsAccessory(space: space, connectors: connectors, p: p)
            } content: {
                connectorsBody(space: space, connectors: connectors, p: p)
            }

            let spacePackages = space.vmDeps?.nixPackages ?? []
            panelSection("vm-packages", title: "VM Packages", count: spacePackages.count, p: p) {
                vmPackagesAccessory(p: p)
            } content: {
                vmPackagesBody(space: space, repos: repos, p: p)
            }

            let spaceGatesCount = space.prGates.map { PRGateConfigDisplay.enabledGateLabels($0).count } ?? 0
            panelSection("pr-gates", title: "PR Quality Gates", count: spaceGatesCount, p: p) {
                prGatesAccessory(space: space, p: p)
            } content: {
                prGatesBody(space: space, repos: repos, p: p)
            }

            panelSection("execution", title: "Execution", count: nil, p: p) {
                EmptyView()
            } content: {
                executionBody(space: space, p: p)
            }

            panelSection("budget", title: hasCoordinator ? "Coordinator & budget" : "Coordinator", count: nil, p: p) {
                EmptyView()
            } content: {
                if let budget {
                    budgetMeter(budget, p: p)
                }
                coordinatorControls(space: space, p: p)
            }
        }
        .padding(.vertical, 4)
    }

    /// A collapsible panel section: a ▾/▸ header row with a right-aligned count, then its editors.
    private func panelSection<Accessory: View, Content: View>(
        _ id: String,
        title: String,
        count: Int?,
        p: NativePalette,
        @ViewBuilder accessory: () -> Accessory,
        @ViewBuilder content: () -> Content
    ) -> some View {
        let open = expandedSections.contains(id)
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Button {
                    withAnimation(.easeInOut(duration: 0.15)) {
                        if open { expandedSections.remove(id) } else { expandedSections.insert(id) }
                    }
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: open ? "chevron.down" : "chevron.right")
                            .font(.system(size: 9, weight: .semibold))
                            .foregroundStyle(p.tertiaryText)
                            .frame(width: 10)
                        Text(title)
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(p.text)
                        Spacer(minLength: 4)
                        if let count {
                            Text("\(count)")
                                .font(.system(size: theme.pointSize(.small) - 1).monospacedDigit())
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(count.map { "\(title), \($0)" } ?? title)
                .accessibilityValue(open ? "Expanded" : "Collapsed")
                .accessibilityHint(open ? "Collapse section" : "Expand section")

                if open {
                    accessory()
                }
            }

            if open {
                VStack(alignment: .leading, spacing: 8) {
                    content()
                }
                .padding(.leading, 16)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 11)
        .overlay(alignment: .bottom) {
            Rectangle().fill(p.rowBorder).frame(height: 1).padding(.horizontal, 14)
        }
        .id(id)
    }

    private func memoryProposalCard(_ proposal: API.SpaceMemoryProposal, p: NativePalette) -> some View {
        let isBusy = busyProposalIds.contains(proposal.id)
        return VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 5) {
                Image(systemName: "brain")
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.accent)
                Text("Proposed memory")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(p.accent)
                Spacer()
                Text(APIDate.shortAgo(proposal.createdAt))
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.tertiaryText)
            }
            Text(proposal.title)
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(p.text)
            Text(proposal.fact)
                .font(.system(size: 11.5))
                .foregroundStyle(p.secondaryText)
                .lineLimit(3)
            HStack(spacing: 6) {
                Button("Keep") { decideProposal(proposal.id, .approve) }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .accessibilityLabel("Keep memory: \(proposal.title)")
                Button("Dismiss") { decideProposal(proposal.id, .reject) }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .accessibilityLabel("Dismiss memory: \(proposal.title)")
                if isBusy { ProgressView().controlSize(.mini) }
                Spacer()
            }
            .disabled(isBusy)
        }
        .padding(8)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.accent.opacity(0.35)))
    }

    private func budgetMeter(_ budget: SpaceBoardLogic.BudgetSummary, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack {
                Text("Thread spend")
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.secondaryText)
                Spacer()
                Text(budget.label)
                    .font(.system(size: 11.5).monospacedDigit())
                    .foregroundStyle(p.text)
            }
            if let fraction = budget.fraction {
                GeometryReader { geo in
                    ZStack(alignment: .leading) {
                        Capsule().fill(p.border.opacity(0.6))
                        Capsule()
                            .fill(fraction >= 0.95 ? theme.swiftUIColor("state-waiting", fallback: .orange) : p.accent)
                            .frame(width: max(2, geo.size.width * fraction))
                    }
                }
                .frame(height: 3)
                .accessibilityElement()
                .accessibilityLabel("Thread spend")
                .accessibilityValue("\(Int((fraction * 100).rounded())) percent of cap")
            }
        }
    }

    private func branchesSummary(branches: [API.ChatSpaceBranch], p: NativePalette) -> some View {
        let openPRs = SpaceBoardLogic.openPRCount(branches)
        let active = SpacesLogic.activeBranches(branches)
        let closed = SpacesLogic.closedBranches(branches)
        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Image(systemName: "arrow.triangle.pull")
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.secondaryText)
                Text(openPRs == 1 ? "1 open PR" : "\(openPRs) open PRs")
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.text)
                Spacer()
                Button {
                    syncBranches()
                } label: {
                    if syncingBranches {
                        ProgressView().controlSize(.mini)
                    } else {
                        Image(systemName: "arrow.clockwise")
                            .font(.system(size: 10.5))
                            .foregroundStyle(p.accent)
                    }
                }
                .buttonStyle(.plain)
                .disabled(syncingBranches)
                .help("Check GitHub for merged or closed pull requests")
                .accessibilityLabel("Refresh pull requests")
            }
            ForEach(active, id: \.spaceBranchKey) { b in
                HStack(spacing: 6) {
                    Text(b.branch)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                    Spacer(minLength: 4)
                    if let prUrl = b.prUrl, !prUrl.isEmpty {
                        Button(b.prNumber.map { "#\($0) \u{2197}" } ?? "PR \u{2197}") {
                            context.openExternal(prUrl)
                        }
                        .buttonStyle(.plain)
                        .font(.system(size: 10.5, weight: .medium))
                        .foregroundStyle(p.accent)
                    } else {
                        Text(SpacesLogic.branchStatusLabel(for: b))
                            .font(.system(size: 10.5))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
            }
            if !closed.isEmpty {
                DisclosureGroup(isExpanded: $showClosedBranches) {
                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(closed, id: \.spaceBranchKey) { b in
                            branchRow(b, dimmed: true, p: p)
                        }
                    }
                    .padding(.top, 6)
                } label: {
                    Text("Merged & Closed (\(closed.count))")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(p.secondaryText)
                }
            }
        }
    }

    private func decideProposal(_ proposalId: String, _ decision: API.SpaceMemoryProposalDecision.Decision) {
        guard !busyProposalIds.contains(proposalId) else { return }
        busyProposalIds.insert(proposalId)
        proposalError = nil
        Task {
            defer { busyProposalIds.remove(proposalId) }
            do {
                try await SpaceCoordinatorActions.decideMemoryProposal(
                    context,
                    spaceId: spaceId,
                    proposalId: proposalId,
                    decision: decision
                )
            } catch {
                proposalError = SpaceCoordinatorActions.errorMessage(error)
            }
        }
    }

    // MARK: - Persona, Memory & Instructions

    private func personaAndMemorySection(space: API.ChatSpace, personas: [API.Persona], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("SPACE SETTINGS")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                Spacer()
                Button("Edit") { onEditSpace() }
                    .buttonStyle(.plain)
                    .font(.system(size: 11))
                    .foregroundStyle(p.accent)
            }

            personaPicker(space: space, personas: personas, p: p)
            memoryControls(space: space, p: p)
            coordinatorControls(space: space, p: p)

            let instr = space.instructions.trimmingCharacters(in: .whitespacesAndNewlines)
            if !instr.isEmpty {
                instructionsPreview(instr, lineLimit: 4, p: p)
            }
        }
    }

    private func instructionsPreview(_ instructions: String, lineLimit: Int, p: NativePalette) -> some View {
        Text(instructions)
            .font(.system(size: 11.5))
            .foregroundStyle(p.secondaryText)
            .lineLimit(lineLimit)
            .padding(8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
    }

    private func personaPicker(space: API.ChatSpace, personas: [API.Persona], p: NativePalette) -> some View {
        HStack {
            Text("Persona")
                .font(.system(size: 12))
                .foregroundStyle(p.secondaryText)
            Spacer()
            Picker("Persona", selection: Binding(
                get: { space.personaId ?? "" },
                set: { next in patchSpace(API.ChatSpacePatch(personaId: next)) }
            )) {
                Text("Default persona").tag("")
                ForEach(personas, id: \.id) { persona in
                    Text(persona.name).tag(persona.id)
                }
            }
            .labelsHidden()
            .pickerStyle(.menu)
            .controlSize(.small)
        }
    }

    @ViewBuilder
    private func memoryControls(space: API.ChatSpace, p: NativePalette) -> some View {
        Toggle(isOn: Binding(
            get: { space.spaceMemory },
            set: { checked in patchSpace(API.ChatSpacePatch(spaceMemory: checked)) }
        )) {
            VStack(alignment: .leading, spacing: 1) {
                Text("Isolated memory").font(.system(size: 12)).foregroundStyle(p.text)
                Text(space.spaceMemory ? "Memories stay in \(space.name)" : "Shares general memory")
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.tertiaryText)
            }
        }
        .toggleStyle(.switch)
        .controlSize(.mini)

        if let memLabel = SpacesLogic.memoryCountLabel(space.memoryCount) {
            Button {
                context.navigate("/customization?space=\(space.id)")
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: "brain")
                        .font(.system(size: 10.5))
                        .foregroundStyle(p.accent)
                    Text(memLabel)
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(p.text)
                    Spacer()
                    Image(systemName: "chevron.right")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.7), lineWidth: 1))
                .contentShape(RoundedRectangle(cornerRadius: 6))
            }
            .buttonStyle(.plain)
            .help("Open \(space.name) memory in Settings")
        }
    }

    @ViewBuilder
    private func coordinatorControls(space: API.ChatSpace, p: NativePalette) -> some View {
        Toggle(isOn: Binding(
            get: { space.coordinatorChatId != nil },
            set: { enabled in patchSpace(API.ChatSpacePatch(coordinatorEnabled: enabled)) }
        )) {
            VStack(alignment: .leading, spacing: 1) {
                Text("Space Coordinator").font(.system(size: 12)).foregroundStyle(p.text)
                Text(space.coordinatorChatId != nil ? "Orchestrates parallel child threads" : "Opt in to parallel thread hub")
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.tertiaryText)
            }
        }
        .toggleStyle(.switch)
        .controlSize(.mini)

        if space.coordinatorChatId != nil {
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Text("Default tier")
                        .font(.system(size: 11.5))
                        .foregroundStyle(p.secondaryText)
                    Spacer()
                    Picker("Default tier", selection: Binding(
                        get: { space.coordinatorDefaultTier ?? .auto },
                        set: { tier in patchSpace(API.ChatSpacePatch(coordinatorDefaultTier: tier)) }
                    )) {
                        ForEach(API.SpaceCoordinatorTier.allKnown, id: \.rawValue) { tier in
                            Text(SpaceCoordinatorLogic.tierLabel(tier)).tag(tier)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.menu)
                    .controlSize(.small)
                }

                HStack {
                    Text("Max parallel")
                        .font(.system(size: 11.5))
                        .foregroundStyle(p.secondaryText)
                    Spacer()
                    Stepper(
                        "\(space.coordinatorMaxParallel ?? 4)",
                        value: Binding(
                            get: { space.coordinatorMaxParallel ?? 4 },
                            set: { next in patchSpace(API.ChatSpacePatch(coordinatorMaxParallel: next)) }
                        ),
                        in: 1...16
                    )
                    .font(.system(size: 11.5).monospacedDigit())
                    .controlSize(.small)
                }

                HStack {
                    Text("Thread budget")
                        .font(.system(size: 11.5))
                        .foregroundStyle(p.secondaryText)
                    Spacer()
                    Menu {
                        Button("No cap") {
                            patchSpace(API.ChatSpacePatch(clearCoordinatorThreadBudget: true))
                        }
                        ForEach(SpaceCoordinatorLogic.budgetPresets, id: \.self) { cap in
                            Button("\(SpacesLogic.formatTokens(cap)) tokens") {
                                patchSpace(API.ChatSpacePatch(coordinatorThreadBudgetTokens: cap))
                            }
                        }
                    } label: {
                        Text(space.coordinatorThreadBudgetTokens.map { "\(SpacesLogic.formatTokens($0)) tok" } ?? "No cap")
                            .font(.system(size: 11.5))
                            .foregroundStyle(p.text)
                    }
                    .controlSize(.small)
                }
            }
            .padding(8)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
        }
    }

    // MARK: - Repositories

    private func repositoriesSection(repos: [API.ChatSpaceRepository], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("REPOSITORIES")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                if !repos.isEmpty {
                    Text("\(repos.count)")
                        .font(.system(size: 10.5))
                        .foregroundStyle(p.tertiaryText)
                }
                Spacer()
                repositoriesAccessory(p: p)
            }
            repositoriesBody(repos: repos, p: p)
        }
    }

    private func repositoriesAccessory(p: NativePalette) -> some View {
        Button {
            addingRepo.toggle()
            repoError = nil
        } label: {
            Image(systemName: addingRepo ? "xmark" : "plus")
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(p.accent)
        }
        .buttonStyle(.plain)
        .help("Attach a Git repository")
        .accessibilityLabel(addingRepo ? "Cancel attaching a repository" : "Attach a Git repository")
    }

    private func repositoriesBody(repos: [API.ChatSpaceRepository], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            if repos.isEmpty && !addingRepo {
                Text("No repositories attached. Coding chats auto-attach repos listed here.")
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.tertiaryText)
            }

            ForEach(repos, id: \.id) { repo in
                HStack(spacing: 6) {
                    Image(systemName: "chevron.left.forwardslash.chevron.right")
                        .font(.system(size: 10.5))
                        .foregroundStyle(p.secondaryText)
                    Text(enPrCrRepoName(url: repo.repoUrl))
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    Spacer(minLength: 4)
                    Button {
                        toggleRepoReadOnly(repo)
                    } label: {
                        Text(repo.readOnly ? "Read-only" : "Read/Write")
                            .font(.system(size: 10))
                            .foregroundStyle(repo.readOnly ? p.secondaryText : p.accent)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 2)
                            .background(p.surface, in: Capsule())
                            .overlay(Capsule().stroke(p.border))
                    }
                    .buttonStyle(.plain)
                    .help("Toggle read-only access")

                    Button {
                        deleteRepo(repo.id)
                    } label: {
                        Image(systemName: "trash")
                            .font(.system(size: 10))
                            .foregroundStyle(p.tertiaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Remove repository")
                }
                .padding(.vertical, 3)
            }

            if addingRepo {
                VStack(alignment: .leading, spacing: 6) {
                    TextField("owner/repo or https://github.com/...", text: $newRepoURL)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 12))
                        .onSubmit { addRepo() }
                    HStack {
                        Toggle("Read-only", isOn: $newRepoReadOnly)
                            .toggleStyle(.checkbox)
                            .font(.system(size: 11))
                        Spacer()
                        Button(savingRepo ? "Adding\u{2026}" : "Add") { addRepo() }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.small)
                            .disabled(savingRepo || newRepoURL.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                    if let repoError {
                        Text(repoError)
                            .font(.system(size: 11))
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    }
                }
                .padding(8)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            }
        }
    }

    // MARK: - VM Packages

    private func vmPackagesSection(space: API.ChatSpace, repos: [API.ChatSpaceRepository], p: NativePalette) -> some View {
        let packages = space.vmDeps?.nixPackages ?? []
        return VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("VM PACKAGES")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                if !packages.isEmpty {
                    Text("\(packages.count)")
                        .font(.system(size: 10.5))
                        .foregroundStyle(p.tertiaryText)
                }
                Spacer()
                vmPackagesAccessory(p: p)
            }
            vmPackagesBody(space: space, repos: repos, p: p)
        }
    }

    private func vmPackagesAccessory(p: NativePalette) -> some View {
        Button {
            addingPackage.toggle()
            packageError = nil
        } label: {
            Image(systemName: addingPackage ? "xmark" : "plus")
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(p.accent)
        }
        .buttonStyle(.plain)
        .help("Add a pinned Nix package to this Space")
        .accessibilityLabel(addingPackage ? "Cancel adding a Nix package" : "Add a pinned Nix package")
    }

    private func vmPackagesBody(space: API.ChatSpace, repos: [API.ChatSpaceRepository], p: NativePalette) -> some View {
        let packages = space.vmDeps?.nixPackages ?? []
        return VStack(alignment: .leading, spacing: 8) {
            if packages.isEmpty && !addingPackage {
                Text("Pinned Nix packages installed in every microVM for \(space.name) so threads never hit dependency mismatches.")
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.tertiaryText)
            }

            if !packages.isEmpty {
                FlowLayout(spacing: 6) {
                    ForEach(packages, id: \.self) { pkg in
                        HStack(spacing: 4) {
                            Text(pkg)
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(p.text)
                            Button {
                                removeSpacePackage(pkg, from: space)
                            } label: {
                                Image(systemName: "xmark")
                                    .font(.system(size: 8.5, weight: .semibold))
                                    .foregroundStyle(p.tertiaryText)
                            }
                            .buttonStyle(.plain)
                            .help("Remove \(pkg) from \(space.name)")
                        }
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(p.surface, in: Capsule())
                        .overlay(Capsule().stroke(p.border))
                    }
                }
            }

            if addingPackage {
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 6) {
                        TextField("e.g. rustc, cargo, go", text: $newPackageInput)
                            .textFieldStyle(.roundedBorder)
                            .font(.system(size: 11.5, design: .monospaced))
                            .onSubmit { addSpacePackages(to: space) }
                        Button("Add") { addSpacePackages(to: space) }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.small)
                            .disabled(newPackageInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                    if let packageError {
                        Text(packageError)
                            .font(.system(size: 11))
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    }
                }
                .padding(8)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            }

            Button {
                startAutoDetectPackagesChat(space: space, repos: repos)
            } label: {
                HStack(spacing: 5) {
                    if detectingPackages {
                        ProgressView()
                            .controlSize(.mini)
                    } else {
                        Image(systemName: "sparkles")
                            .font(.system(size: 10.5))
                            .foregroundStyle(p.accent)
                    }
                    Text(detectingPackages ? "Starting persona\u{2026}" : "Auto-detect packages")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(p.text)
                    Spacer()
                    Image(systemName: "arrow.up.right")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.7), lineWidth: 1))
                .contentShape(RoundedRectangle(cornerRadius: 6))
            }
            .buttonStyle(.plain)
            .disabled(detectingPackages)
            .help("Open a chat with a persona to inspect this Space\u{2019}s repos and propose Space Nix packages")
        }
    }

    // MARK: - Space Execution (microVM vs. host)

    private func executionSection(space: API.ChatSpace, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("EXECUTION")
                .font(.system(size: 10.5, weight: .semibold))
                .foregroundStyle(p.tertiaryText)
            executionBody(space: space, p: p)
        }
    }

    private func executionBody(space: API.ChatSpace, p: NativePalette) -> some View {
        let locked = space.hostLocked == true
        let nodes = context.store.entry(Self.hostNodesRequest).data?.nodes ?? []
        let defaultBackend: API.ExecutionBackend = space.defaultBackend ?? .microvm
        let approval: API.HostApprovalMode = space.hostApprovalMode ?? .prompt
        let nodeTag = space.hostNodeId ?? ""
        return VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 8) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Default backend for chats")
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(p.text)
                    Picker("Default backend", selection: Binding(
                        get: { defaultBackend },
                        set: { patchSpace(API.ChatSpacePatch(defaultBackend: $0)) }
                    )) {
                        Label("microVM", systemImage: "shield").tag(API.ExecutionBackend.microvm)
                        Label("Host", systemImage: "laptopcomputer").tag(API.ExecutionBackend.host)
                        Label("Sandboxed", systemImage: "lock.shield").tag(API.ExecutionBackend.contained)
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .controlSize(.small)
                    Text("Chats here run in an isolated microVM unless you switch one, or approve a persona\u{2019}s request. Scheduled tasks, workflows and apps always do.")
                        .font(.system(size: 11))
                        .foregroundStyle(p.tertiaryText)
                        .fixedSize(horizontal: false, vertical: true)
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text("Host machine")
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(p.text)
                    Picker("Host machine", selection: Binding(
                        get: { nodeTag },
                        set: { patchSpace(API.ChatSpacePatch(hostNodeId: $0)) }
                    )) {
                        Text("Any online host").tag("")
                        ForEach(nodes, id: \.id) { node in
                            Text("\(node.name) · \(node.online ? "Online" : "Offline")").tag(node.id)
                        }
                    }
                    .labelsHidden()
                    .controlSize(.small)
                    if nodes.isEmpty {
                        Text("No host machines are enrolled yet.")
                            .font(.system(size: 11))
                            .foregroundStyle(p.tertiaryText)
                    } else if let selected = nodes.first(where: { $0.id == nodeTag }) {
                        HostNodeStatusLabel(online: selected.online)
                    }
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text("Tool approvals on host")
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(p.text)
                    HostApprovalModePicker(mode: Binding(
                        get: { approval },
                        set: { patchSpace(API.ChatSpacePatch(hostApprovalMode: $0)) }
                    ))
                    Text("Default for chats that switch to host. You can change it per chat on the approval card.")
                        .font(.system(size: 11))
                        .foregroundStyle(p.tertiaryText)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .disabled(locked)
            .opacity(locked ? 0.45 : 1)

            Divider()

            VStack(alignment: .leading, spacing: 4) {
                Toggle(isOn: Binding(
                    get: { locked },
                    set: { on in
                        // Locking while the default is host also moves the default back to microVM.
                        patchSpace(API.ChatSpacePatch(
                            defaultBackend: on && defaultBackend != .microvm ? .microvm : nil,
                            hostLocked: on
                        ))
                    }
                )) {
                    Text("Never allow host in this Space")
                        .font(.system(size: 11.5, weight: .medium))
                }
                .toggleStyle(.switch)
                .controlSize(.small)
                Text("Locks every chat to microVM. The chat toggle is disabled and personas can\u{2019}t ask to switch.")
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
                    .fixedSize(horizontal: false, vertical: true)
            }

            if locked {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(alignment: .top, spacing: 6) {
                        Image(systemName: "lock.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(p.secondaryText)
                        Text("Every chat in \(space.name) runs in a microVM, whatever a persona asks.")
                            .font(.system(size: 11.5))
                            .foregroundStyle(p.text)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Text("Chats that were on host move back on their next turn.")
                        .font(.system(size: 11))
                        .foregroundStyle(p.tertiaryText)
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            }
        }
    }

    // MARK: - Space PR Quality Gates

    private func prGatesSection(space: API.ChatSpace, repos: [API.ChatSpaceRepository], p: NativePalette) -> some View {
        let count = space.prGates.map { PRGateConfigDisplay.enabledGateLabels($0).count } ?? 0
        return VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("PR QUALITY GATES")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                if count > 0 {
                    Text("\(count)/10")
                        .font(.system(size: 10.5))
                        .foregroundStyle(p.tertiaryText)
                }
                Spacer()
                prGatesAccessory(space: space, p: p)
            }
            prGatesBody(space: space, repos: repos, p: p)
        }
    }

    private func prGatesAccessory(space: API.ChatSpace, p: NativePalette) -> some View {
        Button {
            if !editingPRGates {
                loadPRGatesDraft(from: space.prGates)
                expandedSections.insert("pr-gates")
            }
            editingPRGates.toggle()
        } label: {
            Text(editingPRGates ? "Done" : "Customize")
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(p.accent)
        }
        .buttonStyle(.plain)
        .help("Customize individual PR quality gate checkboxes and limits for this Space")
    }

    private func prGatesBody(space: API.ChatSpace, repos: [API.ChatSpaceRepository], p: NativePalette) -> some View {
        let policy = space.prGates ?? PRGateConfigDisplay.presetPolicy(.off)
        let preset = PRGateConfigDisplay.detectedPreset(for: policy)
        let enabled = PRGateConfigDisplay.enabledGateLabels(policy)
        return VStack(alignment: .leading, spacing: 8) {
            Picker("Preset", selection: Binding(
                get: { preset },
                set: { applySpaceGatePreset($0) }
            )) {
                Text("Off").tag(API.PRGatePreset.off)
                Text("Fast").tag(API.PRGatePreset.fast)
                Text("Standard").tag(API.PRGatePreset.standard)
                Text("Strict").tag(API.PRGatePreset.strict)
                if preset == .custom {
                    Text("Custom").tag(API.PRGatePreset.custom)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .controlSize(.small)

            if enabled.isEmpty {
                Text("Minimum PR quality gates enforced across every persona in \(space.name). Personas can tighten them, never weaken them.")
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.tertiaryText)
            } else {
                Text("Floor for every persona in \(space.name) (\(enabled.count)/10 active):")
                    .font(.system(size: 11))
                    .foregroundStyle(p.secondaryText)
                FlowLayout(spacing: 5) {
                    ForEach(enabled, id: \.self) { label in
                        Text(label)
                            .font(.system(size: 10.5, weight: .medium))
                            .foregroundStyle(p.text)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2.5)
                            .background(p.surface, in: Capsule())
                            .overlay(Capsule().stroke(p.border))
                    }
                }
            }

            if editingPRGates {
                prGatesEditor(p: p)
            }

            Button {
                startSetupPRGatesChat(space: space, repos: repos)
            } label: {
                HStack(spacing: 5) {
                    if settingUpPRGates {
                        ProgressView()
                            .controlSize(.mini)
                    } else {
                        Image(systemName: "checkmark.shield")
                            .font(.system(size: 10.5))
                            .foregroundStyle(p.accent)
                    }
                    Text(settingUpPRGates ? "Starting persona\u{2026}" : "Set up with persona")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(p.text)
                    Spacer()
                    Image(systemName: "arrow.up.right")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.7), lineWidth: 1))
                .contentShape(RoundedRectangle(cornerRadius: 6))
            }
            .buttonStyle(.plain)
            .disabled(settingUpPRGates)
            .help("Open a chat with a persona to audit CI and propose Space-level PR quality gates")
        }
    }

    private func prGatesEditor(p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Tier 1 — Structure & Security")
                .font(.system(size: 10.5, weight: .semibold))
                .foregroundStyle(p.secondaryText)
            Toggle("PR contract (title & required sections)", isOn: $gatePRContract)
            if gatePRContract {
                Stepper("Max title: \(gateMaxTitleLength) chars", value: $gateMaxTitleLength, in: 20...200, step: 4)
                    .padding(.leading, 14)
                TextField("Problem, Change, Verification, Risk", text: $gateRequiredSectionsText)
                    .textFieldStyle(.roundedBorder)
                    .padding(.leading, 14)
            }
            Toggle("Clean worktree", isOn: $gateCleanWorktree)
            Toggle("Diff size budget", isOn: $gateDiffBudget)
            if gateDiffBudget {
                Stepper("Max lines: \(gateMaxChangedLines)", value: $gateMaxChangedLines, in: 20...20000, step: 50)
                    .padding(.leading, 14)
                Stepper("Max files: \(gateMaxChangedFiles)", value: $gateMaxChangedFiles, in: 1...500, step: 1)
                    .padding(.leading, 14)
            }
            Toggle("Test-paired code changes", isOn: $gateTestPaired)
            Toggle("No secrets or forbidden patterns", isOn: $gateNoSecretsAndPatterns)

            Divider()
            Text("Tier 2 — Independent Runner Verification")
                .font(.system(size: 10.5, weight: .semibold))
                .foregroundStyle(p.secondaryText)
            Toggle("Build / typecheck passes", isOn: $gateBuild)
            Toggle("Lint & format clean", isOn: $gateLint)
            Toggle("Tests pass", isOn: $gateTests)
            Toggle("Codegen & lockfiles in sync", isOn: $gateCodegenSync)
            Toggle("No dead / unwired exports", isOn: $gateNoUnwiredExports)

            Divider()
            Text("Enforcement")
                .font(.system(size: 10.5, weight: .semibold))
                .foregroundStyle(p.secondaryText)
            Toggle("Exempt draft PRs from body/budget/tests", isOn: $gateDraftExempt)
            Toggle("Block auto-push when gates fail", isOn: $gateBlockAutoPush)
            Toggle("Require human override on failure", isOn: $gateRequireOverride)
            Toggle("Ask before running PR gates", isOn: $gateAskBeforeRunning)
            Toggle("Auto-remediate failed gates", isOn: $gateAutoRemediate)
            if gateAutoRemediate {
                Stepper("Max attempts: \(gateMaxRemediationAttempts)", value: $gateMaxRemediationAttempts, in: 1...5, step: 1)
                    .padding(.leading, 14)
            }

            HStack {
                Spacer()
                Button("Save Space Gates") {
                    patchSpace(API.ChatSpacePatch(prGates: currentDraftPRGates()))
                    editingPRGates = false
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
            }
            .padding(.top, 2)
        }
        .toggleStyle(.checkbox)
        .font(.system(size: 11))
        .padding(8)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
    }

    // MARK: - Knowledge Links

    private func knowledgeSection(links: [API.ChatSpaceKnowledgeLink], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("KNOWLEDGE")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                if !links.isEmpty {
                    Text("\(links.count)")
                        .font(.system(size: 10.5))
                        .foregroundStyle(p.tertiaryText)
                }
                Spacer()
                knowledgeAccessory(p: p)
            }
            knowledgeBody(links: links, p: p)
        }
    }

    private func knowledgeAccessory(p: NativePalette) -> some View {
        Button {
            addingKnowledge.toggle()
            knowledgeError = nil
            if addingKnowledge {
                suggestionsDismissed = false
                selectedSuggestionIndex = 0
                knowledgePathFocused = true
            }
        } label: {
            Image(systemName: addingKnowledge ? "xmark" : "plus")
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(p.accent)
        }
        .buttonStyle(.plain)
        .help("Link a Knowledge folder or page")
        .accessibilityLabel(addingKnowledge ? "Cancel linking Knowledge" : "Link a Knowledge folder or page")
    }

    private func knowledgeBody(links: [API.ChatSpaceKnowledgeLink], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            if links.isEmpty && !addingKnowledge {
                Text("Link a Knowledge folder or pin key pages so Space chats know where notes live.")
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.tertiaryText)
            }

            ForEach(links, id: \.id) { link in
                HStack(spacing: 6) {
                    Image(systemName: link.kind == .folder ? "folder" : "doc.text")
                        .font(.system(size: 11))
                        .foregroundStyle(p.secondaryText)
                    Button {
                        let encoded = link.path.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? link.path
                        if link.kind == .page {
                            context.navigate("/knowledge/\(encoded)")
                        } else {
                            context.navigate("/knowledge")
                        }
                    } label: {
                        VStack(alignment: .leading, spacing: 1) {
                            Text(link.kind == .folder ? "\(link.path)/" : link.path)
                                .font(.system(size: 12, weight: .medium))
                                .foregroundStyle(p.text)
                                .lineLimit(1)
                            HStack(spacing: 5) {
                                if link.kind == .folder {
                                    Text("\(link.pageCount) page\(link.pageCount == 1 ? "" : "s")")
                                        .font(.system(size: 10))
                                        .foregroundStyle(p.tertiaryText)
                                }
                                if link.isDefaultTarget {
                                    Text("Default folder")
                                        .font(.system(size: 10))
                                        .foregroundStyle(p.accent)
                                }
                                if link.pinned {
                                    Text("Pinned")
                                        .font(.system(size: 10))
                                        .foregroundStyle(p.accent)
                                }
                            }
                        }
                    }
                    .buttonStyle(.plain)
                    Spacer(minLength: 4)
                    if link.kind == .page {
                        Button {
                            toggleKnowledgePin(link)
                        } label: {
                            Image(systemName: link.pinned ? "pin.fill" : "pin")
                                .font(.system(size: 10))
                                .foregroundStyle(link.pinned ? p.accent : p.tertiaryText)
                        }
                        .buttonStyle(.plain)
                        .help(link.pinned ? "Unpin from inline context" : "Pin to inline context")
                    }
                    Button {
                        deleteKnowledgeLink(link.id)
                    } label: {
                        Image(systemName: "trash")
                            .font(.system(size: 10))
                            .foregroundStyle(p.tertiaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Unlink from Space")
                }
                .padding(.vertical, 3)
            }

            if addingKnowledge {
                let catalogPages = knowledgePages.isEmpty
                    ? (context.store.entry(Self.knowledgePagesRequest).data?.rows ?? [])
                    : knowledgePages
                let suggestions = SpacesLogic.knowledgeLinkSuggestions(
                    query: newKnowledgePath,
                    kind: newKnowledgeKind,
                    pages: catalogPages,
                    existingLinks: links
                )
                let trimmedPath = knShellNormalizeFolderPath(
                    path: newKnowledgePath.trimmingCharacters(in: .whitespacesAndNewlines)
                )
                let showSuggestions = !suggestionsDismissed && !suggestions.isEmpty
                let activeIdx = suggestions.isEmpty ? 0 : min(max(0, selectedSuggestionIndex), suggestions.count - 1)

                VStack(alignment: .leading, spacing: 6) {
                    Picker("Kind", selection: $newKnowledgeKind) {
                        Text("Folder").tag(API.ChatSpaceKnowledgeLinkKind.folder)
                        Text("Page").tag(API.ChatSpaceKnowledgeLinkKind.page)
                    }
                    .pickerStyle(.segmented)
                    .controlSize(.small)
                    .onChange(of: newKnowledgeKind) { _, _ in
                        selectedSuggestionIndex = 0
                        suggestionsDismissed = false
                        knowledgeError = nil
                    }

                    TextField(
                        newKnowledgeKind == .folder ? "Search folders (e.g. Umbra)" : "Search pages (e.g. Umbra/Campaign Bible)",
                        text: $newKnowledgePath
                    )
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 12))
                    .focused($knowledgePathFocused)
                    .onChange(of: newKnowledgePath) { _, _ in
                        if suppressNextPathChange {
                            suppressNextPathChange = false
                            return
                        }
                        selectedSuggestionIndex = 0
                        suggestionsDismissed = false
                        knowledgeError = nil
                    }
                    .onKeyPress(.downArrow) {
                        guard showSuggestions else { return .ignored }
                        selectedSuggestionIndex = (activeIdx + 1) % suggestions.count
                        return .handled
                    }
                    .onKeyPress(.upArrow) {
                        guard showSuggestions else { return .ignored }
                        selectedSuggestionIndex = (activeIdx - 1 + suggestions.count) % suggestions.count
                        return .handled
                    }
                    .onKeyPress(.tab) {
                        guard showSuggestions else { return .ignored }
                        applyKnowledgeSuggestion(suggestions[activeIdx])
                        return .handled
                    }
                    .onKeyPress(.escape) {
                        if showSuggestions {
                            suggestionsDismissed = true
                            return .handled
                        }
                        return .ignored
                    }
                    .onSubmit {
                        if showSuggestions, !trimmedPath.isEmpty,
                           suggestions[activeIdx].path != trimmedPath {
                            applyKnowledgeSuggestion(suggestions[activeIdx])
                        } else {
                            addKnowledgeLink()
                        }
                    }

                    if showSuggestions {
                        ScrollView {
                            VStack(alignment: .leading, spacing: 2) {
                                ForEach(Array(suggestions.enumerated()), id: \.element.id) { idx, item in
                                    Button {
                                        applyKnowledgeSuggestion(item)
                                    } label: {
                                        HStack(spacing: 6) {
                                            Image(systemName: item.kind == .folder ? "folder" : "doc.text")
                                                .font(.system(size: 10.5))
                                                .foregroundStyle(idx == activeIdx ? p.accent : p.secondaryText)
                                                .frame(width: 13)
                                            VStack(alignment: .leading, spacing: 1) {
                                                Text(item.title)
                                                    .font(.system(size: 11.5, weight: .medium))
                                                    .foregroundStyle(p.text)
                                                    .lineLimit(1)
                                                if let subtitle = item.subtitle, !subtitle.isEmpty {
                                                    Text(subtitle)
                                                        .font(.system(size: 10))
                                                        .foregroundStyle(p.tertiaryText)
                                                        .lineLimit(1)
                                                }
                                            }
                                            Spacer(minLength: 4)
                                        }
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 4)
                                        .background(
                                            idx == activeIdx ? p.accent.opacity(0.14) : Color.clear,
                                            in: RoundedRectangle(cornerRadius: 5)
                                        )
                                        .contentShape(Rectangle())
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                            .padding(3)
                        }
                        .frame(maxHeight: 176)
                        .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                    } else if loadingKnowledgePages && catalogPages.isEmpty {
                        Text("Loading Knowledge\u{2026}")
                            .font(.system(size: 10.5))
                            .foregroundStyle(p.tertiaryText)
                    } else if !trimmedPath.isEmpty && suggestions.isEmpty && !suggestionsDismissed {
                        Text("No matching \(newKnowledgeKind == .folder ? "folders" : "pages") — you can still link this path.")
                            .font(.system(size: 10.5))
                            .foregroundStyle(p.tertiaryText)
                    }

                    HStack {
                        if newKnowledgeKind == .page {
                            Toggle("Pin inline", isOn: $newKnowledgePinned)
                                .toggleStyle(.checkbox)
                                .font(.system(size: 11))
                        }
                        Spacer()
                        Button(savingKnowledge ? "Linking\u{2026}" : "Link") { addKnowledgeLink() }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.small)
                            .disabled(savingKnowledge || newKnowledgePath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                    if let knowledgeError {
                        Text(knowledgeError)
                            .font(.system(size: 11))
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    }
                }
                .padding(8)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            }
        }
    }

    // MARK: - Connectors & Plugins

    private func attachedConnectors(for space: API.ChatSpace, from connectors: [API.Connector]) -> [API.Connector] {
        let spaceList = Set(space.connectorIds)
        return connectors.filter { conn in
            spaceList.contains(conn.id) || (conn.spaceIds?.contains(space.id) == true)
        }
    }

    private func connectorsSection(space: API.ChatSpace, connectors: [API.Connector], p: NativePalette) -> some View {
        let attached = attachedConnectors(for: space, from: connectors)

        return VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("CONNECTORS & PLUGINS")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                if !attached.isEmpty {
                    Text("\(attached.count)")
                        .font(.system(size: 10.5))
                        .foregroundStyle(p.tertiaryText)
                }
                Spacer()
                connectorsAccessory(space: space, connectors: connectors, p: p)
            }
            connectorsBody(space: space, connectors: connectors, p: p)
        }
    }

    @ViewBuilder
    private func connectorsAccessory(space: API.ChatSpace, connectors: [API.Connector], p: NativePalette) -> some View {
        let attachedIds = Set(attachedConnectors(for: space, from: connectors).map(\.id))
        if connectors.contains(where: { !attachedIds.contains($0.id) }) {
            Button {
                addingConnector.toggle()
            } label: {
                Image(systemName: addingConnector ? "xmark" : "plus")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(p.accent)
            }
            .buttonStyle(.plain)
            .help("Add a connector or plugin to this space")
            .accessibilityLabel(addingConnector ? "Cancel adding a connector" : "Add a connector to this space")
        }
    }

    private func connectorsBody(space: API.ChatSpace, connectors: [API.Connector], p: NativePalette) -> some View {
        let attached = attachedConnectors(for: space, from: connectors)
        let attachedIds = Set(attached.map(\.id))
        let available = connectors.filter { !attachedIds.contains($0.id) }
        let offlineDesktopHosts = Array(Set(
            attached
                .filter { ConnectorDisplay.isDesktopHostOffline($0) }
                .map { ($0.hostName?.isEmpty == false) ? $0.hostName! : "Desktop host" }
        )).sorted()

        return VStack(alignment: .leading, spacing: 8) {
            if !offlineDesktopHosts.isEmpty {
                let hostLabel = offlineDesktopHosts.joined(separator: ", ")
                let warn = theme.swiftUIColor("state-waiting", fallback: .orange)
                HStack(spacing: 6) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.system(size: 10.5))
                        .foregroundStyle(warn)
                    Text("\(hostLabel) offline \u{00B7} host tools paused")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(warn)
                        .lineLimit(2)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 6)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(warn.opacity(0.12), in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).stroke(warn.opacity(0.35), lineWidth: 1))
            }

            if connectors.isEmpty {
                Text("No connectors or plugins configured yet. Add one in Settings \u{2192} Connectors & Plugins.")
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.tertiaryText)
            } else if attached.isEmpty && !addingConnector {
                Text("No connectors or plugins attached. Chats in this space won\u{2019}t inherit any plugins.")
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.tertiaryText)
            }

            ForEach(attached, id: \.id) { connector in
                attachedConnectorRow(connector, space: space, p: p)
            }

            if addingConnector && !available.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(available, id: \.id) { connector in
                        Button {
                            let next = shWsSpacesToggledConnectorIds(current: space.connectorIds, connectorId: connector.id)
                            patchSpace(API.ChatSpacePatch(connectorIds: next))
                            if available.count == 1 {
                                addingConnector = false
                            }
                        } label: {
                            HStack(spacing: 6) {
                                Image(systemName: "plus.circle")
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.accent)
                                Text(connector.name)
                                    .font(.system(size: 12))
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                Text(ConnectorDisplay.runtimeLabel(connector.kind))
                                    .font(.system(size: 9.5, weight: .medium))
                                    .foregroundStyle(p.secondaryText)
                                    .padding(.horizontal, 5)
                                    .padding(.vertical, 1)
                                    .background(p.surface, in: Capsule())
                                    .overlay(Capsule().stroke(p.border))
                                Spacer()
                            }
                            .padding(.vertical, 3)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(8)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            }
        }
    }

    private func attachedConnectorRow(_ connector: API.Connector, space: API.ChatSpace, p: NativePalette) -> some View {
        let isManaged = ConnectorDisplay.isManagedStdio(connector.kind)
        let summary = ConnectorDisplay.statusSummary(connector)
        let dotColor: Color = switch summary.tone {
        case .done: theme.swiftUIColor("state-done", fallback: .green)
        case .human: theme.swiftUIColor("state-waiting", fallback: .orange)
        case .blocked: theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        case .neutral: p.tertiaryText
        }
        let stateText: String = {
            if ConnectorDisplay.effectiveKind(connector.kind) == .desktopStdio,
               let host = connector.hostName, !host.isEmpty {
                return "\(summary.label) \u{00B7} \(host)"
            }
            return summary.label
        }()
        let isRestarting = restartingConnectorIds.contains(connector.id)

        return VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
                Image(systemName: isManaged ? "terminal" : "puzzlepiece.extension")
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.secondaryText)
                Text(connector.name)
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                Text(ConnectorDisplay.runtimeLabel(connector.kind))
                    .font(.system(size: 9.5, weight: .medium))
                    .foregroundStyle(p.secondaryText)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .background(p.surface, in: Capsule())
                    .overlay(Capsule().stroke(p.border))
                Spacer(minLength: 4)
                if isManaged {
                    Button {
                        logsTarget = ConnectorLogsTarget(id: connector.id, name: connector.name)
                    } label: {
                        Image(systemName: "doc.text.magnifyingglass")
                            .font(.system(size: 10.5))
                            .foregroundStyle(p.secondaryText)
                    }
                    .buttonStyle(.plain)
                    .help("View plugin logs")

                    Button {
                        restartConnector(connector)
                    } label: {
                        if isRestarting {
                            ProgressView().controlSize(.mini)
                        } else {
                            Image(systemName: "arrow.clockwise")
                                .font(.system(size: 10))
                                .foregroundStyle(p.secondaryText)
                        }
                    }
                    .buttonStyle(.plain)
                    .disabled(isRestarting)
                    .help("Restart plugin")
                }
                Button {
                    detachConnector(connector, from: space)
                } label: {
                    Image(systemName: "trash")
                        .font(.system(size: 10))
                        .foregroundStyle(p.tertiaryText)
                }
                .buttonStyle(.plain)
                .help("Remove from this space")
            }
            HStack(spacing: 5) {
                Circle()
                    .fill(dotColor)
                    .frame(width: 6, height: 6)
                Text(stateText)
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)
            }
            .padding(.leading, 16)
        }
        .padding(.vertical, 3)
    }

    private func restartConnector(_ connector: API.Connector) {
        guard !restartingConnectorIds.contains(connector.id), let client = context.store.client else { return }
        restartingConnectorIds.insert(connector.id)
        Task {
            defer { restartingConnectorIds.remove(connector.id) }
            do {
                _ = try await client.send(API.restartConnector(id: connector.id))
                context.store.invalidate(QueryInvalidation(resources: ["connectors"]))
            } catch {
                context.showToast(ToastItemModel(
                    id: "space.connector.restart",
                    title: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                ))
            }
        }
    }

    private func detachConnector(_ connector: API.Connector, from space: API.ChatSpace) {
        if space.connectorIds.contains(connector.id) {
            let next = shWsSpacesToggledConnectorIds(current: space.connectorIds, connectorId: connector.id)
            patchSpace(API.ChatSpacePatch(connectorIds: next))
        }
        if let boundSpaces = connector.spaceIds, boundSpaces.contains(space.id) {
            let remaining = boundSpaces.filter { $0 != space.id }
            Task {
                do {
                    _ = try await context.store.mutate(
                        API.updateConnector(id: connector.id, body: API.ConnectorPatch(revision: connector.revision, spaceIds: remaining)),
                        invalidating: QueryInvalidation(resources: ["connectors", "spaces"])
                    )
                } catch {
                    context.showToast(ToastItemModel(
                        id: "space.connector.detach",
                        title: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    ))
                }
            }
        }
    }

    // MARK: - Sources

    private func sourcesSection(space: API.ChatSpace, sourcesData: API.ChatSpaceSourceList?, p: NativePalette) -> some View {
        let sources = sourcesData?.sources ?? []

        return VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("SOURCES")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                if !sources.isEmpty {
                    Text("\(sources.count)")
                        .font(.system(size: 10.5))
                        .foregroundStyle(p.tertiaryText)
                }
                Spacer()
                sourcesAccessory(p: p)
            }
            sourcesBody(space: space, sourcesData: sourcesData, p: p)
        }
    }

    private func sourcesAccessory(p: NativePalette) -> some View {
        Button("Manage") { onManageSources() }
            .buttonStyle(.plain)
            .font(.system(size: 11))
            .foregroundStyle(p.accent)
            .accessibilityLabel("Manage sources")
    }

    private func sourcesBody(space: API.ChatSpace, sourcesData: API.ChatSpaceSourceList?, p: NativePalette) -> some View {
        let sources = sourcesData?.sources ?? []
        let inlineTokens = sourcesData?.inlineTokens ?? space.inlineTokens
        let inlineBudget = sourcesData?.inlineBudget ?? 40_000
        let fraction = inlineBudget > 0 ? min(1.0, Double(inlineTokens) / Double(inlineBudget)) : 0

        return VStack(alignment: .leading, spacing: 8) {
            if sources.isEmpty {
                Text("Static files, snippets, and links attached to this Space.")
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.tertiaryText)
            } else {
                ForEach(sources.prefix(5), id: \.id) { source in
                    HStack(spacing: 6) {
                        Text(SpacesLogic.sourceName(source))
                            .font(.system(size: 12))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                        Spacer()
                        Text(SpacesLogic.sourceKindLabel(source.kind))
                            .font(.system(size: 10.5))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
            }

            VStack(alignment: .leading, spacing: 4) {
                ProgressView(value: fraction)
                    .tint(p.accent)
                Text("\(SpacesLogic.formatTokens(inlineTokens)) of \(SpacesLogic.formatTokens(inlineBudget)) inline tokens")
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.tertiaryText)
            }
        }
    }

    // MARK: - Branches & PRs

    private func branchesSection(branches: [API.ChatSpaceBranch], p: NativePalette) -> some View {
        let active = SpacesLogic.activeBranches(branches)
        let closed = SpacesLogic.closedBranches(branches)

        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("BRANCHES & PULL REQUESTS")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                Spacer()
                Button {
                    syncBranches()
                } label: {
                    if syncingBranches {
                        ProgressView().controlSize(.mini)
                    } else {
                        Image(systemName: "arrow.clockwise")
                            .font(.system(size: 10.5))
                            .foregroundStyle(p.accent)
                    }
                }
                .buttonStyle(.plain)
                .disabled(syncingBranches)
                .help("Check GitHub for merged or closed pull requests")
            }

            if branches.isEmpty {
                Text("No branches or pull requests in this Space yet.")
                    .font(.system(size: 12))
                    .foregroundStyle(p.tertiaryText)
            } else {
                if active.isEmpty {
                    Text("No branches or pull requests in flight.")
                        .font(.system(size: 12))
                        .foregroundStyle(p.tertiaryText)
                } else {
                    ForEach(active, id: \.spaceBranchKey) { b in
                        branchRow(b, dimmed: false, p: p)
                    }
                }

                if !closed.isEmpty {
                    DisclosureGroup(isExpanded: $showClosedBranches) {
                        VStack(alignment: .leading, spacing: 8) {
                            ForEach(closed, id: \.spaceBranchKey) { b in
                                branchRow(b, dimmed: true, p: p)
                            }
                        }
                        .padding(.top, 6)
                    } label: {
                        Text("Merged & Closed (\(closed.count))")
                            .font(.system(size: 11, weight: .medium))
                            .foregroundStyle(p.secondaryText)
                    }
                    .padding(.top, 4)
                }
            }
        }
    }

    private func branchRow(_ b: API.ChatSpaceBranch, dimmed: Bool, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Image(systemName: b.prState == .merged ? "arrow.triangle.merge" : "arrow.triangle.branch")
                    .font(.system(size: 11))
                    .foregroundStyle(dimmed ? p.tertiaryText : p.accent)
                Text(b.branch)
                    .font(.system(size: 12, weight: .medium, design: .monospaced))
                    .foregroundStyle(dimmed ? p.secondaryText : p.text)
                    .lineLimit(1)
                Spacer()
                if let prUrl = b.prUrl, !prUrl.isEmpty {
                    Button(b.prNumber.map { "PR #\($0) \u{2197}" } ?? "PR \u{2197}") {
                        context.openExternal(prUrl)
                    }
                    .buttonStyle(.plain)
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(p.accent)
                }
            }
            HStack(spacing: 6) {
                Text(enPrCrRepoName(url: b.repoUrl))
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.tertiaryText)
                Text("\u{00B7} \(SpacesLogic.branchStatusLabel(for: b))")
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.secondaryText)
                Spacer()
                Button(b.chatTitle.isEmpty ? "Open chat" : b.chatTitle) {
                    context.navigate("/chat/\(b.chatId)")
                }
                .buttonStyle(.plain)
                .font(.system(size: 10.5))
                .foregroundStyle(p.accent)
                .lineLimit(1)
            }
        }
        .padding(8)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
    }

    private func syncBranches() {
        guard !syncingBranches else { return }
        syncingBranches = true
        Task {
            defer { syncingBranches = false }
            do {
                let refreshed = try await context.store.mutate(
                    API.syncChatSpaceBranches(spaceId: spaceId),
                    invalidating: QueryInvalidation(resources: ["chat-spaces", "spaces"])
                )
                context.store.setData(
                    API.ListChatSpaceBranchesResponse(branches: refreshed.branches),
                    for: branchesRequest
                )
            } catch {
                context.showToast(ToastItemModel(id: "space.branches.sync", title: (error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error))
            }
        }
    }

    // MARK: - Mutations

    private func patchSpace(_ patch: API.ChatSpacePatch) {
        Task {
            do {
                let updated = try await context.store.mutate(
                    API.updateChatSpace(spaceId: spaceId, body: patch),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
                context.store.setData(updated, for: spaceRequest)
            } catch {
                context.showToast(ToastItemModel(id: "space.patch", title: (error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error))
            }
        }
    }

    private func addSpacePackages(to space: API.ChatSpace) {
        let tokens = newPackageInput
            .split(whereSeparator: { $0 == "," || $0.isWhitespace })
            .map(String.init)
            .filter { !$0.isEmpty }
        guard !tokens.isEmpty else { return }

        var next = space.vmDeps?.nixPackages ?? []
        var invalid: [String] = []
        for raw in tokens {
            guard let clean = enTlVmNormalizeNixAttr(raw: raw) else {
                invalid.append(raw)
                continue
            }
            if !next.contains(clean) {
                next.append(clean)
            }
        }
        if !invalid.isEmpty {
            packageError = "Invalid Nix package name: \(invalid.joined(separator: ", "))"
            return
        }
        next.sort()
        packageError = nil
        newPackageInput = ""
        addingPackage = false
        patchSpace(API.ChatSpacePatch(vmDeps: API.SpaceVMDeps(nixPackages: next)))
    }

    private func removeSpacePackage(_ pkg: String, from space: API.ChatSpace) {
        let next = (space.vmDeps?.nixPackages ?? []).filter { $0 != pkg }
        patchSpace(API.ChatSpacePatch(vmDeps: API.SpaceVMDeps(nixPackages: next)))
    }

    private func startAutoDetectPackagesChat(space: API.ChatSpace, repos: [API.ChatSpaceRepository]) {
        guard !detectingPackages else { return }
        detectingPackages = true
        let prompt = VMDepsDisplay.spaceAutoDetectPrompt(
            spaceName: space.name,
            repoUrls: repos.map(\.repoUrl),
            existingPackages: space.vmDeps?.nixPackages ?? []
        )
        Task {
            defer { detectingPackages = false }
            do {
                let created = try await context.store.mutate(
                    API.createChat(body: API.NewChat(
                        personaId: space.personaId,
                        repoUrl: repos.first?.repoUrl,
                        spaceId: space.id
                    )),
                    invalidating: QueryInvalidation(resources: ["chats", "spaces"])
                )
                _ = try await context.store.mutate(
                    API.postChatMessage(
                        id: created.id,
                        body: API.NewChatMessage(body: prompt)
                    ),
                    invalidating: QueryInvalidation(resources: ["chats", "spaces"])
                )
                context.navigate("/chat/\(created.id)")
            } catch {
                context.showToast(ToastItemModel(
                    id: "space.packages.detect",
                    title: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                ))
            }
        }
    }

    private func startSetupPRGatesChat(space: API.ChatSpace, repos: [API.ChatSpaceRepository]) {
        guard !settingUpPRGates else { return }
        settingUpPRGates = true
        let prompt = PRGateConfigDisplay.spaceSetupPrompt(
            spaceName: space.name,
            repoUrls: repos.map(\.repoUrl),
            currentPolicy: space.prGates
        )
        Task {
            defer { settingUpPRGates = false }
            do {
                let created = try await context.store.mutate(
                    API.createChat(body: API.NewChat(
                        personaId: space.personaId,
                        repoUrl: repos.first?.repoUrl,
                        spaceId: space.id
                    )),
                    invalidating: QueryInvalidation(resources: ["chats", "spaces"])
                )
                _ = try await context.store.mutate(
                    API.postChatMessage(
                        id: created.id,
                        body: API.NewChatMessage(body: prompt)
                    ),
                    invalidating: QueryInvalidation(resources: ["chats", "spaces"])
                )
                context.navigate("/chat/\(created.id)")
            } catch {
                context.showToast(ToastItemModel(
                    id: "space.prgates.setup",
                    title: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                ))
            }
        }
    }

    private func applySpaceGatePreset(_ preset: API.PRGatePreset) {
        guard preset != .custom else { return }
        let policy = PRGateConfigDisplay.presetPolicy(preset)
        loadPRGatesDraft(from: policy)
        patchSpace(API.ChatSpacePatch(prGates: policy))
    }

    private func loadPRGatesDraft(from raw: API.PersonaPRGates?) {
        let g = raw ?? PRGateConfigDisplay.presetPolicy(.off)
        gatePRContract = g.prContract == true
        gateRequiredSectionsText = ccChatPrGateFormatRequiredSections(sections: g.requiredSections)
        gateMaxTitleLength = g.maxTitleLength ?? 72
        gateCleanWorktree = g.cleanWorktree == true
        gateDiffBudget = g.diffBudget == true
        gateMaxChangedLines = g.maxChangedLines ?? 600
        gateMaxChangedFiles = g.maxChangedFiles ?? 15
        gateDraftExempt = g.draftExempt ?? true
        gateTestPaired = g.testPaired == true
        gateNoSecretsAndPatterns = g.noSecretsAndPatterns == true
        gateBuild = g.build == true
        gateLint = g.lint == true
        gateTests = g.tests == true
        gateCodegenSync = g.codegenSync == true
        gateNoUnwiredExports = g.noUnwiredExports == true
        gateBlockAutoPush = g.blockAutoPush ?? true
        gateRequireOverride = g.requireOverride ?? true
        gateAskBeforeRunning = g.runMode == .ask
        gateAutoRemediate = g.autoRemediate ?? true
        gateMaxRemediationAttempts = g.maxRemediationAttempts ?? PRGateConfigDisplay.defaultMaxRemediationAttempts
    }

    private func currentDraftPRGates() -> API.PersonaPRGates {
        let base = API.PersonaPRGates(
            autoRemediate: gateAutoRemediate,
            blockAutoPush: gateBlockAutoPush,
            build: gateBuild,
            cleanWorktree: gateCleanWorktree,
            codegenSync: gateCodegenSync,
            diffBudget: gateDiffBudget,
            draftExempt: gateDraftExempt,
            lint: gateLint,
            maxChangedFiles: gateMaxChangedFiles,
            maxChangedLines: gateMaxChangedLines,
            maxRemediationAttempts: gateMaxRemediationAttempts,
            maxTitleLength: gateMaxTitleLength,
            noSecretsAndPatterns: gateNoSecretsAndPatterns,
            noUnwiredExports: gateNoUnwiredExports,
            prContract: gatePRContract,
            preset: nil,
            requireOverride: gateRequireOverride,
            requiredSections: ccChatPrGateParseRequiredSections(raw: gateRequiredSectionsText),
            runMode: gateAskBeforeRunning ? .ask : .always,
            testPaired: gateTestPaired,
            tests: gateTests
        )
        let detected = PRGateConfigDisplay.detectedPreset(for: base)
        return API.PersonaPRGates(
            autoRemediate: base.autoRemediate,
            blockAutoPush: base.blockAutoPush,
            build: base.build,
            cleanWorktree: base.cleanWorktree,
            codegenSync: base.codegenSync,
            diffBudget: base.diffBudget,
            draftExempt: base.draftExempt,
            lint: base.lint,
            maxChangedFiles: base.maxChangedFiles,
            maxChangedLines: base.maxChangedLines,
            maxRemediationAttempts: base.maxRemediationAttempts,
            maxTitleLength: base.maxTitleLength,
            noSecretsAndPatterns: base.noSecretsAndPatterns,
            noUnwiredExports: base.noUnwiredExports,
            prContract: base.prContract,
            preset: detected,
            requireOverride: base.requireOverride,
            requiredSections: base.requiredSections,
            runMode: base.runMode,
            testPaired: base.testPaired,
            tests: base.tests
        )
    }

    private func addRepo() {
        let trimmed = newRepoURL.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !savingRepo else { return }
        savingRepo = true
        repoError = nil
        Task {
            defer { savingRepo = false }
            do {
                _ = try await context.store.mutate(
                    API.addChatSpaceRepository(
                        spaceId: spaceId,
                        body: API.NewChatSpaceRepository(readOnly: newRepoReadOnly, repoUrl: trimmed)
                    ),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
                newRepoURL = ""
                newRepoReadOnly = false
                addingRepo = false
            } catch {
                repoError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func toggleRepoReadOnly(_ repo: API.ChatSpaceRepository) {
        Task {
            do {
                _ = try await context.store.mutate(
                    API.updateChatSpaceRepository(
                        spaceId: spaceId,
                        repoId: repo.id,
                        body: API.ChatSpaceRepositoryPatch(readOnly: !repo.readOnly)
                    ),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
            } catch {
                context.showToast(ToastItemModel(id: "space.repo", title: (error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error))
            }
        }
    }

    private func deleteRepo(_ repoId: String) {
        Task {
            do {
                _ = try await context.store.mutate(
                    API.deleteChatSpaceRepository(spaceId: spaceId, repoId: repoId),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
            } catch {
                context.showToast(ToastItemModel(id: "space.repo.del", title: (error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error))
            }
        }
    }

    private func applyKnowledgeSuggestion(_ suggestion: SpacesLogic.KnowledgeLinkSuggestion) {
        suppressNextPathChange = true
        newKnowledgePath = suggestion.path
        suggestionsDismissed = true
        selectedSuggestionIndex = 0
        knowledgeError = nil
        knowledgePathFocused = true
    }

    private func loadKnowledgePages() async {
        guard let client = context.store.client else { return }
        loadingKnowledgePages = true
        defer { loadingKnowledgePages = false }
        var loaded: [KnowledgePageRow] = []
        var offset = 0
        while offset <= 20_000 {
            guard !Task.isCancelled else { return }
            do {
                let table = try await client.send(
                    KnowledgeAPI.listPages(includeAgent: true, limit: 200, offset: offset)
                )
                if offset == 0 {
                    context.store.setData(table, for: Self.knowledgePagesRequest)
                }
                loaded.append(contentsOf: table.rows)
                if !table.hasMore || table.rows.isEmpty { break }
                offset += 200
            } catch {
                break
            }
        }
        guard !Task.isCancelled else { return }
        if !loaded.isEmpty || knowledgePages.isEmpty {
            knowledgePages = loaded
        }
    }

    private func addKnowledgeLink() {
        let trimmed = newKnowledgePath.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !savingKnowledge else { return }
        savingKnowledge = true
        knowledgeError = nil
        Task {
            defer { savingKnowledge = false }
            do {
                _ = try await context.store.mutate(
                    API.addChatSpaceKnowledgeLink(
                        spaceId: spaceId,
                        body: API.NewChatSpaceKnowledgeLink(
                            kind: newKnowledgeKind,
                            path: trimmed,
                            pinned: newKnowledgeKind == .page ? newKnowledgePinned : false
                        )
                    ),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
                newKnowledgePath = ""
                newKnowledgePinned = false
                addingKnowledge = false
            } catch {
                knowledgeError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func toggleKnowledgePin(_ link: API.ChatSpaceKnowledgeLink) {
        Task {
            do {
                _ = try await context.store.mutate(
                    API.updateChatSpaceKnowledgeLink(
                        spaceId: spaceId,
                        linkId: link.id,
                        body: API.ChatSpaceKnowledgeLinkPatch(pinned: !link.pinned)
                    ),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
            } catch {
                context.showToast(ToastItemModel(id: "space.know.pin", title: (error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error))
            }
        }
    }

    private func deleteKnowledgeLink(_ linkId: String) {
        Task {
            do {
                _ = try await context.store.mutate(
                    API.deleteChatSpaceKnowledgeLink(spaceId: spaceId, linkId: linkId),
                    invalidating: QueryInvalidation(resources: ["spaces"])
                )
            } catch {
                context.showToast(ToastItemModel(id: "space.know.del", title: (error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error))
            }
        }
    }
}

import SwiftUI
import VesperCore

/// `/war-room` and `/war-room/:id`: Native macOS Blind War Room & Calibrated Decision Ledger.
struct WarRoomScreen: View {
    typealias NavSection = WarRoomNav.Section

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var activeSection: NavSection = .sessions
    @State private var searchQuery = ""

    // Sessions & active deliberation
    @State private var sessions: [WarRoomSession] = []
    @State private var selectedSessionId: String?
    @State private var sessionDetail: WarRoomSessionDetail?
    @State private var activePhase: WarRoomPhase = .blind
    @State private var loadingSessions = true
    @State private var loadingDetail = false
    @State private var runningDeliberation = false
    @State private var loadError: String?

    // Decision Ledger & Calibration
    @State private var decisions: [WarRoomDecisionEntry] = []
    @State private var selectedDecisionId: String?
    @State private var ledgerFilter: WarRoomDecisionFilter = .all
    @State private var calibration: WarRoomCalibrationStats?
    @State private var loadingLedger = false

    // Sheets & confirmations
    @State private var newSessionSheetOpen = false
    @State private var commitSheetDetail: WarRoomSessionDetail?
    @State private var outcomeSheetDecision: WarRoomDecisionEntry?
    @State private var standaloneDecisionSheetOpen = false
    @State private var sessionPendingDelete: WarRoomSession?
    @State private var actionError: String?

    private static let personasQuery = API.listPersonas()
    private static let modelsQuery = API.listChatModels()

    private var availablePersonas: [API.Persona] {
        context.store.entry(Self.personasQuery).data?.personas ?? []
    }

    private var pollingSessionKey: String? {
        guard let detail = sessionDetail,
              WarRoomLogic.isRunningStatus(detail.session.status) else { return nil }
        return "\(detail.session.id):\(detail.session.status)"
    }

    private var selectedSession: WarRoomSession? {
        guard let selectedSessionId else { return nil }
        return sessions.first { $0.id == selectedSessionId }
    }

    private var currentChrome: NativeChrome {
        var items: [ShellToolbarItem] = [
            ShellToolbarItem(
                id: "war_room.refresh",
                label: "Refresh",
                icon: "refresh",
                kind: .button,
                accent: false,
                showsLabel: false
            ),
        ]
        switch activeSection {
        case .sessions:
            if let detail = sessionDetail {
                items.append(
                    ShellToolbarItem(
                        id: "war_room.rerun",
                        label: "Re-run",
                        icon: "play",
                        kind: .button,
                        disabled: runningDeliberation || WarRoomLogic.isRunningStatus(detail.session.status),
                        accent: false,
                        showsLabel: true
                    )
                )
                if detail.session.status == "ready" || detail.session.synthesis != nil {
                    items.append(
                        ShellToolbarItem(
                            id: "war_room.commit",
                            label: "Commit Decision",
                            icon: "check",
                            kind: .button,
                            accent: true,
                            showsLabel: true
                        )
                    )
                }
                items.append(
                    ShellToolbarItem(
                        id: "war_room.new_session",
                        label: "New War Room",
                        icon: "plus",
                        kind: .button,
                        accent: false,
                        showsLabel: true
                    )
                )
            } else {
                items.append(
                    ShellToolbarItem(
                        id: "war_room.new_session",
                        label: "New War Room",
                        icon: "plus",
                        kind: .button,
                        accent: true,
                        showsLabel: true
                    )
                )
            }
        case .ledger:
            items.append(
                ShellToolbarItem(
                    id: "war_room.log_decision",
                    label: "Log Decision",
                    icon: "plus",
                    kind: .button,
                    accent: true,
                    showsLabel: true
                )
            )
        case .calibration:
            items.append(
                ShellToolbarItem(
                    id: "war_room.open_due",
                    label: "Due Reviews",
                    icon: "clock",
                    kind: .button,
                    accent: (calibration?.dueCount ?? 0) > 0,
                    showsLabel: true
                )
            )
            items.append(
                ShellToolbarItem(
                    id: "war_room.new_session",
                    label: "New War Room",
                    icon: "plus",
                    kind: .button,
                    accent: false,
                    showsLabel: true
                )
            )
        }

        let subtitle: String = switch activeSection {
        case .sessions:
            selectedSession?.title ?? "Blind Multi-Persona Deliberation"
        case .ledger:
            "Calibrated Decision Ledger"
        case .calibration:
            calibration.map { WarRoomLogic.calibrationGrade(for: $0) } ?? "Calibration Curve & Prescience"
        }

        return NativeChrome(
            title: "War Room",
            subtitle: subtitle,
            toolbarItems: items,
            navigator: WarRoomNav.navModel(
                section: activeSection,
                sessions: sessions,
                selectedSessionId: selectedSessionId,
                decisions: decisions,
                selectedDecisionId: selectedDecisionId,
                ledgerFilter: ledgerFilter,
                calibration: calibration,
                search: searchQuery,
                loading: loadingSessions || loadingLedger
            )
        )
    }

    var body: some View {
        VStack(spacing: 0) {
            if let actionError {
                HStack(spacing: 10) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    Text(actionError)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.text)
                    Spacer()
                    Button("Dismiss") { self.actionError = nil }
                        .buttonStyle(.vesper())
                }
                .padding(.horizontal, 20)
                .padding(.vertical, 10)
                .background(theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.12)))
                Divider().overlay(theme.palette.border)
            }

            mainContent
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(theme.palette.background)
        }
        .onChange(of: currentChrome, initial: true) { _, next in
            context.chrome = next
        }
        .onAppear {
            context.chrome = currentChrome
            context.onCommand = { command in handleCommand(command) }
        }
        .onDisappear {
            context.onCommand = nil
        }
        .task {
            context.store.load(Self.personasQuery)
            context.store.load(Self.modelsQuery)
            if let routeId = context.match.params["id"], !routeId.isEmpty {
                selectedSessionId = routeId
                activeSection = .sessions
            }
            await refreshAll(selectFirstIfNeeded: selectedSessionId == nil)
        }
        .onChange(of: context.match.params["id"]) { _, nextId in
            guard let nextId, !nextId.isEmpty, nextId != selectedSessionId else { return }
            selectedSessionId = nextId
            activeSection = .sessions
        }
        .task(id: selectedSessionId) {
            await loadSelectedSessionDetail()
        }
        .task(id: pollingSessionKey) {
            guard pollingSessionKey != nil, let sessionId = selectedSessionId else { return }
            await pollRunningSession(id: sessionId)
        }
        .sheet(isPresented: $newSessionSheetOpen) {
            WarRoomNewSessionSheet(personas: availablePersonas) { createdDetail in
                handleCreatedSession(createdDetail)
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .sheet(item: $commitSheetDetail) { detail in
            WarRoomCommitDecisionSheet(detail: detail) { committed in
                handleCommittedDecision(committed, forSessionId: detail.session.id)
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .sheet(item: $outcomeSheetDecision) { decision in
            WarRoomRecordOutcomeSheet(
                decision: decision,
                candidatePersonas: candidatePersonas(for: decision)
            ) { updated in
                handleRecordedOutcome(updated)
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .sheet(isPresented: $standaloneDecisionSheetOpen) {
            WarRoomStandaloneDecisionSheet { created in
                decisions.insert(created, at: 0)
                selectedDecisionId = created.id
                activeSection = .ledger
                Task { await loadCalibration() }
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .alert(
            "Delete War Room Session?",
            isPresented: Binding(
                get: { sessionPendingDelete != nil },
                set: { if !$0 { sessionPendingDelete = nil } }
            ),
            presenting: sessionPendingDelete
        ) { target in
            Button("Delete", role: .destructive) {
                Task { await deleteSession(target) }
            }
            Button("Cancel", role: .cancel) {
                sessionPendingDelete = nil
            }
        } message: { target in
            Text("Delete \"\(target.title)\" and its blind papers and red-team critiques? Linked Decision Ledger records will remain.")
        }
    }

    // MARK: - Main Content Switcher

    @ViewBuilder
    private var mainContent: some View {
        switch activeSection {
        case .sessions:
            sessionsPane
        case .ledger:
            WarRoomDecisionLedgerView(
                decisions: decisions,
                calibration: calibration,
                filter: $ledgerFilter,
                searchQuery: searchQuery,
                selectedDecisionId: selectedDecisionId,
                loading: loadingLedger,
                onLogStandalone: { standaloneDecisionSheetOpen = true },
                onRecordOutcome: { outcomeSheetDecision = $0 },
                onOpenKnowledge: { openKnowledge(for: $0) },
                onOpenSession: { sessionId in
                    selectedSessionId = sessionId
                    activeSection = .sessions
                },
                onOpenCalibration: { activeSection = .calibration }
            )
        case .calibration:
            WarRoomCalibrationView(
                stats: calibration,
                dueDecisions: decisions.filter { WarRoomLogic.isDecisionDue($0) },
                loading: loadingLedger && calibration == nil,
                onRecordOutcome: { outcomeSheetDecision = $0 },
                onOpenLedger: { filter in
                    ledgerFilter = filter
                    activeSection = .ledger
                }
            )
        }
    }

    @ViewBuilder
    private var sessionsPane: some View {
        if let detail = sessionDetail {
            WarRoomDeliberationView(
                detail: detail,
                activePhase: $activePhase,
                running: runningDeliberation || WarRoomLogic.isRunningStatus(detail.session.status),
                onRerun: { phase in
                    Task { await rerunSession(id: detail.session.id, phase: phase) }
                },
                onCommit: {
                    commitSheetDetail = detail
                },
                onOpenKnowledge: { openKnowledge(for: $0) },
                onRecordOutcome: { outcomeSheetDecision = $0 }
            )
        } else if loadingSessions || loadingDetail {
            VStack(alignment: .leading, spacing: 14) {
                SkeletonBar(height: 54)
                HStack(spacing: 14) {
                    SkeletonBar(height: 220)
                    SkeletonBar(height: 220)
                }
                SkeletonBar(height: 160)
            }
            .padding(28)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else if let loadError, sessions.isEmpty {
            QueryErrorView(message: loadError) {
                Task { await refreshAll(selectFirstIfNeeded: true) }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else {
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack(spacing: 8) {
                            Image(systemName: "scale.3d")
                                .font(.system(size: 18, weight: .semibold))
                                .foregroundStyle(theme.palette.accent)
                            Text("Launch a Blind War Room")
                                .vesperText(.heading, theme)
                        }
                        Text("Pit 2\u{2013}6 personas against a high-stakes decision in strict isolation first, cross-examine assumptions in red-team pre-mortem, then commit a calibrated bet with kill criteria.")
                            .vesperText(.body, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                            .frame(maxWidth: 720, alignment: .leading)
                    }

                    WarRoomLauncherForm(
                        personas: availablePersonas,
                        isSheet: false,
                        onCancel: nil,
                        onCreated: { createdDetail in
                            handleCreatedSession(createdDetail)
                        }
                    )
                }
                .padding(28)
                .frame(maxWidth: 920, alignment: .leading)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    // MARK: - Native Shell Commands

    private func handleCommand(_ command: NativeCommand) {
        if case .toolbarAction(let itemId, _) = command {
            switch itemId {
            case "war_room.refresh":
                Task { await refreshAll(selectFirstIfNeeded: false) }
            case "war_room.new_session":
                newSessionSheetOpen = true
            case "war_room.rerun":
                if let id = sessionDetail?.session.id {
                    Task { await rerunSession(id: id, phase: "all") }
                }
            case "war_room.commit":
                if let detail = sessionDetail {
                    commitSheetDetail = detail
                }
            case "war_room.log_decision":
                standaloneDecisionSheetOpen = true
            case "war_room.open_due":
                ledgerFilter = .due
                activeSection = .ledger
            default:
                break
            }
            return
        }

        guard let action = WarRoomNav.action(for: command) else { return }
        switch action {
        case .refresh:
            Task { await refreshAll(selectFirstIfNeeded: false) }
        case .newSession:
            newSessionSheetOpen = true
        case .search(let query):
            searchQuery = query
        case .selectSection(let section):
            activeSection = section
        case .selectSession(let id):
            activeSection = .sessions
            selectedSessionId = id
        case .rerunSession(let id):
            activeSection = .sessions
            selectedSessionId = id
            Task { await rerunSession(id: id, phase: "all") }
        case .deleteSession(let id):
            sessionPendingDelete = sessions.first { $0.id == id }
        case .selectLedgerFilter(let filter):
            activeSection = .ledger
            ledgerFilter = filter
        case .selectDecision(let id):
            activeSection = .ledger
            selectedDecisionId = id
            if let decision = decisions.first(where: { $0.id == id }),
               WarRoomLogic.isDecisionDue(decision) {
                outcomeSheetDecision = decision
            }
        case .openKnowledge(let decisionId):
            if let decision = decisions.first(where: { $0.id == decisionId }) {
                openKnowledge(for: decision)
            }
        }
    }

    // MARK: - Data Loading & Mutations

    private func refreshAll(selectFirstIfNeeded: Bool) async {
        await withTaskGroup(of: Void.self) { group in
            group.addTask { await loadSessions(selectFirstIfNeeded: selectFirstIfNeeded) }
            group.addTask { await loadDecisions() }
            group.addTask { await loadCalibration() }
        }
        if selectedSessionId != nil {
            await loadSelectedSessionDetail()
        }
    }

    private func loadSessions(selectFirstIfNeeded: Bool) async {
        guard let client = context.store.client else {
            loadingSessions = false
            return
        }
        if sessions.isEmpty { loadingSessions = true }
        loadError = nil
        do {
            let resp = try await WarRoomAPI.listSessions(using: client)
            sessions = resp.sessions
            if selectFirstIfNeeded, selectedSessionId == nil, let first = resp.sessions.first {
                selectedSessionId = first.id
            } else if let current = selectedSessionId,
                      !resp.sessions.contains(where: { $0.id == current }),
                      sessionDetail?.session.id != current {
                selectedSessionId = resp.sessions.first?.id
            }
        } catch {
            loadError = String(describing: error)
        }
        loadingSessions = false
    }

    private func loadSelectedSessionDetail() async {
        guard let id = selectedSessionId, !id.isEmpty else {
            sessionDetail = nil
            return
        }
        guard let client = context.store.client else { return }
        loadingDetail = true
        do {
            let detail = try await WarRoomAPI.getSession(id: id, using: client)
            sessionDetail = detail
            activePhase = WarRoomLogic.defaultPhase(for: detail)
            upsertSessionSummary(detail.session)
        } catch {
            actionError = "Could not load War Room session: \(error.localizedDescription)"
        }
        loadingDetail = false
    }

    private func pollRunningSession(id: String) async {
        guard let client = context.store.client else { return }
        while !Task.isCancelled {
            try? await Task.sleep(for: .seconds(2))
            if Task.isCancelled { return }
            guard selectedSessionId == id else { return }
            do {
                let detail = try await WarRoomAPI.getSession(id: id, using: client)
                guard selectedSessionId == id else { return }
                let wasRunning = sessionDetail.map { WarRoomLogic.isRunningStatus($0.session.status) } ?? false
                sessionDetail = detail
                upsertSessionSummary(detail.session)
                if !WarRoomLogic.isRunningStatus(detail.session.status) {
                    if wasRunning {
                        activePhase = WarRoomLogic.defaultPhase(for: detail)
                    }
                    return
                }
            } catch {
                // Keep polling through transient network errors.
            }
        }
    }

    private func loadDecisions() async {
        guard let client = context.store.client else { return }
        loadingLedger = true
        do {
            let resp = try await WarRoomAPI.listDecisions(using: client)
            decisions = resp.decisions
        } catch {
            actionError = "Could not load Decision Ledger: \(error.localizedDescription)"
        }
        loadingLedger = false
    }

    private func loadCalibration() async {
        guard let client = context.store.client else { return }
        do {
            calibration = try await WarRoomAPI.getCalibration(using: client)
        } catch {
            // Keep existing stats if transient error occurs.
        }
    }

    private func rerunSession(id: String, phase: String) async {
        guard let client = context.store.client, !runningDeliberation else { return }
        runningDeliberation = true
        actionError = nil
        do {
            let updated = try await WarRoomAPI.runSession(id: id, phase: phase, using: client)
            sessionDetail = updated
            upsertSessionSummary(updated.session)
            activePhase = WarRoomLogic.defaultPhase(for: updated)
        } catch {
            actionError = "Deliberation failed: \(error.localizedDescription)"
        }
        runningDeliberation = false
    }

    private func deleteSession(_ target: WarRoomSession) async {
        guard let client = context.store.client else { return }
        do {
            try await WarRoomAPI.deleteSession(id: target.id, using: client)
            sessions.removeAll { $0.id == target.id }
            if selectedSessionId == target.id {
                selectedSessionId = sessions.first?.id
                if selectedSessionId == nil {
                    sessionDetail = nil
                }
            }
        } catch {
            actionError = "Could not delete session: \(error.localizedDescription)"
        }
        sessionPendingDelete = nil
    }

    private func handleCreatedSession(_ createdDetail: WarRoomSessionDetail) {
        upsertSessionSummary(createdDetail.session)
        selectedSessionId = createdDetail.session.id
        sessionDetail = createdDetail
        activePhase = WarRoomLogic.defaultPhase(for: createdDetail)
        activeSection = .sessions
    }

    private func handleCommittedDecision(_ committed: WarRoomDecisionEntry, forSessionId sessionId: String) {
        decisions.insert(committed, at: 0)
        selectedDecisionId = committed.id
        if var detail = sessionDetail, detail.session.id == sessionId {
            detail.session.status = "decided"
            detail.linkedDecisions.insert(committed, at: 0)
            sessionDetail = detail
            upsertSessionSummary(detail.session)
        }
        Task { await loadCalibration() }
    }

    private func handleRecordedOutcome(_ updated: WarRoomDecisionEntry) {
        if let idx = decisions.firstIndex(where: { $0.id == updated.id }) {
            decisions[idx] = updated
        } else {
            decisions.insert(updated, at: 0)
        }
        if var detail = sessionDetail,
           let linkedIdx = detail.linkedDecisions.firstIndex(where: { $0.id == updated.id }) {
            detail.linkedDecisions[linkedIdx] = updated
            sessionDetail = detail
        }
        Task { await loadCalibration() }
    }

    private func upsertSessionSummary(_ session: WarRoomSession) {
        if let idx = sessions.firstIndex(where: { $0.id == session.id }) {
            sessions[idx] = session
        } else {
            sessions.insert(session, at: 0)
        }
    }

    private func openKnowledge(for decision: WarRoomDecisionEntry) {
        guard let route = WarRoomLogic.knowledgeRoute(for: decision) else { return }
        context.navigate(route)
    }

    private func candidatePersonas(for decision: WarRoomDecisionEntry) -> [WarRoomPersonaProfile] {
        if let detail = sessionDetail, detail.session.id == decision.warRoomSessionId, !detail.personas.isEmpty {
            return detail.personas
        }
        if let sid = decision.warRoomSessionId,
           let matched = sessions.first(where: { $0.id == sid }),
           !matched.personas.isEmpty {
            return matched.personas
        }
        return availablePersonas.map { p in
            WarRoomPersonaProfile(id: p.id, name: p.name, color: p.color, role: p.tone.rawValue)
        }
    }
}

import AppKit
import SwiftUI
import VesperCore

/// `/mission` (`⌘0`): cross-space Mission Control cockpit + native Mail Butler triage UI.
/// Top strip shows every running agent/workflow across all Spaces with one-click Steer/Stop;
/// below sits a unified keyboard-driven decision queue (`j/k` move, `a` approve/accept, `d` deny/reject,
/// `u` undo Mail move, `e` mark Inbox done, `↵` open).
struct MissionControlScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var filter: MissionControlLogic.QueueFilter = .all
    @State private var mailSubfilter: MissionControlLogic.MailSubfilter = .all
    @State private var searchText = ""
    @State private var selectedId: String?
    @State private var selectedIndex = 0
    @State private var inboxModel = InboxModel()
    @State private var busyIds: Set<String> = []
    @State private var clearingAll = false
    @State private var pendingClearPlan: MissionControlLogic.ClearPlan?
    @State private var errorMessage: String?
    @State private var showRulesSheet = false
    @State private var syncingContacts = false
    @State private var steerTargetChatId: String?
    @State private var steerDraft = ""
    @State private var steeringBusy = false
    @State private var observingMail = false
    @FocusState private var listHasFocus: Bool

    private static let inboxReq = API.listInbox()
    private static let chatsReq = API.listChats(archived: false)
    private static let workflowRunsReq = API.listWorkflowRuns()
    private static let pushesReq = MissionAPI.listPendingPushRequests()
    private static let knowledgeReviewsReq = KnowledgeAPI.listPendingReviews()
    private static let mailAccountReq = API.getMailAccount()
    private static let mailLogReq = API.listMailTriageLog(limit: 100)
    private static let mailRulesReq = API.listMailRules()
    private static let dueFollowupsReq = MailClientAPI.listDueFollowups(limit: 20)

    var body: some View {
        let p = theme.palette
        let inboxItems = context.store.entry(Self.inboxReq).data?.items ?? []
        let chats = context.store.entry(Self.chatsReq).data?.chats ?? []
        let workflowRuns = context.store.entry(Self.workflowRunsReq).data?.runs ?? []
        let pushRequests = context.store.entry(Self.pushesReq).data?.requests ?? []
        let knowledgeReviews = context.store.entry(Self.knowledgeReviewsReq).data?.reviews ?? []
        let mailAccountResp = context.store.entry(Self.mailAccountReq).data
        let mailAccount = mailAccountResp?.account?.value
        let mailEntries = context.store.entry(Self.mailLogReq).data?.entries ?? []
        let mailRules = context.store.entry(Self.mailRulesReq).data?.rules ?? []
        let dueFollowups = context.store.entry(Self.dueFollowupsReq).data?.followups ?? []

        let fleet = MissionControlLogic.buildFleet(chats: chats, workflowRuns: workflowRuns)
        let queue = MissionControlLogic.buildQueue(
            inboxItems: inboxItems,
            pushRequests: pushRequests,
            knowledgeReviews: knowledgeReviews,
            mailEntries: mailEntries,
            filter: filter,
            mailSubfilter: mailSubfilter,
            search: searchText
        )
        let ids = queue.items.map(\.id)
        let findTexts = queue.items.map { [$0.title, $0.subtitle, $0.kindLabel, $0.scope].joined(separator: " ") }
        let clearPlan = MissionControlLogic.clearPlan(for: queue.items, filter: filter)
        let currentId = MissionControlLogic.nextSelection(ids: ids, current: selectedId, lastIndex: selectedIndex)
        let selectedItem = queue.items.first { $0.id == currentId }
        let chrome = buildChrome(fleetCount: fleet.count, counts: queue.counts)

        VStack(spacing: 0) {
            fleetStrip(fleet: fleet, p: p)
            if !dueFollowups.isEmpty {
                Divider().overlay(p.border)
                dueFollowupsStrip(dueFollowups, p: p)
            }
            Divider().overlay(p.border)
            filterBar(counts: queue.counts, clearPlan: clearPlan, mailAccount: mailAccount, mailRulesCount: mailRules.count, p: p)
            if filter == .mail {
                mailStatusBar(
                    configured: mailAccountResp?.configured ?? false,
                    account: mailAccount,
                    rulesCount: mailRules.count,
                    p: p
                )
            }
            Divider().overlay(p.border)

            HStack(spacing: 0) {
                VStack(spacing: 0) {
                    queueList(items: queue.items, ids: ids, currentId: currentId, mailConfigured: mailAccountResp?.configured ?? false, p: p)
                    shortcutFooter(p: p)
                }
                .frame(minWidth: 420, maxWidth: .infinity)

                if let selectedItem {
                    Divider().overlay(p.border)
                    detailPane(
                        item: selectedItem,
                        inboxItems: inboxItems,
                        mailAccount: mailAccount,
                        mailRules: mailRules,
                        p: p
                    )
                    .id(selectedItem.id)
                    .frame(minWidth: 400, idealWidth: 460, maxWidth: 580)
                }
            }
        }
        .background(p.background)
        .onChange(of: findTexts, initial: true) { _, next in
            context.find.texts = next
        }
        .onChange(of: context.find.current) { _, idx in
            guard let idx, idx < ids.count else { return }
            selectedId = ids[idx]
            selectedIndex = idx
        }
        .onChange(of: ids) { _, newIds in
            let next = MissionControlLogic.nextSelection(ids: newIds, current: selectedId, lastIndex: selectedIndex)
            if next != selectedId { selectedId = next }
            selectedIndex = next.flatMap { newIds.firstIndex(of: $0) } ?? 0
        }
        .onChange(of: chrome, initial: true) { _, next in
            context.chrome = next
        }
        .onChange(of: mailAccountResp?.configured ?? false) { _, configured in
            syncMailObservations(configured: configured)
        }
        .onAppear {
            startObserving(mailConfigured: mailAccountResp?.configured ?? false)
            context.chrome = chrome
            context.onCommand = { handleCommand($0) }
            listHasFocus = true
        }
        .onDisappear {
            stopObserving()
            context.onCommand = nil
            context.find.texts = []
        }
        .onKeyPress(phases: .down) { press in
            handleKey(press, ids: ids, current: selectedItem)
        }
        .sheet(isPresented: $showRulesSheet) {
            MissionMailRulesSheet(
                rules: mailRules,
                allowedFolders: mailAccount?.allowedFolders ?? [],
                defaultFolder: mailAccount?.defaultFolder ?? "Archive",
                onCreate: { rule in await createMailRule(rule) },
                onDelete: { id in await deleteMailRule(id) }
            )
            .environment(\.vesperTheme, theme)
        }
        .alert(
            pendingClearPlan?.confirmationTitle ?? "Clear Mission Control items?",
            isPresented: Binding(
                get: { pendingClearPlan != nil },
                set: { if !$0 { pendingClearPlan = nil } }
            )
        ) {
            Button("Cancel", role: .cancel) { pendingClearPlan = nil }
            Button("Clear All", role: .destructive) {
                if let plan = pendingClearPlan {
                    pendingClearPlan = nil
                    performClearAll(plan)
                }
            }
        } message: {
            Text(pendingClearPlan?.confirmationMessage ?? "")
        }
    }

    // MARK: - Chrome & Lifecycle

    private func buildChrome(fleetCount: Int, counts: MissionControlLogic.QueueCounts) -> NativeChrome {
        let subtitleParts: [String] = [
            fleetCount > 0 ? "\(fleetCount) active in fleet" : "Fleet idle",
            counts.all > 0 ? "\(counts.all) waiting in queue" : "Queue clear",
        ]
        return NativeChrome(
            title: "Mission Control",
            subtitle: subtitleParts.joined(separator: " · "),
            toolbarItems: [
                ShellToolbarItem(id: "mission.refresh", label: "Refresh", icon: "refresh", kind: .button, showsLabel: false),
                ShellToolbarItem(id: "mission.mail-rules", label: "Mail Rules", icon: "mail", kind: .button, showsLabel: true),
            ]
        )
    }

    private func handleCommand(_ command: NativeCommand) {
        switch command {
        case .toolbarAction(itemId: "mission.refresh", _):
            refreshAll()
        case .toolbarAction(itemId: "mission.mail-rules", _):
            showRulesSheet = true
        default:
            break
        }
    }

    private func startObserving(mailConfigured: Bool) {
        context.store.observe(Self.inboxReq)
        context.store.observe(Self.chatsReq)
        context.store.observe(Self.workflowRunsReq)
        context.store.observe(Self.pushesReq)
        context.store.observe(Self.knowledgeReviewsReq)
        context.store.observe(Self.mailAccountReq)
        syncMailObservations(configured: mailConfigured)
        refreshAll(mailConfigured: mailConfigured)
    }

    private func syncMailObservations(configured: Bool) {
        if configured && !observingMail {
            observingMail = true
            context.store.observe(Self.mailLogReq)
            context.store.observe(Self.mailRulesReq)
            context.store.observe(Self.dueFollowupsReq)
            context.store.load(Self.mailLogReq)
            context.store.load(Self.mailRulesReq)
            context.store.load(Self.dueFollowupsReq)
        } else if !configured && observingMail {
            observingMail = false
            context.store.stopObserving(Self.mailLogReq.key)
            context.store.stopObserving(Self.mailRulesReq.key)
            context.store.stopObserving(Self.dueFollowupsReq.key)
        }
    }

    private func stopObserving() {
        context.store.stopObserving(Self.inboxReq.key)
        context.store.stopObserving(Self.chatsReq.key)
        context.store.stopObserving(Self.workflowRunsReq.key)
        context.store.stopObserving(Self.pushesReq.key)
        context.store.stopObserving(Self.knowledgeReviewsReq.key)
        context.store.stopObserving(Self.mailAccountReq.key)
        syncMailObservations(configured: false)
    }

    private func refreshAll(mailConfigured: Bool? = nil) {
        context.store.load(Self.inboxReq)
        context.store.load(Self.chatsReq)
        context.store.load(Self.workflowRunsReq)
        context.store.load(Self.pushesReq)
        context.store.load(Self.knowledgeReviewsReq)
        context.store.load(Self.mailAccountReq)
        let shouldLoadMail = mailConfigured ?? (context.store.entry(Self.mailAccountReq).data?.configured ?? false)
        if shouldLoadMail {
            context.store.load(Self.mailLogReq)
            context.store.load(Self.mailRulesReq)
            context.store.load(Self.dueFollowupsReq)
        }
    }

    @ViewBuilder
    private func dueFollowupsStrip(_ followups: [MailFollowup], p: NativePalette) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "bell.badge.fill")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
            Text("Mail Radar (\(followups.count) due)")
                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                .foregroundStyle(p.text)
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(followups.prefix(6)) { item in
                        HStack(spacing: 6) {
                            TonePill(
                                label: item.kind == "waiting_for" ? "Waiting" : "Snoozed",
                                tone: "human"
                            )
                            Text(item.subject.isEmpty ? "(No subject)" : item.subject)
                                .font(.system(size: theme.pointSize(.small), weight: .medium))
                                .foregroundStyle(p.text)
                                .lineLimit(1)
                            if !item.counterpartyName.isEmpty || !item.counterpartyEmail.isEmpty {
                                Text(item.counterpartyName.isEmpty ? item.counterpartyEmail : item.counterpartyName)
                                    .font(.system(size: theme.pointSize(.micro)))
                                    .foregroundStyle(p.secondaryText)
                                    .lineLimit(1)
                            }
                            Button("Done") {
                                Task {
                                    do {
                                        _ = try await context.store.mutate(
                                            MailClientAPI.updateFollowup(id: item.id, MailUpdateFollowupInput(status: "dismissed")),
                                            invalidating: MailClientAPI.mailInvalidation
                                        )
                                    } catch {
                                        vlog("mission: dismiss mail followup \(item.id) failed: \(error)")
                                        let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                                        context.showToast(ToastItemModel(id: "mission.followup.err.\(item.id)", title: "Couldn\u{2019}t dismiss follow-up", description: msg, tone: .error))
                                    }
                                }
                            }
                            .buttonStyle(.vesper())
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                    }
                }
            }
            Spacer(minLength: 4)
            if followups.count > 1 {
                Button("Clear All") {
                    clearDueFollowups(followups)
                }
                .buttonStyle(.vesper())
            }
            Button("Open Mail Radar") {
                context.navigate("/mail")
            }
            .buttonStyle(.vesper())
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .background(theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.08)))
    }

    // MARK: - Live Fleet Strip

    private func fleetStrip(fleet: [MissionControlLogic.FleetItem], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Circle()
                    .fill(fleet.isEmpty ? p.tertiaryText.opacity(0.5) : theme.swiftUIColor("state-run", fallback: p.accent))
                    .frame(width: 7, height: 7)
                Text(fleet.isEmpty ? "Live Fleet · Idle" : "Live Fleet · \(fleet.count) running across all Spaces")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                Spacer()
                if let errorMessage {
                    Text(errorMessage)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                        .lineLimit(1)
                }
                Button {
                    refreshAll()
                } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(p.secondaryText)
                }
                .buttonStyle(.plain)
                .help("Refresh Mission Control")
            }
            .padding(.horizontal, 18)

            if fleet.isEmpty {
                HStack(spacing: 8) {
                    Image(systemName: "sparkles")
                        .font(.system(size: 12))
                        .foregroundStyle(p.tertiaryText)
                    Text("No active agents or workflow runs right now. Running turns from any Space appear here with live telemetry, Steer, and Stop.")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.tertiaryText)
                    Spacer()
                }
                .padding(.horizontal, 18)
                .padding(.bottom, 2)
            } else {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 10) {
                        ForEach(fleet) { item in
                            fleetCard(item, p: p)
                        }
                    }
                    .padding(.horizontal, 18)
                    .padding(.bottom, 2)
                }
            }
        }
        .padding(.vertical, 10)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface))
    }

    private func fleetCard(_ item: MissionControlLogic.FleetItem, p: NativePalette) -> some View {
        let streamExcerpt: String? = item.chatId.flatMap { chatId in
            let text = context.chatStreams.streams[chatId]?.display.markdown.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            return text.isEmpty ? nil : String(text.suffix(90))
        }
        let isBusy = busyIds.contains(item.id)
        let statusColor = item.needsAttention
            ? theme.swiftUIColor("pill-human-fg", fallback: .orange)
            : theme.swiftUIColor("state-run", fallback: p.accent)

        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                switch item.kind {
                case .chat(let session):
                    let persona = session.speaker ?? session.persona
                    WorkPersonaAvatarView(
                        id: persona?.id ?? session.agent.id,
                        handle: session.agent.handle,
                        name: persona?.name ?? session.agent.name,
                        colorIndex: session.agent.colorIndex,
                        size: 24,
                        state: .thinking,
                        active: true,
                        preferCharacter: true
                    )
                case .workflow:
                    Image(systemName: "point.3.connected.trianglepath.dotted")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(statusColor)
                        .frame(width: 24, height: 24)
                        .background(statusColor.opacity(0.14), in: Circle())
                }

                VStack(alignment: .leading, spacing: 1) {
                    Text(item.title)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    Text(item.subtitle)
                        .font(.system(size: theme.pointSize(.micro) + 1))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                }
                Spacer(minLength: 4)
                TonePill(label: item.statusLabel, tone: item.needsAttention ? "human" : "review")
            }

            if let streamExcerpt {
                Text(streamExcerpt)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)
            }

            HStack(spacing: 6) {
                if let space = item.spaceName {
                    Text(space)
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(p.border.opacity(0.35), in: Capsule())
                }
                Text(APIDate.waited(item.startedAt))
                    .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                if let tok = MissionControlLogic.formatContextTokens(item.contextTokens) {
                    Text("· \(tok)")
                        .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                }
                Spacer()
                if let chatId = item.chatId {
                    Button("Steer") {
                        steerTargetChatId = chatId
                        steerDraft = ""
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.mini)
                    .disabled(isBusy)
                    .popover(isPresented: Binding(
                        get: { steerTargetChatId == chatId },
                        set: { if !$0 { steerTargetChatId = nil } }
                    )) {
                        steerPopover(chatId: chatId, title: item.title, p: p)
                    }
                }
                Button("Stop") {
                    stopFleetItem(item)
                }
                .buttonStyle(.bordered)
                .controlSize(.mini)
                .tint(.red)
                .disabled(isBusy)
            }
        }
        .padding(10)
        .frame(width: 288, alignment: .leading)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(item.needsAttention ? statusColor.opacity(0.6) : p.border))
        .contentShape(RoundedRectangle(cornerRadius: 10))
        .onTapGesture {
            context.navigate(item.href)
        }
        .contextMenu {
            Button("Open") { context.navigate(item.href) }
            Button("Open in New Tab") { context.openInNewTab(item.href) }
            if let win = context.window(), win.canSplitPane {
                Button("Open in Split Right") {
                    win.splitPane(axis: .horizontal, withPath: item.href)
                }
            }
        }
    }

    private func steerPopover(chatId: String, title: String, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Steer “\(title)”")
                .font(.system(size: 12, weight: .semibold))
                .lineLimit(1)
            TextField("Redirect the running turn…", text: $steerDraft)
                .textFieldStyle(.roundedBorder)
                .frame(width: 260)
                .onSubmit { sendSteer(chatId: chatId) }
            HStack {
                Spacer()
                Button("Cancel") { steerTargetChatId = nil }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                Button(steeringBusy ? "Sending…" : "Send steer") { sendSteer(chatId: chatId) }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .disabled(steeringBusy || steerDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(12)
    }

    // MARK: - Filter Bar & Mail Butler Status Strip

    private func filterBar(
        counts: MissionControlLogic.QueueCounts,
        clearPlan: MissionControlLogic.ClearPlan,
        mailAccount: API.MailAccount?,
        mailRulesCount: Int,
        p: NativePalette
    ) -> some View {
        HStack(spacing: 10) {
            HStack(spacing: 4) {
                ForEach(MissionControlLogic.QueueFilter.allCases) { tab in
                    let active = filter == tab
                    let count = counts.count(for: tab)
                    Button {
                        filter = tab
                        selectedId = nil
                        selectedIndex = 0
                    } label: {
                        HStack(spacing: 5) {
                            Text(tab.label)
                                .font(.system(size: theme.pointSize(.small), weight: active ? .semibold : .medium))
                            if count > 0 {
                                Text("\(count)")
                                    .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                                    .padding(.horizontal, 5)
                                    .padding(.vertical, 1)
                                    .background(active ? p.accent.opacity(0.18) : p.border.opacity(0.45), in: Capsule())
                            }
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .foregroundStyle(active ? p.text : p.secondaryText)
                        .background(active ? p.selected : .clear, in: RoundedRectangle(cornerRadius: 7))
                    }
                    .buttonStyle(.plain)
                }
            }

            Spacer()

            if !clearPlan.isEmpty {
                Button(clearingAll ? "Clearing…" : "Clear All") {
                    requestClearAll(clearPlan)
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(clearingAll)
                .help(clearPlan.confirmationMessage)
            }

            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
                TextField("Filter queue…", text: $searchText)
                    .textFieldStyle(.plain)
                    .font(.system(size: theme.pointSize(.small)))
                    .frame(width: 180)
                if !searchText.isEmpty {
                    Button {
                        searchText = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(p.tertiaryText)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 8)
    }

    private func mailStatusBar(
        configured: Bool,
        account: API.MailAccount?,
        rulesCount: Int,
        p: NativePalette
    ) -> some View {
        HStack(spacing: 10) {
            if configured, let account {
                TonePill(
                    label: !account.enabled ? "Paused" : account.dryRun ? "Dry-Run" : "Active",
                    tone: !account.enabled ? "neutral" : account.dryRun ? "review" : "done"
                )
                Text(account.email)
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.text)
                Text("· \(account.contactsCount) contacts · \(rulesCount) rules")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.tertiaryText)
                if !account.lastError.isEmpty {
                    Text("· \(account.lastError)")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                        .lineLimit(1)
                }
            } else {
                Text("Mail Butler is not configured yet.")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            }

            Spacer()

            HStack(spacing: 4) {
                ForEach(MissionControlLogic.MailSubfilter.allCases) { sub in
                    let active = mailSubfilter == sub
                    Button(sub.label) {
                        mailSubfilter = sub
                    }
                    .buttonStyle(.plain)
                    .font(.system(size: theme.pointSize(.micro) + 1, weight: active ? .semibold : .regular))
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .foregroundStyle(active ? p.text : p.secondaryText)
                    .background(active ? p.selected : .clear, in: RoundedRectangle(cornerRadius: 5))
                }
            }

            if configured {
                Button(syncingContacts ? "Syncing…" : "Sync Contacts") {
                    syncMailContacts()
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(syncingContacts)

                Button("Rules (\(rulesCount))") {
                    showRulesSheet = true
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }

            Button("Mail Settings…") {
                context.window()?.app.aux.openSettings(destination: .pane(pane: .mail))
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 7)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface))
    }

    // MARK: - Queue List

    @ViewBuilder
    private func queueList(
        items: [MissionControlLogic.QueueItem],
        ids: [String],
        currentId: String?,
        mailConfigured: Bool,
        p: NativePalette
    ) -> some View {
        if items.isEmpty {
            VStack(spacing: 12) {
                Image(systemName: filter == .mail ? "envelope.badge.shield.half.filled" : "checkmark.circle")
                    .font(.system(size: 28))
                    .foregroundStyle(filter == .mail ? p.secondaryText : theme.swiftUIColor("state-done", fallback: .green))
                Text(emptyHeadline(mailConfigured: mailConfigured))
                    .vesperText(.heading, theme)
                Text(emptySubtitle(mailConfigured: mailConfigured))
                    .vesperText(.body, theme)
                    .foregroundStyle(p.secondaryText)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 360)
                if filter == .mail && !mailConfigured {
                    Button("Configure Mail Butler in Settings…") {
                        context.window()?.app.aux.openSettings(destination: .pane(pane: .mail))
                    }
                    .buttonStyle(.borderedProminent)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .padding(32)
        } else {
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(items) { item in
                            queueRow(item, ids: ids, isCurrent: item.id == currentId, p: p)
                                .id(item.id)
                        }
                    }
                }
                .focusable()
                .focused($listHasFocus)
                .focusEffectDisabled()
                .onChange(of: currentId) { _, id in
                    if let id { withAnimation(.easeOut(duration: 0.14)) { proxy.scrollTo(id) } }
                }
            }
        }
    }

    private func emptyHeadline(mailConfigured: Bool) -> String {
        switch filter {
        case .all: "All systems clear"
        case .inbox: "No open Inbox items"
        case .pushes: "No pending PR pushes"
        case .knowledge: "No pending Knowledge reviews"
        case .mail: mailConfigured ? "No matching Mail Butler events" : "Set up Mail Butler"
        }
    }

    private func emptySubtitle(mailConfigured: Bool) -> String {
        switch filter {
        case .all:
            return "No approvals, PR push requests, Knowledge reviews, or Mail Butler filings are waiting on you."
        case .inbox:
            return "Approvals, blocked runs, mockups, and PR feedback items appear here."
        case .pushes:
            return "When a coding agent requests a branch push and PR, review its diff and approve it here with a single keystroke."
        case .knowledge:
            return "Pending persona Knowledge edits and suggestions appear here for one-keystroke review."
        case .mail:
            return mailConfigured
                ? "Try switching sub-filters or check back after the next Mail Butler triage sweep."
                : "Connect your iCloud IMAP & CardDAV credentials in Settings → Mail Butler to triage newsletters and receipts automatically with full undo."
        }
    }

    private func queueRow(
        _ item: MissionControlLogic.QueueItem,
        ids: [String],
        isCurrent: Bool,
        p: NativePalette
    ) -> some View {
        let isBusy = busyIds.contains(item.id)
        return HStack(spacing: 12) {
            queueRowIcon(item, p: p)
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 7) {
                    TonePill(label: item.kindLabel, tone: item.tone)
                    if !item.scope.isEmpty {
                        Text(item.scope)
                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(1)
                    }
                    Text(item.title)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                }
                if !item.subtitle.isEmpty {
                    Text(item.subtitle)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            if isBusy {
                ProgressView().controlSize(.small)
            } else {
                Text(APIDate.waited(item.createdAt))
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.tertiaryText)
            }
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 10)
        .frame(minHeight: 58)
        .background(isCurrent ? p.selected : .clear)
        .overlay(alignment: .leading) { if isCurrent { Rectangle().fill(p.accent).frame(width: 2) } }
        .overlay(alignment: .bottom) { Rectangle().fill(theme.swiftUIColor("border-subtle", fallback: p.rowBorder)).frame(height: 1) }
        .contentShape(Rectangle())
        .onTapGesture(count: 2) { openItem(item) }
        .onTapGesture {
            selectedId = item.id
            selectedIndex = ids.firstIndex(of: item.id) ?? 0
            listHasFocus = true
        }
    }

    @ViewBuilder
    private func queueRowIcon(_ item: MissionControlLogic.QueueItem, p: NativePalette) -> some View {
        switch item.payload {
        case .inbox(let inboxItem):
            if let agent = inboxItem.agent {
                WorkPersonaAvatarView(agent: agent, size: 24)
            } else {
                iconBadge("tray", p: p)
            }
        case .pushRequest(let req):
            if let persona = req.persona {
                WorkPersonaAvatarView(id: persona.id, handle: nil, name: persona.name, size: 24)
            } else {
                iconBadge("arrow.up.circle", p: p)
            }
        case .knowledgeReview:
            iconBadge("doc.text.magnifyingglass", p: p)
        case .mailTriage(let entry):
            iconBadge(entry.action == .move ? "tray.and.arrow.down" : "envelope.open", p: p)
        }
    }

    private func iconBadge(_ symbol: String, p: NativePalette) -> some View {
        Image(systemName: symbol)
            .font(.system(size: 12, weight: .medium))
            .foregroundStyle(p.secondaryText)
            .frame(width: 24, height: 24)
            .background(theme.swiftUIColor("track", fallback: Color.secondary.opacity(0.15)), in: RoundedRectangle(cornerRadius: 6))
    }

    // MARK: - Detail Panes

    @ViewBuilder
    private func detailPane(
        item: MissionControlLogic.QueueItem,
        inboxItems: [API.InboxItem],
        mailAccount: API.MailAccount?,
        mailRules: [API.MailRule],
        p: NativePalette
    ) -> some View {
        switch item.payload {
        case .inbox(let inboxItem):
            InboxDetailPane(
                item: inboxItem,
                model: inboxModel,
                actions: InboxActions(
                    markDone: { ids in markInboxDone(ids) },
                    sent: { inboxModel.sent.insert($0) },
                    leave: { listHasFocus = true },
                    register: { inboxModel.pane = $0 }
                )
            )
        case .pushRequest(let req):
            pushRequestDetail(req, queueId: item.id, p: p)
        case .knowledgeReview(let rev):
            knowledgeReviewDetail(rev, queueId: item.id, p: p)
        case .mailTriage(let entry):
            mailTriageDetail(entry, queueId: item.id, account: mailAccount, rules: mailRules, p: p)
        }
    }

    private func pushRequestDetail(_ req: MissionPushRequest, queueId: String, p: NativePalette) -> some View {
        let isBusy = busyIds.contains(queueId)
        let repoName = ChatCodeReviewLogic.repoName(req.repository)
        return ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                HStack {
                    Text("PR PUSH · \(repoName.uppercased())")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .tracking(0.6)
                        .foregroundStyle(p.tertiaryText)
                    Spacer()
                    Button("Open chat \u{2197}") {
                        context.navigate("/chat/\(req.chatId)")
                    }
                    .buttonStyle(.link)
                    .font(.system(size: theme.pointSize(.small)))
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text(req.title.isEmpty ? req.branch : req.title)
                        .vesperText(.heading, theme)
                    HStack(spacing: 8) {
                        Text(req.branch)
                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                            .foregroundStyle(p.accent)
                        if let base = req.baseBranch, !base.isEmpty {
                            Text("→ \(base)")
                                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                .foregroundStyle(p.tertiaryText)
                        }
                        if req.draft {
                            TonePill(label: "Draft", tone: "neutral")
                        }
                    }
                }

                if !req.body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    Text(req.body)
                        .vesperText(.body, theme)
                        .foregroundStyle(p.secondaryText)
                        .textSelection(.enabled)
                        .padding(12)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                }

                if !req.commits.isEmpty {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Commits (\(req.commits.count))")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(p.secondaryText)
                        VStack(alignment: .leading, spacing: 4) {
                            ForEach(req.commits.prefix(8), id: \.sha) { commit in
                                HStack(spacing: 8) {
                                    Text(String(commit.sha.prefix(7)))
                                        .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                                        .foregroundStyle(p.tertiaryText)
                                    Text(commit.subject)
                                        .font(.system(size: theme.pointSize(.small)))
                                        .foregroundStyle(p.text)
                                        .lineLimit(1)
                                }
                            }
                        }
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                    }
                }

                if !req.files.isEmpty {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Changed files (\(req.files.count))")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(p.secondaryText)
                        VStack(alignment: .leading, spacing: 6) {
                            ForEach(req.files.prefix(12), id: \.path) { file in
                                VStack(alignment: .leading, spacing: 4) {
                                    HStack(spacing: 8) {
                                        Text(file.path)
                                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                            .foregroundStyle(p.text)
                                            .lineLimit(1)
                                        Spacer()
                                        if file.additions > 0 {
                                            Text("+\(file.additions)")
                                                .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                                                .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                                        }
                                        if file.deletions > 0 {
                                            Text("-\(file.deletions)")
                                                .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                                                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                                        }
                                    }
                                    if let patch = file.patch, !patch.isEmpty {
                                        let previewLines = patch.split(separator: "\n", omittingEmptySubsequences: false).prefix(10)
                                        VStack(alignment: .leading, spacing: 1) {
                                            ForEach(Array(previewLines.enumerated()), id: \.offset) { _, line in
                                                let s = String(line)
                                                Text(s)
                                                    .font(.system(size: 11, design: .monospaced))
                                                    .foregroundStyle(
                                                        s.hasPrefix("+") ? theme.swiftUIColor("state-done", fallback: .green)
                                                            : s.hasPrefix("-") ? theme.swiftUIColor("pill-blocked-fg", fallback: .red)
                                                            : p.tertiaryText
                                                    )
                                                    .lineLimit(1)
                                            }
                                        }
                                        .padding(6)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                        .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 6))
                                    }
                                }
                                .padding(8)
                                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                            }
                        }
                    }
                }

                if let report = req.gateReport {
                    ChatPRGatesReceiptView(report: report, live: req.state == .staging, pushState: req.state)
                }

                if req.state == .pending {
                    let gatesFailed = req.gateReport?.status == .failed && req.gateReport?.requireOverride == true
                    let blocksAlways = req.gateReport?.status == .failed || req.gateReport?.configModified == true
                    let canFixGates = PRGateConfigDisplay.canRemediateGates(req.gateReport)

                    HStack(spacing: 8) {
                        Button {
                            decidePushRequest(req, decision: .deny, queueId: queueId)
                        } label: {
                            HStack(spacing: 5) { Text("Deny"); KeyCap(key: "D") }
                        }
                        .buttonStyle(.vesper(.approveOutline))
                        .disabled(isBusy)

                        Spacer()

                        if canFixGates {
                            Button("Fix failed gates") {
                                remediatePushRequestGates(req, queueId: queueId)
                            }
                            .buttonStyle(.vesper(.primary))
                            .disabled(isBusy)
                        }

                        if !blocksAlways {
                            Button("Always allow repo") {
                                decidePushRequest(req, decision: .always, queueId: queueId)
                            }
                            .buttonStyle(.bordered)
                            .disabled(isBusy)
                        }

                        Button {
                            decidePushRequest(req, decision: .push, queueId: queueId, overrideGates: gatesFailed ? true : nil)
                        } label: {
                            HStack(spacing: 5) {
                                Text(gatesFailed ? "Override gates & Push" : "Approve & Push")
                                if !gatesFailed {
                                    KeyCap(key: "A")
                                }
                            }
                        }
                        .buttonStyle(.vesper(gatesFailed ? .danger : .approve))
                        .disabled(isBusy)
                    }
                } else {
                    Text(req.state == .staging ? "Waiting for the agent turn to finish staging this branch…" : "Pushing to GitHub…")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.tertiaryText)
                }
            }
            .padding(22)
        }
        .background(theme.swiftUIColor("bg-panel", fallback: p.background))
    }

    private func knowledgeReviewDetail(_ rev: PendingKnowledgeReview, queueId: String, p: NativePalette) -> some View {
        let isBusy = busyIds.contains(queueId)
        let pendingIndices = rev.pendingChangeIndices
        return ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                HStack {
                    Text("KNOWLEDGE REVIEW · \(rev.pagePath.uppercased())")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .tracking(0.6)
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                    Spacer()
                    Button("Open page \u{2197}") {
                        context.navigate("/knowledge/\(rev.pageId)")
                    }
                    .buttonStyle(.link)
                    .font(.system(size: theme.pointSize(.small)))
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text(rev.pageTitle.isEmpty ? rev.pagePath : rev.pageTitle)
                        .vesperText(.heading, theme)
                    if !rev.note.isEmpty {
                        Text(rev.note)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                    }
                }

                VStack(alignment: .leading, spacing: 10) {
                    ForEach(Array(rev.changes.enumerated()), id: \.offset) { offset, change in
                        let idx = change.index ?? offset
                        let isPending = (change.state ?? "pending").lowercased() == "pending"
                        VStack(alignment: .leading, spacing: 8) {
                            HStack {
                                TonePill(label: change.kind ?? "edit", tone: isPending ? "human" : "done")
                                if let why = change.why, !why.isEmpty {
                                    Text(why)
                                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                                        .foregroundStyle(p.secondaryText)
                                }
                                Spacer()
                                if isPending {
                                    Button("Reject") {
                                        resolveKnowledgeReview(rev, decisions: [KnowledgeReviewDecision(index: idx, accept: false)], queueId: queueId)
                                    }
                                    .buttonStyle(.bordered)
                                    .controlSize(.mini)
                                    .disabled(isBusy)

                                    Button("Accept") {
                                        resolveKnowledgeReview(rev, decisions: [KnowledgeReviewDecision(index: idx, accept: true)], queueId: queueId)
                                    }
                                    .buttonStyle(.borderedProminent)
                                    .controlSize(.mini)
                                    .disabled(isBusy)
                                }
                            }
                            if let before = change.before, !before.isEmpty {
                                Text("− \(before)")
                                    .font(.system(size: 11.5, design: .monospaced))
                                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                                    .textSelection(.enabled)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .padding(8)
                                    .background(Color.red.opacity(0.07), in: RoundedRectangle(cornerRadius: 6))
                            }
                            if let after = change.after, !after.isEmpty {
                                Text("+ \(after)")
                                    .font(.system(size: 11.5, design: .monospaced))
                                    .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                                    .textSelection(.enabled)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .padding(8)
                                    .background(Color.green.opacity(0.07), in: RoundedRectangle(cornerRadius: 6))
                            }
                        }
                        .padding(12)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
                        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
                    }
                }

                if !pendingIndices.isEmpty {
                    HStack(spacing: 8) {
                        Button {
                            resolveKnowledgeReview(
                                rev,
                                decisions: pendingIndices.map { KnowledgeReviewDecision(index: $0, accept: false) },
                                queueId: queueId
                            )
                        } label: {
                            HStack(spacing: 5) { Text("Reject all"); KeyCap(key: "D") }
                        }
                        .buttonStyle(.vesper(.approveOutline))
                        .disabled(isBusy)

                        Spacer()

                        Button {
                            resolveKnowledgeReview(
                                rev,
                                decisions: pendingIndices.map { KnowledgeReviewDecision(index: $0, accept: true) },
                                queueId: queueId
                            )
                        } label: {
                            HStack(spacing: 5) { Text("Accept all"); KeyCap(key: "A") }
                        }
                        .buttonStyle(.vesper(.approve))
                        .disabled(isBusy)
                    }
                } else if rev.state == "suggested" {
                    HStack(spacing: 8) {
                        Button {
                            decideWikiSuggestion(rev, accept: false, queueId: queueId)
                        } label: {
                            HStack(spacing: 5) { Text("Reject suggestion"); KeyCap(key: "D") }
                        }
                        .buttonStyle(.vesper(.approveOutline))
                        .disabled(isBusy)

                        Spacer()

                        Button {
                            decideWikiSuggestion(rev, accept: true, queueId: queueId)
                        } label: {
                            HStack(spacing: 5) { Text("Accept suggestion"); KeyCap(key: "A") }
                        }
                        .buttonStyle(.vesper(.approve))
                        .disabled(isBusy)
                    }
                }
            }
            .padding(22)
        }
        .background(theme.swiftUIColor("bg-panel", fallback: p.background))
    }

    private func mailTriageDetail(
        _ entry: API.MailTriageLogEntry,
        queueId: String,
        account: API.MailAccount?,
        rules: [API.MailRule],
        p: NativePalette
    ) -> some View {
        let isBusy = busyIds.contains(queueId)
        let isUndone = entry.undoneAt?.value != nil
        let canUndo = entry.action == .move && !entry.dryRun && !isUndone
        let targetFolder = !entry.targetFolder.isEmpty ? entry.targetFolder : (account?.defaultFolder ?? "Archive")
        let domain = MissionControlLogic.senderDomain(from: entry.fromEmail)

        return ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                HStack(spacing: 8) {
                    Text("MAIL BUTLER · \(entry.tier.rawValue.uppercased())")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .tracking(0.6)
                        .foregroundStyle(p.tertiaryText)
                    Spacer()
                    Button("Manage Rules") { showRulesSheet = true }
                        .buttonStyle(.link)
                        .font(.system(size: theme.pointSize(.small)))
                }

                VStack(alignment: .leading, spacing: 6) {
                    Text(entry.subject.isEmpty ? "(No subject)" : entry.subject)
                        .vesperText(.heading, theme)
                    HStack(spacing: 6) {
                        Text(entry.fromName.isEmpty ? entry.fromEmail : "\(entry.fromName) <\(entry.fromEmail)>")
                            .font(.system(size: theme.pointSize(.body), weight: .medium))
                            .foregroundStyle(p.secondaryText)
                            .textSelection(.enabled)
                    }
                    HStack(spacing: 8) {
                        TonePill(
                            label: isUndone ? "Undone" : entry.dryRun ? "Dry-Run" : entry.action == .move ? "\(entry.sourceFolder) → \(entry.targetFolder)" : "Kept in \(entry.sourceFolder)",
                            tone: isUndone ? "neutral" : entry.action == .move ? "human" : "done"
                        )
                        Text(APIDate.waited(entry.createdAt))
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.tertiaryText)
                    }
                }

                VStack(alignment: .leading, spacing: 6) {
                    Text("Butler reasoning")
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(p.secondaryText)
                    Text(entry.reason.isEmpty ? "Matched \(entry.tier.rawValue) triage policy." : entry.reason)
                        .vesperText(.reading, theme)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(14)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
                        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
                }

                VStack(alignment: .leading, spacing: 8) {
                    Text("Actions & deterministic rules")
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(p.secondaryText)

                    if canUndo {
                        HStack(spacing: 8) {
                            Button {
                                undoMailEntry(entry, pinSender: false, queueId: queueId)
                            } label: {
                                HStack(spacing: 5) { Text("Undo Move"); KeyCap(key: "U") }
                            }
                            .buttonStyle(.vesper(.approve))
                            .disabled(isBusy)

                            Button("Undo & Pin Sender to Inbox") {
                                undoMailEntry(entry, pinSender: true, queueId: queueId)
                            }
                            .buttonStyle(.bordered)
                            .disabled(isBusy)
                        }
                    } else if isUndone {
                        Text("Already moved back to \(entry.sourceFolder).")
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.tertiaryText)
                    } else if entry.dryRun {
                        Text("Dry-run preview only — no message was moved in IMAP.")
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.tertiaryText)
                    }

                    HStack(spacing: 8) {
                        if let keepRule = MissionControlLogic.keepSenderRule(for: entry) {
                            Button("Always Keep Sender") {
                                Task { await createMailRule(keepRule) }
                            }
                            .buttonStyle(.bordered)
                            .disabled(isBusy)
                        }
                        if let domain, let moveRule = MissionControlLogic.moveDomainRule(for: entry, targetFolder: targetFolder) {
                            Button("Always File @\(domain) → \(targetFolder)") {
                                Task { await createMailRule(moveRule) }
                            }
                            .buttonStyle(.bordered)
                            .disabled(isBusy)
                        }
                    }
                }

                if !rules.isEmpty {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Active Mail Rules (\(rules.count))")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(p.secondaryText)
                        VStack(spacing: 4) {
                            ForEach(rules.prefix(6), id: \.id) { rule in
                                HStack(spacing: 8) {
                                    TonePill(label: rule.action == .keep ? "Keep" : "→ \(rule.targetFolder)", tone: rule.action == .keep ? "done" : "review")
                                    Text("\(rule.matchField.rawValue): \(rule.matchValue)")
                                        .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                        .foregroundStyle(p.text)
                                        .lineLimit(1)
                                    Spacer()
                                    Button {
                                        Task { await deleteMailRule(rule.id) }
                                    } label: {
                                        Image(systemName: "trash")
                                            .font(.system(size: 11))
                                            .foregroundStyle(p.tertiaryText)
                                    }
                                    .buttonStyle(.plain)
                                    .help("Delete rule")
                                }
                                .padding(.horizontal, 10)
                                .padding(.vertical, 6)
                                .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                                .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))
                            }
                        }
                    }
                }
            }
            .padding(22)
        }
        .background(theme.swiftUIColor("bg-panel", fallback: p.background))
    }

    // MARK: - Footer & Keyboard Deck

    private func shortcutFooter(p: NativePalette) -> some View {
        HStack(spacing: 14) {
            hint(["J", "K"], "move")
            hint(["A"], "approve / accept")
            hint(["D"], "deny / reject")
            hint(["U"], "undo mail")
            hint(["E"], "done")
            hint(["↵"], "open")
            Spacer()
        }
        .font(.system(size: theme.pointSize(.small)))
        .foregroundStyle(p.tertiaryText)
        .padding(.horizontal, 18)
        .padding(.vertical, 8)
        .overlay(alignment: .top) { Rectangle().fill(p.border).frame(height: 1) }
        .accessibilityHidden(true)
    }

    private func hint(_ keys: [String], _ label: String) -> some View {
        HStack(spacing: 3) {
            ForEach(keys, id: \.self) { KeyCap(key: $0) }
            Text(label)
        }
    }

    private func handleKey(_ press: KeyPress, ids: [String], current: MissionControlLogic.QueueItem?) -> KeyPress.Result {
        guard listHasFocus, press.modifiers.isDisjoint(with: [.command, .control, .option]) else { return .ignored }
        if press.key == .return, let current {
            openItem(current)
            return .handled
        }
        switch press.characters.lowercased() {
        case "j":
            if let next = MissionControlLogic.stepSelection(ids: ids, current: current?.id, delta: 1) {
                selectedId = next
                selectedIndex = ids.firstIndex(of: next) ?? 0
            }
            return .handled
        case "k":
            if let next = MissionControlLogic.stepSelection(ids: ids, current: current?.id, delta: -1) {
                selectedId = next
                selectedIndex = ids.firstIndex(of: next) ?? 0
            }
            return .handled
        case "a":
            guard let current else { return .ignored }
            return triggerApprove(current)
        case "d":
            guard let current else { return .ignored }
            return triggerDeny(current)
        case "u":
            guard let current, case .mailTriage(let entry) = current.payload, current.canUndo else { return .ignored }
            undoMailEntry(entry, pinSender: false, queueId: current.id)
            return .handled
        case "e":
            guard let current, case .inbox(let inboxItem) = current.payload, InboxLogic.isOpen(inboxItem) else { return .ignored }
            markInboxDone([inboxItem.id])
            return .handled
        case "1": filter = .all; return .handled
        case "2": filter = .inbox; return .handled
        case "3": filter = .pushes; return .handled
        case "4": filter = .knowledge; return .handled
        case "5": filter = .mail; return .handled
        default:
            return .ignored
        }
    }

    private func triggerApprove(_ item: MissionControlLogic.QueueItem) -> KeyPress.Result {
        switch item.payload {
        case .inbox:
            guard let approve = inboxModel.pane.approve else { return .ignored }
            approve()
            return .handled
        case .pushRequest(let req):
            guard req.state == .pending else { return .ignored }
            if req.gateReport?.status == .failed && req.gateReport?.requireOverride == true {
                return .ignored
            }
            decidePushRequest(req, decision: .push, queueId: item.id)
            return .handled
        case .knowledgeReview(let rev):
            let indices = rev.pendingChangeIndices
            if !indices.isEmpty {
                resolveKnowledgeReview(rev, decisions: indices.map { KnowledgeReviewDecision(index: $0, accept: true) }, queueId: item.id)
                return .handled
            }
            if rev.state == "suggested" {
                decideWikiSuggestion(rev, accept: true, queueId: item.id)
                return .handled
            }
            return .ignored
        case .mailTriage:
            return .ignored
        }
    }

    private func triggerDeny(_ item: MissionControlLogic.QueueItem) -> KeyPress.Result {
        switch item.payload {
        case .inbox:
            guard let deny = inboxModel.pane.deny else { return .ignored }
            deny()
            return .handled
        case .pushRequest(let req):
            guard req.state == .pending else { return .ignored }
            decidePushRequest(req, decision: .deny, queueId: item.id)
            return .handled
        case .knowledgeReview(let rev):
            let indices = rev.pendingChangeIndices
            if !indices.isEmpty {
                resolveKnowledgeReview(rev, decisions: indices.map { KnowledgeReviewDecision(index: $0, accept: false) }, queueId: item.id)
                return .handled
            }
            if rev.state == "suggested" {
                decideWikiSuggestion(rev, accept: false, queueId: item.id)
                return .handled
            }
            return .ignored
        case .mailTriage:
            return .ignored
        }
    }

    private func openItem(_ item: MissionControlLogic.QueueItem) {
        guard let href = item.openHref else { return }
        if InboxLogic.isExternalHref(href) {
            context.openExternal(href)
        } else {
            context.navigate(href)
        }
    }

    // MARK: - Mutations

    private func stopFleetItem(_ item: MissionControlLogic.FleetItem) {
        guard !busyIds.contains(item.id) else { return }
        busyIds.insert(item.id)
        errorMessage = nil
        Task {
            defer { busyIds.remove(item.id) }
            do {
                switch item.kind {
                case .chat(let chat):
                    try await context.store.mutate(
                        API.cancelChatTurn(id: chat.id),
                        invalidating: QueryInvalidation(resources: ["chats", "mission"])
                    )
                case .workflow(let run):
                    try await context.store.mutate(
                        API.stopWorkflowRun(id: run.id),
                        invalidating: QueryInvalidation(resources: ["workflow-runs", "workflows"])
                    )
                }
                context.showToast(ToastItemModel(id: "mission.stop.\(item.id)", title: "Stopped \(item.title)"))
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func sendSteer(chatId: String) {
        let trimmed = steerDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !steeringBusy else { return }
        steeringBusy = true
        Task {
            defer { steeringBusy = false }
            do {
                try await context.store.mutate(
                    API.steerChat(id: chatId, body: API.ChatSteerCreate(body: trimmed)),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                steerTargetChatId = nil
                steerDraft = ""
                context.showToast(ToastItemModel(id: "mission.steer.\(chatId)", title: "Steer delivered"))
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func decidePushRequest(
        _ req: MissionPushRequest,
        decision: API.PushRequestDecision.Decision,
        queueId: String,
        overrideGates: Bool? = nil
    ) {
        guard !busyIds.contains(queueId) else { return }
        busyIds.insert(queueId)
        errorMessage = nil
        Task {
            defer { busyIds.remove(queueId) }
            do {
                let res = try await context.store.mutate(
                    API.decidePushRequest(
                        id: req.id,
                        body: API.PushRequestDecision(decision: decision, overrideGates: overrideGates)
                    ),
                    invalidating: QueryInvalidation(resources: ["mission", "push-requests", "chats", "spaces"])
                )
                let label = decision == .deny ? "Push declined" : (res.prUrl != nil ? "PR opened" : "Branch pushed")
                context.showToast(ToastItemModel(id: "mission.push.\(req.id)", title: label, tone: .success))
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func remediatePushRequestGates(_ req: MissionPushRequest, queueId: String) {
        guard !busyIds.contains(queueId) else { return }
        busyIds.insert(queueId)
        errorMessage = nil
        Task {
            defer { busyIds.remove(queueId) }
            do {
                _ = try await context.store.mutate(
                    API.remediatePushRequestGates(id: req.id),
                    invalidating: QueryInvalidation(resources: ["mission", "push-requests", "chats", "spaces"])
                )
                context.showToast(ToastItemModel(id: "mission.push.fix.\(req.id)", title: "Sent failed gates to chat", tone: .success))
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func resolveKnowledgeReview(
        _ rev: PendingKnowledgeReview,
        decisions: [KnowledgeReviewDecision],
        queueId: String
    ) {
        guard !decisions.isEmpty, !busyIds.contains(queueId) else { return }
        busyIds.insert(queueId)
        errorMessage = nil
        Task {
            defer { busyIds.remove(queueId) }
            do {
                try await context.store.mutate(
                    KnowledgeAPI.resolveReview(id: rev.pageId, versionId: rev.id, decisions: decisions),
                    invalidating: QueryInvalidation(resources: ["knowledge", "wiki"])
                )
                let accepted = decisions.allSatisfy(\.accept)
                context.showToast(ToastItemModel(
                    id: "mission.knowledge.\(rev.id)",
                    title: accepted ? "Knowledge edit accepted" : "Knowledge edit rejected",
                    tone: .success
                ))
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func decideWikiSuggestion(_ rev: PendingKnowledgeReview, accept: Bool, queueId: String) {
        guard !busyIds.contains(queueId) else { return }
        busyIds.insert(queueId)
        errorMessage = nil
        Task {
            defer { busyIds.remove(queueId) }
            do {
                try await context.store.mutate(
                    API.decideWikiSuggestion(versionId: rev.id, decision: accept ? .accept : .reject),
                    invalidating: QueryInvalidation(resources: ["knowledge", "wiki"])
                )
                context.showToast(ToastItemModel(
                    id: "mission.knowledge.suggest.\(rev.id)",
                    title: accept ? "Knowledge suggestion accepted" : "Knowledge suggestion rejected",
                    tone: .success
                ))
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func undoMailEntry(_ entry: API.MailTriageLogEntry, pinSender: Bool, queueId: String) {
        guard !busyIds.contains(queueId) else { return }
        busyIds.insert(queueId)
        errorMessage = nil
        Task {
            defer { busyIds.remove(queueId) }
            do {
                try await context.store.mutate(
                    API.undoMailTriageLog(id: entry.id, body: API.UndoMailTriageRequest(pinSender: pinSender)),
                    invalidating: QueryInvalidation(resources: ["mail"])
                )
                context.showToast(ToastItemModel(
                    id: "mission.mail.undo.\(entry.id)",
                    title: pinSender ? "Restored to Inbox & pinned sender" : "Restored message to Inbox",
                    tone: .success
                ))
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func syncMailContacts() {
        guard !syncingContacts else { return }
        syncingContacts = true
        Task {
            defer { syncingContacts = false }
            do {
                let res = try await context.store.mutate(
                    API.syncMailContacts(),
                    invalidating: QueryInvalidation(resources: ["mail"])
                )
                context.showToast(ToastItemModel(
                    id: "mission.mail.contacts",
                    title: "Synced \(res.contactsCount) CardDAV contacts",
                    tone: .success
                ))
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func createMailRule(_ rule: API.NewMailRule) async {
        do {
            try await context.store.mutate(
                API.createMailRule(body: rule),
                invalidating: QueryInvalidation(resources: ["mail"])
            )
            context.showToast(ToastItemModel(
                id: "mission.mail.rule.add.\(rule.matchValue)",
                title: "Saved rule for \(rule.matchValue)",
                tone: .success
            ))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func deleteMailRule(_ id: String) async {
        do {
            try await context.store.mutate(
                API.deleteMailRule(id: id),
                invalidating: QueryInvalidation(resources: ["mail"])
            )
            context.showToast(ToastItemModel(id: "mission.mail.rule.del.\(id)", title: "Deleted mail rule"))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func markInboxDone(_ ids: [String]) {
        guard !ids.isEmpty else { return }
        Task {
            do {
                if ids.count == 1, let only = ids.first {
                    try await context.store.mutate(
                        API.readInboxItem(body: .init(id: only)),
                        invalidating: QueryInvalidation(resources: ["inbox", "bootstrap", "home"])
                    )
                } else {
                    _ = try await context.store.mutate(
                        API.readAllInboxItems(body: .init(ids: ids)),
                        invalidating: QueryInvalidation(resources: ["inbox", "bootstrap", "home"])
                    )
                }
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func requestClearAll(_ plan: MissionControlLogic.ClearPlan) {
        guard !plan.isEmpty, !clearingAll else { return }
        if plan.requiresConfirmation {
            pendingClearPlan = plan
        } else {
            performClearAll(plan)
        }
    }

    private func performClearAll(_ plan: MissionControlLogic.ClearPlan) {
        guard !plan.isEmpty, !clearingAll else { return }
        clearingAll = true
        errorMessage = nil
        Task {
            defer { clearingAll = false }
            do {
                let res = try await context.store.mutate(
                    MissionAPI.clear(plan.clearRequest),
                    invalidating: QueryInvalidation(resources: [
                        "inbox", "bootstrap", "mission", "push-requests", "knowledge", "wiki", "mail", "home",
                    ])
                )
                let count = res.clearedTotal
                let label = count == 1 ? "Cleared 1 item" : "Cleared \(count) items"
                let canUndo = (!res.inboxClearedIds.isEmpty || !res.mailTriageClearedIds.isEmpty)
                    && res.pushRequestsDeclined == 0
                    && res.knowledgeReviewsDismissed == 0
                if canUndo {
                    context.showToast(ToastItemModel(
                        id: "mission.clear.\(count).\(plan.scope.rawValue)",
                        title: label,
                        actionLabel: "Undo"
                    )) { event in
                        if event == .action {
                            undoMissionClear(inboxIds: res.inboxClearedIds, mailIds: res.mailTriageClearedIds)
                        }
                    }
                } else {
                    context.showToast(ToastItemModel(
                        id: "mission.clear.\(count).\(plan.scope.rawValue)",
                        title: label,
                        tone: .success
                    ))
                }
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func undoMissionClear(inboxIds: [String], mailIds: [String]) {
        Task {
            do {
                if !inboxIds.isEmpty {
                    try await context.store.mutate(
                        API.unreadAllInboxItems(body: .init(ids: inboxIds)),
                        invalidating: QueryInvalidation(resources: ["inbox", "bootstrap", "home"])
                    )
                }
                if !mailIds.isEmpty {
                    try await context.store.mutate(
                        API.restoreMailTriageLog(body: .init(ids: mailIds)),
                        invalidating: QueryInvalidation(resources: ["mail", "home"])
                    )
                }
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func clearDueFollowups(_ followups: [MailFollowup]) {
        guard !followups.isEmpty else { return }
        Task {
            for (idx, item) in followups.enumerated() {
                do {
                    _ = try await context.store.mutate(
                        MailClientAPI.updateFollowup(id: item.id, MailUpdateFollowupInput(status: "dismissed")),
                        invalidating: idx == followups.count - 1 ? MailClientAPI.mailInvalidation : QueryInvalidation()
                    )
                } catch {
                    errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                }
            }
        }
    }
}

// MARK: - Mail Butler Rules Sheet

private struct MissionMailRulesSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.vesperTheme) private var theme

    let rules: [API.MailRule]
    let allowedFolders: [String]
    let defaultFolder: String
    let onCreate: (API.NewMailRule) async -> Void
    let onDelete: (String) async -> Void

    @State private var name = ""
    @State private var matchField: API.NewMailRule.MatchField = .fromDomain
    @State private var matchValue = ""
    @State private var action: API.NewMailRule.Action = .move
    @State private var targetFolder = ""
    @State private var saving = false

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Mail Butler Rules")
                    .font(.system(size: 16, weight: .semibold))
                Spacer()
                Button("Done") { dismiss() }
                    .keyboardShortcut(.cancelAction)
            }

            VStack(alignment: .leading, spacing: 8) {
                Text("Add deterministic rule")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                HStack(spacing: 8) {
                    Picker("Match", selection: $matchField) {
                        Text("Sender email").tag(API.NewMailRule.MatchField.fromEmail)
                        Text("Sender domain").tag(API.NewMailRule.MatchField.fromDomain)
                        Text("Subject contains").tag(API.NewMailRule.MatchField.subject)
                        Text("List-Id").tag(API.NewMailRule.MatchField.listId)
                    }
                    .labelsHidden()
                    .frame(width: 140)

                    TextField("e.g. substack.com or billing@", text: $matchValue)
                        .textFieldStyle(.roundedBorder)
                }
                HStack(spacing: 8) {
                    Picker("Action", selection: $action) {
                        Text("Move to folder").tag(API.NewMailRule.Action.move)
                        Text("Keep in Inbox").tag(API.NewMailRule.Action.keep)
                    }
                    .labelsHidden()
                    .frame(width: 140)

                    if action == .move {
                        TextField("Target folder (e.g. \(defaultFolder))", text: $targetFolder)
                            .textFieldStyle(.roundedBorder)
                    } else {
                        Spacer()
                    }

                    Button(saving ? "Adding…" : "Add Rule") {
                        addRule()
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(saving || matchValue.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
                if action == .move, !allowedFolders.isEmpty {
                    HStack(spacing: 6) {
                        Text("Allowed folders:")
                            .font(.caption)
                            .foregroundStyle(p.tertiaryText)
                        ForEach(allowedFolders.prefix(6), id: \.self) { folder in
                            Button(folder) { targetFolder = folder }
                                .buttonStyle(.bordered)
                                .controlSize(.mini)
                        }
                    }
                }
            }
            .padding(12)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))

            Divider()

            if rules.isEmpty {
                Text("No deterministic rules yet. Rules run before the LLM tier and cost zero tokens.")
                    .font(.system(size: 12))
                    .foregroundStyle(p.secondaryText)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(spacing: 6) {
                        ForEach(rules, id: \.id) { rule in
                            HStack(spacing: 10) {
                                TonePill(label: rule.action == .keep ? "Keep" : "→ \(rule.targetFolder)", tone: rule.action == .keep ? "done" : "review")
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(rule.name.isEmpty ? rule.matchValue : rule.name)
                                        .font(.system(size: 13, weight: .medium))
                                    Text("\(rule.matchField.rawValue) = \(rule.matchValue)")
                                        .font(.system(size: 11, design: .monospaced))
                                        .foregroundStyle(p.secondaryText)
                                }
                                Spacer()
                                Button {
                                    Task { await onDelete(rule.id) }
                                } label: {
                                    Image(systemName: "trash")
                                        .foregroundStyle(p.tertiaryText)
                                }
                                .buttonStyle(.plain)
                            }
                            .padding(10)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                        }
                    }
                }
            }
        }
        .padding(18)
        .frame(width: 560, height: 440)
        .onAppear {
            if targetFolder.isEmpty { targetFolder = defaultFolder }
        }
    }

    private func addRule() {
        let value = matchValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty else { return }
        let folder = action == .move ? (targetFolder.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? defaultFolder : targetFolder.trimmingCharacters(in: .whitespacesAndNewlines)) : ""
        let rule = API.NewMailRule(
            action: action,
            enabled: true,
            matchField: matchField,
            matchValue: value,
            name: name.isEmpty ? value : name,
            priority: 20,
            targetFolder: folder
        )
        saving = true
        Task {
            await onCreate(rule)
            saving = false
            matchValue = ""
            name = ""
        }
    }
}

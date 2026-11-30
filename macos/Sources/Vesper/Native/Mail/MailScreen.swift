import AppKit
import SwiftUI
import VesperCore

/// Native `/mail` workbench: multi-account synced mail client with live search, filter chips,
/// keyboard-first triage (`j`/`k`/`e`/`u`/`f`/`r`/`s`/`w`), Waiting-For & Snooze Radar,
/// Newsletter Digest with RFC 8058 one-click unsubscribe, Sender Screener, sanitized thread
/// reader with Library attachment saving, and human-gated outbound drafts approval.
struct MailScreen: View {
    typealias MainMode = MailNav.Selection

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    // Multi-account, folders, messages, radar, newsletters, screener & drafts state
    @State private var loading = true
    @State private var loadingMessages = false
    @State private var syncing = false
    @State private var errorMessage: String?

    @State private var accounts: [MailAccountSummary] = []
    @State private var selectedAccountId: String?
    @State private var providerPresets: [MailProviderPreset] = []
    @State private var folders: [MailFolderSummary] = []
    @State private var messages: [MailMessageItem] = []
    @State private var followups: [MailFollowup] = []
    @State private var newsletterDigest: MailNewsletterDigest?
    @State private var screenerMessages: [MailMessageItem] = []
    @State private var senderDecisions: [MailSenderDecision] = []
    @State private var smtpConfig: MailSMTPConfig?
    @State private var drafts: [MailDraft] = []

    // Navigation, search & selection
    @State private var mode: MainMode = .mailbox("INBOX")
    @State private var searchQuery = ""
    @State private var inboxFilter: MailInboxFilter = .all
    @State private var selectedMessageId: String?
    @State private var selectedDraftId: String?

    // Pending approval strip inline expansion & editing
    @State private var expandedPendingIds: Set<String> = []
    @State private var pendingBodyEdits: [String: String] = [:]

    // Draft editor fields (synced to selectedDraftId)
    @State private var editTo = ""
    @State private var editCc = ""
    @State private var editBcc = ""
    @State private var editSubject = ""
    @State private var editBody = ""
    @State private var savingDraft = false
    @State private var busyDraftIds: Set<String> = []
    @State private var busyFollowupIds: Set<String> = []
    @State private var busySenders: Set<String> = []

    // Thread reader state
    @State private var folderInput = "INBOX"
    @State private var uidInput = ""
    @State private var loadingThread = false
    @State private var threadError: String?
    @State private var currentThread: MailThreadView?
    @State private var savingAttachmentKeys: Set<String> = []

    // Modals & confirmations
    @State private var composeReplyContext: MailReplySeed?
    @State private var composeSheetPresented = false
    @State private var sendConfirmDraft: MailDraft?
    @State private var followupSheetSeed: MailFollowupSeed?
    @State private var addAccountSheetPresented = false
    @State private var confirmUnsubscribeMessage: MailMessageItem?

    private var pendingDrafts: [MailDraft] {
        drafts.filter { $0.draftStatus == .pendingApproval }
    }

    private var selectedMessage: MailMessageItem? {
        guard let id = selectedMessageId else { return nil }
        return messages.first { $0.id == id }
    }

    private var selectedDraft: MailDraft? {
        guard let id = selectedDraftId else { return nil }
        return drafts.first { $0.id == id }
    }

    private func filteredDrafts(for status: MailDraftStatus?) -> [MailDraft] {
        guard let status else { return drafts }
        return drafts.filter { $0.draftStatus == status }
    }

    private var activeAccount: MailAccountSummary? {
        if let id = selectedAccountId {
            return accounts.first { $0.id == id }
        }
        return accounts.first(where: { $0.isPrimary }) ?? accounts.first
    }

    private var overdueFollowupCount: Int {
        let now = Date()
        return followups.filter { $0.isOverdue(now: now) }.count
    }

    private var activeFollowupCount: Int {
        followups.filter { $0.status == "active" || $0.status == "due" }.count
    }

    private var uniqueScreenerCount: Int {
        Set(screenerMessages.map { $0.fromEmail.lowercased() }.filter { !$0.isEmpty }).count
    }

    private var currentChrome: NativeChrome {
        let subtitle: String? = {
            var parts: [String] = []
            if let acct = selectedAccountId.flatMap({ id in accounts.first(where: { $0.id == id }) }) {
                parts.append(acct.email)
            } else if accounts.count > 1 {
                parts.append("\(accounts.count) accounts")
            } else if let first = accounts.first {
                parts.append(first.email)
            }
            if overdueFollowupCount > 0 {
                parts.append("\(overdueFollowupCount) due")
            }
            if !pendingDrafts.isEmpty {
                parts.append("\(pendingDrafts.count) pending")
            }
            return parts.isEmpty ? nil : parts.joined(separator: " \u{00B7} ")
        }()

        return NativeChrome(
            title: "Mail",
            subtitle: subtitle,
            toolbarItems: [
                ShellToolbarItem(id: "mail.sync", label: syncing ? "Syncing\u{2026}" : "Sync", icon: "sync", kind: .button, accent: false, showsLabel: true),
                ShellToolbarItem(id: "mail.accounts", label: "Accounts", icon: "users", kind: .button, accent: false, showsLabel: true),
                ShellToolbarItem(id: "mail.refresh", label: "Refresh", icon: "refresh", kind: .button, accent: false, showsLabel: false),
                ShellToolbarItem(id: "mail.settings", label: "Settings", icon: "gear", kind: .button, accent: false, showsLabel: false),
                ShellToolbarItem(id: "mail.compose", label: "Compose", icon: "compose", kind: .button, accent: true, showsLabel: true),
            ],
            navigator: MailNav.navModel(
                accounts: accounts,
                selectedAccountId: selectedAccountId,
                folders: folders,
                drafts: drafts,
                overdueFollowupCount: overdueFollowupCount,
                activeFollowupCount: activeFollowupCount,
                newsletterCount: newsletterDigest?.totalSenders ?? 0,
                screenerCount: uniqueScreenerCount,
                selection: mode,
                syncing: syncing
            )
        )
    }

    var body: some View {
        let p = theme.palette

        VStack(spacing: 0) {
            if !pendingDrafts.isEmpty {
                pendingApprovalStrip
                Divider().overlay(p.border)
            }

            if loading && accounts.isEmpty && drafts.isEmpty && messages.isEmpty {
                VStack(spacing: 12) {
                    SkeletonBar(height: 54)
                    SkeletonBar(height: 180)
                    SkeletonBar(height: 120)
                }
                .padding(24)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            } else if let errorMessage {
                QueryErrorView(message: errorMessage) {
                    Task { await reloadAll() }
                }
                .padding(24)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            } else {
                mainDetailPane
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .background(p.background)
        .onKeyPress(phases: .down) { keyPress in
            handleKeyPress(keyPress)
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
            await reloadAll()
        }
        .onChange(of: selectedDraftId) { _, _ in
            syncEditorFromSelectedDraft()
        }
        .onChange(of: inboxFilter) { _, _ in
            Task { await reloadMessages() }
        }
        .onChange(of: selectedAccountId) { _, _ in
            Task {
                await reloadFolders()
                await reloadMessages()
            }
        }
        .task(id: searchQuery) {
            // Debounce live search queries slightly to avoid flooding the API while typing.
            if !searchQuery.isEmpty {
                try? await Task.sleep(for: .milliseconds(200))
            }
            guard !Task.isCancelled else { return }
            await reloadMessages()
        }
        .sheet(isPresented: $composeSheetPresented) {
            MailComposeSheet(seed: composeReplyContext) { created in
                drafts.insert(created, at: 0)
                selectedDraftId = created.id
                mode = .drafts(.pendingApproval)
                syncEditorFromSelectedDraft()
                Task { await reloadDrafts() }
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .sheet(item: $followupSheetSeed) { seed in
            MailFollowupSheet(seed: seed) { kind, dueDate, note in
                createFollowup(seed: seed, kind: kind, dueDate: dueDate, note: note)
            }
            .environment(\.vesperTheme, theme)
        }
        .sheet(isPresented: $addAccountSheetPresented) {
            MailAddAccountSheet(
                client: context.store.client,
                presets: providerPresets
            ) { created in
                accounts.append(created)
                selectedAccountId = created.id
                context.showToast(
                    ToastItemModel(
                        id: "mail.acct.added.\(created.id)",
                        title: "Account connected",
                        description: created.email,
                        tone: .success
                    )
                )
                Task {
                    await reloadAll()
                    await syncActiveAccount()
                }
            }
            .environment(\.vesperTheme, theme)
        }
        .alert(
            "Send Email via SMTP?",
            isPresented: Binding(
                get: { sendConfirmDraft != nil },
                set: { if !$0 { sendConfirmDraft = nil } }
            ),
            presenting: sendConfirmDraft
        ) { draft in
            Button("Cancel", role: .cancel) {
                sendConfirmDraft = nil
            }
            Button("Send Now", role: .destructive) {
                sendConfirmDraft = nil
                approveDraft(draft, mode: "send")
            }
        } message: { draft in
            let recipients = MailComposeLogic.formatAddressList(draft.to + draft.cc + draft.bcc)
            let hostDetail = smtpConfig.flatMap { cfg in
                cfg.effectiveHost.isEmpty ? nil : " via \(cfg.effectiveHost):\(cfg.effectivePort)"
            } ?? ""
            Text("This will immediately send \"\(draft.subject.isEmpty ? "(No subject)" : draft.subject)\" to \(recipients.isEmpty ? "the listed recipients" : recipients)\(hostDetail). This cannot be undone.")
        }
        .alert(
            "Unsubscribe from \(confirmUnsubscribeMessage?.senderDisplayName ?? "sender")?",
            isPresented: Binding(
                get: { confirmUnsubscribeMessage != nil },
                set: { if !$0 { confirmUnsubscribeMessage = nil } }
            ),
            presenting: confirmUnsubscribeMessage
        ) { msg in
            Button("Cancel", role: .cancel) {
                confirmUnsubscribeMessage = nil
            }
            Button("Unsubscribe Now", role: .destructive) {
                confirmUnsubscribeMessage = nil
                executeUnsubscribe(
                    senderEmail: msg.fromEmail,
                    url: msg.listUnsubscribeUrl,
                    postHeader: msg.listUnsubscribePost
                )
            }
        } message: { msg in
            Text("Vesper will send an unsubscribe request to \(msg.listUnsubscribeUrl) and mark \(msg.fromEmail) as unsubscribed.")
        }
    }

    // MARK: - Keyboard-First Triage Shortcuts

    private func handleKeyPress(_ keyPress: KeyPress) -> KeyPress.Result {
        // Never intercept while typing in a text field, search bar, or text editor.
        if NSApp.keyWindow?.firstResponder is NSTextView {
            return .ignored
        }
        guard keyPress.modifiers.isEmpty else { return .ignored }
        guard case .mailbox = mode else { return .ignored }

        switch keyPress.characters.lowercased() {
        case "j":
            moveSelection(delta: 1)
            return .handled
        case "k":
            moveSelection(delta: -1)
            return .handled
        case "e":
            if let msg = selectedMessage {
                archiveMessage(msg)
                return .handled
            }
            return .ignored
        case "u":
            if let msg = selectedMessage {
                toggleRead(msg)
                return .handled
            }
            return .ignored
        case "f":
            if let msg = selectedMessage {
                toggleFlag(msg)
                return .handled
            }
            return .ignored
        case "r":
            if let replyTarget = currentThread?.messages.last {
                openReply(to: replyTarget)
                return .handled
            } else if let msg = selectedMessage {
                openReply(to: msg)
                return .handled
            }
            return .ignored
        case "s":
            if let msg = selectedMessage {
                openFollowupSheet(for: msg, kind: "snooze")
                return .handled
            }
            return .ignored
        case "w":
            if let msg = selectedMessage {
                openFollowupSheet(for: msg, kind: "waiting_for")
                return .handled
            }
            return .ignored
        default:
            return .ignored
        }
    }

    private func moveSelection(delta: Int) {
        guard !messages.isEmpty else { return }
        let nextIndex: Int
        if let currentId = selectedMessageId,
           let idx = messages.firstIndex(where: { $0.id == currentId }) {
            nextIndex = max(0, min(messages.count - 1, idx + delta))
        } else {
            nextIndex = delta >= 0 ? 0 : messages.count - 1
        }
        let target = messages[nextIndex]
        selectMessage(target)
    }

    // MARK: - Native Shell Commands

    private func handleCommand(_ command: NativeCommand) {
        if case .toolbarAction(let itemId, _) = command {
            switch itemId {
            case "mail.sync":
                Task { await syncActiveAccount() }
            case "mail.accounts":
                addAccountSheetPresented = true
            case "mail.compose":
                composeReplyContext = nil
                composeSheetPresented = true
            case "mail.refresh":
                Task { await reloadAll() }
            case "mail.settings":
                context.navigate("/settings?section=mail")
            default:
                break
            }
            return
        }
        guard let action = MailNav.action(for: command) else { return }
        switch action {
        case .compose:
            composeReplyContext = nil
            composeSheetPresented = true
        case .refresh:
            Task { await reloadAll() }
        case .syncNow:
            Task { await syncActiveAccount() }
        case .openSettings:
            context.navigate("/settings?section=mail")
        case .manageAccounts:
            addAccountSheetPresented = true
        case .selectAccount(let accountId):
            selectedAccountId = accountId
        case .select(let selection):
            switch selection {
            case .mailbox(let folder):
                mode = .mailbox(folder)
                folderInput = folder
                Task { await reloadMessages() }
            case .radar:
                mode = .radar
                Task { await reloadFollowups() }
            case .newsletters:
                mode = .newsletters
                Task { await reloadNewsletters() }
            case .screener:
                mode = .screener
                Task { await reloadScreener() }
            case .drafts(let status):
                selectDraftsMode(status)
            }
        }
    }

    // MARK: - Pending Persona Drafts Approval Strip

    private var pendingApprovalStrip: some View {
        let p = theme.palette
        let accentFg = theme.swiftUIColor("pill-human-fg", fallback: .orange)
        let accentBg = theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.12))
        let accentBorder = theme.swiftUIColor("state-human", fallback: .orange).opacity(0.45)

        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Image(systemName: "hand.raised.fill")
                    .foregroundStyle(accentFg)
                Text("Outbound Drafts Awaiting Your Approval (\(pendingDrafts.count))")
                    .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                    .foregroundStyle(accentFg)
                Spacer()
                Text("Personas can only propose drafts \u{2014} nothing is ever sent without your confirmation.")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
            }

            ScrollView {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(pendingDrafts) { draft in
                        pendingDraftStripRow(draft)
                    }
                }
            }
            .frame(maxHeight: 210)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 12)
        .background(accentBg)
        .overlay(alignment: .bottom) {
            Rectangle().fill(accentBorder).frame(height: 1)
        }
    }

    private func pendingDraftStripRow(_ draft: MailDraft) -> some View {
        let p = theme.palette
        let isExpanded = expandedPendingIds.contains(draft.id)
        let isBusy = busyDraftIds.contains(draft.id)
        let toLine = MailComposeLogic.formatAddressList(draft.to)

        return VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .top, spacing: 10) {
                Button {
                    if isExpanded {
                        expandedPendingIds.remove(draft.id)
                    } else {
                        expandedPendingIds.insert(draft.id)
                        if pendingBodyEdits[draft.id] == nil {
                            pendingBodyEdits[draft.id] = draft.bodyText
                        }
                    }
                } label: {
                    Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(p.secondaryText)
                        .frame(width: 16, height: 18)
                }
                .buttonStyle(.plain)

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 8) {
                        Text(draft.subject.isEmpty ? "(No subject)" : draft.subject)
                            .font(.system(size: theme.pointSize(.body), weight: .semibold))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                        if draft.personaId != nil {
                            TonePill(label: "Persona Proposal", tone: "human")
                        }
                        if !draft.inReplyTo.isEmpty {
                            TonePill(label: "Reply", tone: "review")
                        }
                    }
                    Text("To: \(toLine.isEmpty ? "(No recipients)" : toLine)")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                    if !draft.reason.isEmpty {
                        Text("Reason: \(draft.reason)")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(2)
                    }
                }

                Spacer(minLength: 8)

                HStack(spacing: 6) {
                    Button {
                        approveDraft(draft, mode: "imap_draft")
                    } label: {
                        Label("Save to IMAP Drafts", systemImage: "tray.and.arrow.down")
                    }
                    .buttonStyle(.vesper(.approveOutline))
                    .disabled(isBusy)

                    Button {
                        sendConfirmDraft = draft
                    } label: {
                        Label("Send via SMTP\u{2026}", systemImage: "paperplane.fill")
                    }
                    .buttonStyle(.vesper(.approve))
                    .disabled(isBusy || draft.to.isEmpty)

                    Button {
                        rejectDraft(draft)
                    } label: {
                        Text("Reject")
                    }
                    .buttonStyle(.vesper(.danger))
                    .disabled(isBusy)
                }
            }

            if isExpanded {
                VStack(alignment: .leading, spacing: 6) {
                    TextEditor(
                        text: Binding(
                            get: { pendingBodyEdits[draft.id] ?? draft.bodyText },
                            set: { pendingBodyEdits[draft.id] = $0 }
                        )
                    )
                    .font(.system(size: theme.pointSize(.body)))
                    .frame(height: 92)
                    .scrollContentBackground(.hidden)
                    .padding(6)
                    .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))

                    HStack(spacing: 8) {
                        Button("Save Body Edit") {
                            let updatedBody = pendingBodyEdits[draft.id] ?? draft.bodyText
                            saveInlinePendingEdit(draft, bodyText: updatedBody)
                        }
                        .buttonStyle(.vesper())
                        .disabled(isBusy)

                        Button("Open in Draft Editor") {
                            selectedDraftId = draft.id
                            mode = .drafts(.pendingApproval)
                            syncEditorFromSelectedDraft()
                        }
                        .buttonStyle(.vesper())

                        Spacer()
                    }
                }
                .padding(.leading, 26)
            }
        }
        .padding(10)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
    }

    // MARK: - Main Detail Pane

    @ViewBuilder
    private var mainDetailPane: some View {
        switch mode {
        case .mailbox(let folder):
            mailboxAndThreadWorkbench(mailbox: folder)
        case .radar:
            MailRadarView(
                followups: followups,
                busyIds: busyFollowupIds,
                onOpenThread: { followup in
                    openThreadFromFollowup(followup)
                },
                onReschedule: { followup, newDate in
                    rescheduleFollowup(followup, to: newDate)
                },
                onUpdateStatus: { followup, status in
                    updateFollowupStatus(followup, status: status)
                },
                onRefresh: {
                    Task { await reloadFollowups() }
                }
            )
        case .newsletters:
            MailNewslettersView(
                digest: newsletterDigest,
                busySenders: busySenders,
                onOpenMessage: { msg in
                    openMessageInInbox(msg)
                },
                onUnsubscribe: { group in
                    executeUnsubscribe(
                        senderEmail: group.senderEmail,
                        url: group.listUnsubscribeUrl,
                        postHeader: group.listUnsubscribePost
                    )
                },
                onSetDecision: { email, decision in
                    setSenderDecision(email: email, decision: decision)
                },
                onRefresh: {
                    Task { await reloadNewsletters() }
                }
            )
        case .screener:
            MailScreenerView(
                messages: screenerMessages,
                decisions: senderDecisions,
                busySenders: busySenders,
                onOpenMessage: { msg in
                    openMessageInInbox(msg)
                },
                onDecide: { email, decision in
                    setSenderDecision(email: email, decision: decision)
                },
                onRefresh: {
                    Task { await reloadScreener() }
                }
            )
        case .drafts(let statusFilter):
            draftsWorkbench(statusFilter: statusFilter)
        }
    }

    // MARK: - Mailbox List + Sanitized Thread Reader

    private func mailboxAndThreadWorkbench(mailbox: String) -> some View {
        let p = theme.palette

        return HStack(spacing: 0) {
            MailInboxListPane(
                folderName: mailbox,
                messages: messages,
                selectedMessageId: selectedMessageId,
                loading: loadingMessages,
                syncing: syncing,
                searchQuery: $searchQuery,
                filter: $inboxFilter,
                folderInput: $folderInput,
                uidInput: $uidInput,
                loadingThread: loadingThread,
                onSelectMessage: { msg in
                    selectMessage(msg)
                },
                onToggleRead: { msg in
                    toggleRead(msg)
                },
                onToggleFlag: { msg in
                    toggleFlag(msg)
                },
                onArchive: { msg in
                    archiveMessage(msg)
                },
                onSnooze: { msg in
                    openFollowupSheet(for: msg, kind: "snooze")
                },
                onWaitForReply: { msg in
                    openFollowupSheet(for: msg, kind: "waiting_for")
                },
                onSyncNow: {
                    Task { await syncActiveAccount() }
                },
                onOpenFolderUid: { folder, uid in
                    Task { await loadThread(folder: folder, uid: uid) }
                }
            )
            .frame(width: 340)
            .background(p.background)

            Divider().overlay(p.border)

            threadReaderPane
        }
    }

    @ViewBuilder
    private var threadReaderPane: some View {
        let p = theme.palette
        if loadingThread {
            VStack(spacing: 12) {
                SkeletonBar(height: 36)
                SkeletonBar(height: 220)
            }
            .padding(24)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        } else if let threadError {
            QueryErrorView(message: threadError) {
                if let uid = Int(uidInput.trimmingCharacters(in: .whitespacesAndNewlines)), uid > 0 {
                    Task { await loadThread(folder: folderInput.isEmpty ? "INBOX" : folderInput, uid: uid) }
                }
            }
            .padding(24)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else if let thread = currentThread {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    // Thread header with quick triage actions
                    VStack(alignment: .leading, spacing: 10) {
                        HStack(alignment: .top, spacing: 12) {
                            VStack(alignment: .leading, spacing: 4) {
                                Text(thread.subject.isEmpty ? "(No subject)" : thread.subject)
                                    .vesperText(.title, theme)
                                HStack(spacing: 8) {
                                    TonePill(label: thread.folder, tone: "neutral")
                                    Text("\(thread.messages.count) message\(thread.messages.count == 1 ? "" : "s")")
                                        .vesperText(.small, theme)
                                        .foregroundStyle(p.secondaryText)
                                    Text("UID #\(thread.targetUid)")
                                        .vesperText(.mono, theme)
                                        .foregroundStyle(p.tertiaryText)
                                    if let active = selectedMessage?.activeFollowup {
                                        TonePill(
                                            label: "\(active.kindLabel) \u{00B7} \(APIDate.timeline(active.dueAt))",
                                            tone: active.isOverdue() ? "blocked" : "human"
                                        )
                                    }
                                }
                            }

                            Spacer()

                            if let replyTarget = thread.messages.last {
                                Button {
                                    openReply(to: replyTarget)
                                } label: {
                                    Label("Reply", systemImage: "arrowshape.turn.up.left.fill")
                                }
                                .buttonStyle(.vesper(.primary))
                            }
                        }

                        // Quick thread action bar
                        HStack(spacing: 6) {
                            if let msg = selectedMessage {
                                Button {
                                    openFollowupSheet(for: msg, kind: "snooze")
                                } label: {
                                    Label("Snooze", systemImage: "clock")
                                }
                                .buttonStyle(.vesper())

                                Button {
                                    openFollowupSheet(for: msg, kind: "waiting_for")
                                } label: {
                                    Label("Wait for Reply", systemImage: "hourglass")
                                }
                                .buttonStyle(.vesper())

                                Button {
                                    archiveMessage(msg)
                                } label: {
                                    Label("Archive", systemImage: "archivebox")
                                }
                                .buttonStyle(.vesper())

                                Button {
                                    toggleFlag(msg)
                                } label: {
                                    Label(msg.flagged ? "Unflag" : "Flag", systemImage: msg.flagged ? "star.fill" : "star")
                                }
                                .buttonStyle(.vesper())

                                if !msg.listUnsubscribeUrl.isEmpty {
                                    Button {
                                        confirmUnsubscribeMessage = msg
                                    } label: {
                                        Label("Unsubscribe", systemImage: "xmark.circle")
                                    }
                                    .buttonStyle(.vesper(.danger))
                                }
                            } else if let lastMsg = thread.messages.last {
                                Button {
                                    openFollowupSheet(for: lastMsg, kind: "snooze")
                                } label: {
                                    Label("Snooze", systemImage: "clock")
                                }
                                .buttonStyle(.vesper())

                                Button {
                                    openFollowupSheet(for: lastMsg, kind: "waiting_for")
                                } label: {
                                    Label("Wait for Reply", systemImage: "hourglass")
                                }
                                .buttonStyle(.vesper())
                            }
                            Spacer()
                        }
                    }

                    ForEach(thread.messages) { msg in
                        threadMessageCard(msg)
                    }
                }
                .padding(20)
            }
        } else {
            VStack(spacing: 10) {
                Image(systemName: "envelope.open.fill")
                    .font(.system(size: 30))
                    .foregroundStyle(p.tertiaryText)
                Text("Select a message to read")
                    .vesperText(.heading, theme)
                Text("Emails are decoded server-side and rendered as sanitized plain text with safe attachment downloads, Library saving, and one-key triage.")
                    .vesperText(.body, theme)
                    .foregroundStyle(p.secondaryText)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 420)
                if accounts.isEmpty {
                    Button {
                        addAccountSheetPresented = true
                    } label: {
                        Label("Connect Mail Account", systemImage: "plus")
                    }
                    .buttonStyle(.vesper(.primary))
                    .padding(.top, 4)
                }
            }
            .padding(32)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func threadMessageCard(_ msg: MailThreadMessage) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .top, spacing: 10) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(msg.from.isEmpty ? "Unknown sender" : msg.from)
                        .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                        .foregroundStyle(p.text)
                    if !msg.to.isEmpty {
                        Text("To: \(MailComposeLogic.formatAddressList(msg.to))")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.secondaryText)
                    }
                    if !msg.cc.isEmpty {
                        Text("Cc: \(MailComposeLogic.formatAddressList(msg.cc))")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.secondaryText)
                    }
                }

                Spacer()

                VStack(alignment: .trailing, spacing: 4) {
                    if !msg.date.isEmpty {
                        Text(APIDate.timeline(msg.date))
                            .vesperText(.small, theme)
                            .foregroundStyle(p.tertiaryText)
                    }
                    Button {
                        openReply(to: msg)
                    } label: {
                        Label("Reply", systemImage: "arrowshape.turn.up.left")
                    }
                    .buttonStyle(.vesper())
                }
            }

            Divider().overlay(p.border)

            // Strictly render sanitized plain text — never execute HTML scripts.
            Text(msg.textBody.isEmpty ? "(No plain-text body available)" : msg.textBody)
                .vesperText(.reading, theme)
                .foregroundStyle(msg.textBody.isEmpty ? p.tertiaryText : p.text)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)

            if !msg.attachments.isEmpty {
                Divider().overlay(p.border)

                VStack(alignment: .leading, spacing: 8) {
                    Text("ATTACHMENTS (\(msg.attachments.count))")
                        .font(.system(size: 10, weight: .semibold, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)

                    ForEach(msg.attachments) { att in
                        attachmentChip(att, folder: msg.folder, uid: msg.uid)
                    }
                }
            }
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    private func attachmentChip(_ att: MailAttachmentPart, folder: String, uid: Int) -> some View {
        let p = theme.palette
        let key = "\(folder)#\(uid)#\(att.partId)"
        let saving = savingAttachmentKeys.contains(key)

        return HStack(spacing: 10) {
            Image(systemName: "paperclip")
                .foregroundStyle(p.accent)
            VStack(alignment: .leading, spacing: 2) {
                Text(att.filename.isEmpty ? "attachment-\(att.partId)" : att.filename)
                    .font(.system(size: theme.pointSize(.body), weight: .medium))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                Text("\(att.contentType) \u{00B7} \(MailComposeLogic.formatAttachmentSize(att.size))")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.tertiaryText)
            }

            Spacer()

            if let base = context.baseURL() {
                Button {
                    let url = MailComposeAPI.attachmentDownloadURL(
                        baseURL: base,
                        folder: folder,
                        uid: uid,
                        partId: att.partId
                    )
                    NSWorkspace.shared.open(url)
                } label: {
                    Label("Download", systemImage: "arrow.down.circle")
                }
                .buttonStyle(.vesper())
            }

            Button {
                saveAttachmentToLibrary(att, folder: folder, uid: uid)
            } label: {
                Label(saving ? "Saving\u{2026}" : "Save to Library", systemImage: "books.vertical")
            }
            .buttonStyle(.vesper(.primary))
            .disabled(saving)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
    }

    // MARK: - Drafts Workbench

    private func draftsWorkbench(statusFilter: MailDraftStatus?) -> some View {
        let p = theme.palette
        let items = filteredDrafts(for: statusFilter)

        return HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 0) {
                HStack {
                    Text(statusFilter?.label ?? "All Drafts")
                        .vesperText(.heading, theme)
                    Spacer()
                    Text("\(items.count)")
                        .vesperText(.small, theme)
                        .monospacedDigit()
                        .foregroundStyle(p.tertiaryText)
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 10)

                Divider().overlay(p.border)

                if items.isEmpty {
                    VStack(spacing: 10) {
                        Image(systemName: "doc.text")
                            .font(.system(size: 24))
                            .foregroundStyle(p.tertiaryText)
                        Text("No drafts here")
                            .vesperText(.heading, theme)
                        Text("Compose a new draft or let a persona propose a reply for your review.")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.secondaryText)
                            .multilineTextAlignment(.center)
                        Button {
                            composeReplyContext = nil
                            composeSheetPresented = true
                        } label: {
                            Label("New Draft", systemImage: "square.and.pencil")
                        }
                        .buttonStyle(.vesper(.primary))
                    }
                    .padding(24)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 6) {
                            ForEach(items) { draft in
                                draftListRow(draft)
                            }
                        }
                        .padding(10)
                    }
                }
            }
            .frame(width: 310)
            .background(p.background)

            Divider().overlay(p.border)

            if let draft = selectedDraft {
                draftEditorPane(draft)
            } else {
                VStack(spacing: 8) {
                    Image(systemName: "envelope.open")
                        .font(.system(size: 26))
                        .foregroundStyle(p.tertiaryText)
                    Text("Select a draft to inspect or edit")
                        .vesperText(.body, theme)
                        .foregroundStyle(p.secondaryText)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }

    private func draftListRow(_ draft: MailDraft) -> some View {
        let p = theme.palette
        let selected = selectedDraftId == draft.id
        let toLine = MailComposeLogic.formatAddressList(draft.to)

        return Button {
            selectedDraftId = draft.id
        } label: {
            VStack(alignment: .leading, spacing: 5) {
                HStack(spacing: 6) {
                    Text(draft.subject.isEmpty ? "(No subject)" : draft.subject)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    Spacer()
                    TonePill(
                        label: MailComposeLogic.draftStatusLabel(draft.status),
                        tone: MailComposeLogic.draftStatusTone(draft.status)
                    )
                }
                Text(toLine.isEmpty ? "(No recipients)" : toLine)
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)
                if !draft.bodyText.isEmpty {
                    Text(draft.bodyText)
                        .vesperText(.small, theme)
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(2)
                }
                if !draft.updatedAt.isEmpty {
                    Text(APIDate.timeline(draft.updatedAt))
                        .font(.system(size: 10))
                        .foregroundStyle(p.tertiaryText)
                }
            }
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(selected ? p.selected : p.surface, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(selected ? p.accent.opacity(0.6) : p.border))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private func draftEditorPane(_ draft: MailDraft) -> some View {
        let p = theme.palette
        let isPending = draft.draftStatus == .pendingApproval
        let isBusy = savingDraft || busyDraftIds.contains(draft.id)

        return ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 8) {
                    TonePill(
                        label: MailComposeLogic.draftStatusLabel(draft.status),
                        tone: MailComposeLogic.draftStatusTone(draft.status)
                    )
                    if draft.personaId != nil {
                        TonePill(label: "Persona Draft", tone: "human")
                    }
                    if !draft.threadFolder.isEmpty && draft.threadUid > 0 {
                        Button {
                            mode = .mailbox(draft.threadFolder)
                            folderInput = draft.threadFolder
                            uidInput = String(draft.threadUid)
                            Task { await loadThread(folder: draft.threadFolder, uid: draft.threadUid) }
                        } label: {
                            Label("View Thread \(draft.threadFolder) #\(draft.threadUid)", systemImage: "arrow.uturn.left")
                                .vesperText(.small, theme)
                        }
                        .buttonStyle(.vesper())
                    }
                    Spacer()
                    if let imapUid = draft.imapDraftUid {
                        Text("IMAP Draft UID #\(imapUid)")
                            .vesperText(.mono, theme)
                            .foregroundStyle(p.tertiaryText)
                    }
                    if let sentAt = draft.sentAt, !sentAt.isEmpty {
                        Text("Sent \(APIDate.timeline(sentAt))")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.tertiaryText)
                    }
                }

                if !draft.reason.isEmpty {
                    HStack(spacing: 8) {
                        Image(systemName: "info.circle")
                            .foregroundStyle(p.secondaryText)
                        Text(draft.reason)
                            .vesperText(.small, theme)
                            .foregroundStyle(p.secondaryText)
                    }
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                }

                VStack(alignment: .leading, spacing: 10) {
                    labeledField(label: "To", text: $editTo, placeholder: "alice@example.com, bob@example.com", disabled: !isPending)
                    labeledField(label: "Cc", text: $editCc, placeholder: "Optional Cc recipients", disabled: !isPending)
                    labeledField(label: "Bcc", text: $editBcc, placeholder: "Optional Bcc recipients", disabled: !isPending)
                    labeledField(label: "Subject", text: $editSubject, placeholder: "Email subject", disabled: !isPending)

                    VStack(alignment: .leading, spacing: 6) {
                        Text("Body")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.secondaryText)
                        if isPending {
                            TextEditor(text: $editBody)
                                .font(.system(size: theme.pointSize(.body)))
                                .frame(minHeight: 220)
                                .scrollContentBackground(.hidden)
                                .padding(8)
                                .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
                                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                        } else {
                            Text(draft.bodyText.isEmpty ? "(Empty body)" : draft.bodyText)
                                .vesperText(.reading, theme)
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(12)
                                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                        }
                    }
                }

                Divider().overlay(p.border)

                HStack(spacing: 8) {
                    if isPending {
                        Button(savingDraft ? "Saving\u{2026}" : "Save Changes") {
                            saveSelectedDraft(draft)
                        }
                        .buttonStyle(.vesper())
                        .disabled(isBusy)

                        Button {
                            approveDraft(draft, mode: "imap_draft")
                        } label: {
                            Label("Save to IMAP Drafts", systemImage: "tray.and.arrow.down")
                        }
                        .buttonStyle(.vesper(.approveOutline))
                        .disabled(isBusy)

                        Button {
                            sendConfirmDraft = draft
                        } label: {
                            Label("Send via SMTP\u{2026}", systemImage: "paperplane.fill")
                        }
                        .buttonStyle(.vesper(.approve))
                        .disabled(isBusy || MailComposeLogic.parseAddressList(editTo).isEmpty)

                        Button("Reject") {
                            rejectDraft(draft)
                        }
                        .buttonStyle(.vesper(.danger))
                        .disabled(isBusy)
                    }

                    Spacer()

                    Button {
                        deleteDraft(draft)
                    } label: {
                        Label("Delete", systemImage: "trash")
                    }
                    .buttonStyle(.vesper(.danger))
                    .disabled(isBusy)
                }
            }
            .padding(20)
        }
    }

    // MARK: - Form Helpers

    private func labeledField(
        label: String,
        text: Binding<String>,
        placeholder: String,
        disabled: Bool
    ) -> some View {
        HStack(spacing: 10) {
            Text(label)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
                .frame(width: 58, alignment: .trailing)
            TextField(placeholder, text: text)
                .textFieldStyle(.roundedBorder)
                .disabled(disabled)
        }
    }

    // MARK: - Data Loading & Sync

    private func reloadAll() async {
        loading = true
        errorMessage = nil
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            loading = false
            return
        }
        do {
            async let acctsReq = client.send(MailClientAPI.listAccounts())
            async let presetsReq = try? client.send(MailClientAPI.providers())
            async let foldersReq = try? client.send(MailClientAPI.listFolders(accountId: selectedAccountId))
            async let draftsReq = client.send(MailComposeAPI.listDrafts(limit: 200))
            async let followupsReq = try? client.send(MailClientAPI.listFollowups(limit: 100))
            async let digestReq = try? client.send(MailClientAPI.newsletterDigest(limit: 100))
            async let screenerReq = try? client.send(MailClientAPI.listMessages(accountId: selectedAccountId, screener: true, limit: 60))
            async let decisionsReq = try? client.send(MailClientAPI.listSenderDecisions())
            async let smtpReq = try? client.send(MailComposeAPI.getSMTPConfig())

            let (loadedAccts, loadedPresets, loadedFolders, loadedDrafts, loadedFollowups, loadedDigest, loadedScreener, loadedDecisions, loadedSMTP) = try await (
                acctsReq, presetsReq, foldersReq, draftsReq, followupsReq, digestReq, screenerReq, decisionsReq, smtpReq
            )

            accounts = loadedAccts.accounts
            providerPresets = loadedPresets?.providers ?? []
            folders = loadedFolders?.folders ?? []
            drafts = loadedDrafts.drafts
            followups = loadedFollowups?.followups ?? []
            newsletterDigest = loadedDigest
            screenerMessages = loadedScreener?.messages ?? []
            senderDecisions = loadedDecisions?.senders ?? []
            smtpConfig = loadedSMTP

            if selectedDraftId == nil {
                selectedDraftId = loadedDrafts.drafts.first?.id
            }
            syncEditorFromSelectedDraft()
            loading = false

            await reloadMessages()
        } catch is CancellationError {
            return
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            loading = false
        }
    }

    private func reloadFolders() async {
        guard let client = context.store.client else { return }
        if let res = try? await client.send(MailClientAPI.listFolders(accountId: selectedAccountId)) {
            folders = res.folders
        }
    }

    private func reloadMessages() async {
        guard let client = context.store.client else { return }
        let activeFolder: String? = {
            if case .mailbox(let folder) = mode { return folder }
            return nil
        }()
        loadingMessages = true
        defer { loadingMessages = false }
        let trimmedQuery = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        if let res = try? await client.send(
            MailClientAPI.listMessages(
                accountId: selectedAccountId,
                folder: activeFolder,
                query: trimmedQuery.isEmpty ? nil : trimmedQuery,
                unread: inboxFilter == .unread ? true : nil,
                flagged: inboxFilter == .flagged ? true : nil,
                newsletters: inboxFilter == .newsletters ? true : nil,
                limit: 100
            )
        ) {
            messages = res.messages
        }
    }

    private func reloadFollowups() async {
        guard let client = context.store.client else { return }
        if let res = try? await client.send(MailClientAPI.listFollowups(limit: 100)) {
            followups = res.followups
        }
    }

    private func reloadNewsletters() async {
        guard let client = context.store.client else { return }
        if let res = try? await client.send(MailClientAPI.newsletterDigest(limit: 100)) {
            newsletterDigest = res
        }
    }

    private func reloadScreener() async {
        guard let client = context.store.client else { return }
        async let msgs = try? client.send(MailClientAPI.listMessages(accountId: selectedAccountId, screener: true, limit: 60))
        async let decs = try? client.send(MailClientAPI.listSenderDecisions())
        let (loadedMsgs, loadedDecs) = await (msgs, decs)
        if let loadedMsgs { screenerMessages = loadedMsgs.messages }
        if let loadedDecs { senderDecisions = loadedDecs.senders }
    }

    private func reloadDrafts() async {
        guard let client = context.store.client else { return }
        if let res = try? await client.send(MailComposeAPI.listDrafts(limit: 200)) {
            drafts = res.drafts
            if let id = selectedDraftId, !drafts.contains(where: { $0.id == id }) {
                selectedDraftId = drafts.first?.id
            }
            syncEditorFromSelectedDraft()
        }
    }

    private func syncActiveAccount() async {
        guard let client = context.store.client, !syncing else { return }
        guard let acct = activeAccount else {
            addAccountSheetPresented = true
            return
        }
        syncing = true
        defer { syncing = false }
        do {
            let res = try await client.send(MailClientAPI.syncAccount(id: acct.id), timeout: 60)
            let replyNote = res.repliesResolved > 0 ? " \u{00B7} \(res.repliesResolved) waiting-for resolved" : ""
            context.showToast(
                ToastItemModel(
                    id: "mail.sync.ok.\(acct.id)",
                    title: "Synced \(acct.effectiveDisplayName)",
                    description: "\(res.messagesSynced) messages across \(res.foldersSynced) folders\(replyNote)",
                    tone: .success
                )
            )
            await reloadFolders()
            await reloadMessages()
            await reloadFollowups()
            await reloadNewsletters()
            await reloadScreener()
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "mail.sync.err",
                    title: "Mail sync failed",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    // MARK: - Message & Thread Actions

    private func selectMessage(_ msg: MailMessageItem) {
        selectedMessageId = msg.id
        folderInput = msg.folder
        uidInput = String(msg.imapUid)
        if msg.imapUid > 0 {
            Task { await loadThread(folder: msg.folder, uid: msg.imapUid) }
        }
        if !msg.seen {
            patchMessageState(msg, patch: MailMessageStatePatch(seen: true))
        }
    }

    private func openMessageInInbox(_ msg: MailMessageItem) {
        mode = .mailbox(msg.folder.isEmpty ? "INBOX" : msg.folder)
        selectedMessageId = msg.id
        folderInput = msg.folder
        uidInput = String(msg.imapUid)
        Task {
            await reloadMessages()
            if msg.imapUid > 0 {
                await loadThread(folder: msg.folder, uid: msg.imapUid)
            }
        }
    }

    private func openThreadFromFollowup(_ followup: MailFollowup) {
        let folder = followup.folder.isEmpty ? "INBOX" : followup.folder
        mode = .mailbox(folder)
        folderInput = folder
        uidInput = String(followup.imapUid)
        Task {
            await reloadMessages()
            if followup.imapUid > 0 {
                await loadThread(folder: folder, uid: followup.imapUid)
            }
        }
    }

    private func toggleRead(_ msg: MailMessageItem) {
        patchMessageState(msg, patch: MailMessageStatePatch(seen: !msg.seen))
    }

    private func toggleFlag(_ msg: MailMessageItem) {
        patchMessageState(msg, patch: MailMessageStatePatch(flagged: !msg.flagged))
    }

    private func archiveMessage(_ msg: MailMessageItem) {
        patchMessageState(msg, patch: MailMessageStatePatch(archived: true), removeOnSuccess: true)
    }

    private func patchMessageState(_ msg: MailMessageItem, patch: MailMessageStatePatch, removeOnSuccess: Bool = false) {
        guard let client = context.store.client else { return }
        Task {
            do {
                let updated = try await client.send(MailClientAPI.updateMessageState(id: msg.id, patch))
                if removeOnSuccess {
                    let removedIdx = messages.firstIndex(where: { $0.id == msg.id })
                    messages.removeAll { $0.id == msg.id }
                    if selectedMessageId == msg.id {
                        if let idx = removedIdx, !messages.isEmpty {
                            let next = messages[min(idx, messages.count - 1)]
                            selectMessage(next)
                        } else {
                            selectedMessageId = nil
                            currentThread = nil
                        }
                    }
                    context.showToast(
                        ToastItemModel(id: "mail.archived.\(msg.id)", title: "Archived", description: msg.subject, tone: .neutral)
                    )
                } else if let idx = messages.firstIndex(where: { $0.id == updated.id }) {
                    messages[idx] = updated
                }
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.state.err",
                        title: "Couldn\u{2019}t update message",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    private func loadThread(folder: String, uid: Int) async {
        guard let client = context.store.client else { return }
        loadingThread = true
        threadError = nil
        do {
            let view = try await client.send(MailComposeAPI.readThread(folder: folder, uid: uid))
            currentThread = view
            loadingThread = false
        } catch is CancellationError {
            return
        } catch {
            threadError = (error as? APIError)?.userMessage ?? error.localizedDescription
            loadingThread = false
        }
    }

    // MARK: - Radar (Snooze & Waiting-For) Actions

    private func openFollowupSheet(for msg: MailMessageItem, kind: String) {
        followupSheetSeed = MailFollowupSeed(
            kind: kind,
            accountId: msg.accountId.isEmpty ? nil : msg.accountId,
            folder: msg.folder,
            imapUid: msg.imapUid,
            messageId: msg.messageId,
            threadKey: msg.threadKey,
            subject: msg.subject,
            counterpartyEmail: msg.fromEmail,
            counterpartyName: msg.fromName
        )
    }

    private func openFollowupSheet(for msg: MailThreadMessage, kind: String) {
        followupSheetSeed = MailFollowupSeed(
            kind: kind,
            accountId: activeAccount?.id,
            folder: msg.folder,
            imapUid: msg.uid,
            messageId: msg.messageId,
            threadKey: "",
            subject: msg.subject,
            counterpartyEmail: msg.from,
            counterpartyName: ""
        )
    }

    private func createFollowup(seed: MailFollowupSeed, kind: String, dueDate: Date, note: String) {
        guard let client = context.store.client else { return }
        let input = MailCreateFollowupInput(
            accountId: seed.accountId,
            kind: kind,
            dueAt: MailClientDate.iso8601String(from: dueDate),
            subject: seed.subject,
            counterpartyEmail: seed.counterpartyEmail,
            counterpartyName: seed.counterpartyName,
            folder: seed.folder,
            imapUid: seed.imapUid,
            messageId: seed.messageId,
            threadKey: seed.threadKey,
            note: note
        )
        Task {
            do {
                let created = try await client.send(MailClientAPI.createFollowup(input))
                followups.insert(created, at: 0)
                context.showToast(
                    ToastItemModel(
                        id: "mail.followup.created.\(created.id)",
                        title: kind == "snooze" ? "Thread snoozed" : "Waiting-For tracker added",
                        description: created.subject.isEmpty ? nil : created.subject,
                        tone: .success
                    )
                )
                await reloadMessages()
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.followup.err",
                        title: "Couldn\u{2019}t save reminder",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    private func rescheduleFollowup(_ followup: MailFollowup, to newDate: Date) {
        guard let client = context.store.client else { return }
        busyFollowupIds.insert(followup.id)
        let input = MailUpdateFollowupInput(dueAt: MailClientDate.iso8601String(from: newDate))
        Task {
            defer { busyFollowupIds.remove(followup.id) }
            do {
                let updated = try await client.send(MailClientAPI.updateFollowup(id: followup.id, input))
                if let idx = followups.firstIndex(where: { $0.id == updated.id }) {
                    followups[idx] = updated
                }
                context.showToast(
                    ToastItemModel(id: "mail.followup.resched.\(updated.id)", title: "Rescheduled", tone: .success)
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.followup.resched.err",
                        title: "Couldn\u{2019}t reschedule",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    private func updateFollowupStatus(_ followup: MailFollowup, status: String) {
        guard let client = context.store.client else { return }
        busyFollowupIds.insert(followup.id)
        let input = MailUpdateFollowupInput(status: status)
        Task {
            defer { busyFollowupIds.remove(followup.id) }
            do {
                let updated = try await client.send(MailClientAPI.updateFollowup(id: followup.id, input))
                if let idx = followups.firstIndex(where: { $0.id == updated.id }) {
                    followups[idx] = updated
                }
                context.showToast(
                    ToastItemModel(
                        id: "mail.followup.st.\(updated.id)",
                        title: status == "replied" ? "Marked replied" : "Dismissed",
                        tone: .neutral
                    )
                )
                await reloadMessages()
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.followup.st.err",
                        title: "Couldn\u{2019}t update tracker",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    // MARK: - Newsletter Unsubscribe & Sender Screener Actions

    private func executeUnsubscribe(senderEmail: String, url: String, postHeader: String) {
        guard let client = context.store.client else { return }
        busySenders.insert(senderEmail)
        Task {
            defer { busySenders.remove(senderEmail) }
            do {
                let res = try await client.send(
                    MailClientAPI.unsubscribe(
                        senderEmail: senderEmail,
                        unsubscribeUrl: url,
                        unsubscribePost: postHeader,
                        dryRun: false
                    )
                )
                context.showToast(
                    ToastItemModel(
                        id: "mail.unsub.\(senderEmail)",
                        title: res.executed ? "Unsubscribed (RFC 8058)" : "Unsubscribe recorded",
                        description: res.note.isEmpty ? senderEmail : res.note,
                        tone: .success
                    )
                )
                await reloadNewsletters()
                await reloadScreener()
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.unsub.err",
                        title: "Unsubscribe failed",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    private func setSenderDecision(email: String, decision: String) {
        guard let client = context.store.client else { return }
        busySenders.insert(email)
        Task {
            defer { busySenders.remove(email) }
            do {
                _ = try await client.send(MailClientAPI.setSenderDecision(email: email, decision: decision))
                context.showToast(
                    ToastItemModel(
                        id: "mail.sender.\(email)",
                        title: "Sender updated",
                        description: "\(email) \u{2192} \(decision.replacingOccurrences(of: "_", with: " "))",
                        tone: .success
                    )
                )
                await reloadScreener()
                await reloadNewsletters()
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.sender.err",
                        title: "Couldn\u{2019}t save sender decision",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    // MARK: - Drafts & Attachments Actions

    private func selectDraftsMode(_ status: MailDraftStatus?) {
        mode = .drafts(status)
        let list = filteredDrafts(for: status)
        if let current = selectedDraftId, list.contains(where: { $0.id == current }) {
            return
        }
        selectedDraftId = list.first?.id
        syncEditorFromSelectedDraft()
    }

    private func syncEditorFromSelectedDraft() {
        guard let draft = selectedDraft else {
            editTo = ""
            editCc = ""
            editBcc = ""
            editSubject = ""
            editBody = ""
            return
        }
        editTo = MailComposeLogic.formatAddressList(draft.to)
        editCc = MailComposeLogic.formatAddressList(draft.cc)
        editBcc = MailComposeLogic.formatAddressList(draft.bcc)
        editSubject = draft.subject
        editBody = draft.bodyText
    }

    private func openReply(to message: MailThreadMessage) {
        let refs = (message.references + [message.messageId])
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        composeReplyContext = MailReplySeed(
            to: message.from,
            subject: MailComposeLogic.replySubject(for: message.subject),
            inReplyTo: message.messageId,
            referencesHdr: refs.joined(separator: " "),
            threadFolder: message.folder,
            threadUid: message.uid
        )
        composeSheetPresented = true
    }

    private func openReply(to message: MailMessageItem) {
        composeReplyContext = MailReplySeed(
            to: message.fromEmail,
            subject: MailComposeLogic.replySubject(for: message.subject),
            inReplyTo: message.messageId,
            referencesHdr: message.messageId,
            threadFolder: message.folder,
            threadUid: message.imapUid
        )
        composeSheetPresented = true
    }

    private func saveAttachmentToLibrary(_ att: MailAttachmentPart, folder: String, uid: Int) {
        guard let client = context.store.client else { return }
        let key = "\(folder)#\(uid)#\(att.partId)"
        guard !savingAttachmentKeys.contains(key) else { return }
        savingAttachmentKeys.insert(key)

        Task {
            defer { savingAttachmentKeys.remove(key) }
            do {
                let item = try await client.send(
                    MailComposeAPI.saveAttachmentToLibrary(
                        folder: folder,
                        uid: uid,
                        partId: att.partId,
                        title: att.filename,
                        detail: "Saved from email (\(folder) #\(uid))"
                    )
                )
                context.showToast(
                    ToastItemModel(
                        id: "mail.att.saved.\(key)",
                        title: "Saved to Library",
                        description: item.filename,
                        tone: .success
                    )
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.att.err.\(key)",
                        title: "Couldn\u{2019}t save attachment",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    private func saveSelectedDraft(_ draft: MailDraft) {
        guard let client = context.store.client, !savingDraft else { return }
        savingDraft = true
        let input = MailDraftInput(
            sessionId: draft.sessionId,
            personaId: draft.personaId,
            to: MailComposeLogic.parseAddressList(editTo),
            cc: MailComposeLogic.parseAddressList(editCc),
            bcc: MailComposeLogic.parseAddressList(editBcc),
            subject: editSubject,
            bodyText: editBody,
            inReplyTo: draft.inReplyTo,
            referencesHdr: draft.referencesHdr,
            threadFolder: draft.threadFolder,
            threadUid: draft.threadUid,
            reason: draft.reason
        )

        Task {
            defer { savingDraft = false }
            do {
                let updated = try await client.send(MailComposeAPI.updateDraft(id: draft.id, input))
                replaceDraft(updated)
                context.showToast(
                    ToastItemModel(id: "mail.draft.saved.\(draft.id)", title: "Draft saved", tone: .success)
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.draft.save.err",
                        title: "Couldn\u{2019}t save draft",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    private func saveInlinePendingEdit(_ draft: MailDraft, bodyText: String) {
        guard let client = context.store.client else { return }
        busyDraftIds.insert(draft.id)
        let input = MailDraftInput(
            sessionId: draft.sessionId,
            personaId: draft.personaId,
            to: draft.to,
            cc: draft.cc,
            bcc: draft.bcc,
            subject: draft.subject,
            bodyText: bodyText,
            inReplyTo: draft.inReplyTo,
            referencesHdr: draft.referencesHdr,
            threadFolder: draft.threadFolder,
            threadUid: draft.threadUid,
            reason: draft.reason
        )

        Task {
            defer { busyDraftIds.remove(draft.id) }
            do {
                let updated = try await client.send(MailComposeAPI.updateDraft(id: draft.id, input))
                replaceDraft(updated)
                context.showToast(
                    ToastItemModel(id: "mail.draft.inline.\(draft.id)", title: "Draft updated", tone: .success)
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.draft.inline.err",
                        title: "Couldn\u{2019}t update draft",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    private func approveDraft(_ draft: MailDraft, mode: String) {
        guard let client = context.store.client else { return }
        busyDraftIds.insert(draft.id)

        Task {
            defer { busyDraftIds.remove(draft.id) }
            do {
                let updated = try await client.send(MailComposeAPI.approveDraft(id: draft.id, mode: mode))
                replaceDraft(updated)
                expandedPendingIds.remove(draft.id)
                pendingBodyEdits.removeValue(forKey: draft.id)
                context.showToast(
                    ToastItemModel(
                        id: "mail.draft.approve.\(draft.id)",
                        title: mode == "send" ? "Email sent via SMTP" : "Saved to IMAP Drafts",
                        description: updated.subject.isEmpty ? nil : updated.subject,
                        tone: .success
                    )
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.draft.approve.err",
                        title: mode == "send" ? "Couldn\u{2019}t send email" : "Couldn\u{2019}t save to IMAP Drafts",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    private func rejectDraft(_ draft: MailDraft) {
        guard let client = context.store.client else { return }
        busyDraftIds.insert(draft.id)

        Task {
            defer { busyDraftIds.remove(draft.id) }
            do {
                let updated = try await client.send(MailComposeAPI.rejectDraft(id: draft.id))
                replaceDraft(updated)
                expandedPendingIds.remove(draft.id)
                pendingBodyEdits.removeValue(forKey: draft.id)
                context.showToast(
                    ToastItemModel(id: "mail.draft.reject.\(draft.id)", title: "Draft rejected", tone: .neutral)
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.draft.reject.err",
                        title: "Couldn\u{2019}t reject draft",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    private func deleteDraft(_ draft: MailDraft) {
        guard let client = context.store.client else { return }
        busyDraftIds.insert(draft.id)

        Task {
            defer { busyDraftIds.remove(draft.id) }
            do {
                _ = try await client.send(MailComposeAPI.deleteDraft(id: draft.id))
                drafts.removeAll { $0.id == draft.id }
                expandedPendingIds.remove(draft.id)
                pendingBodyEdits.removeValue(forKey: draft.id)
                if selectedDraftId == draft.id {
                    selectedDraftId = drafts.first?.id
                    syncEditorFromSelectedDraft()
                }
                context.showToast(
                    ToastItemModel(id: "mail.draft.del.\(draft.id)", title: "Draft deleted", tone: .neutral)
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.draft.del.err",
                        title: "Couldn\u{2019}t delete draft",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    private func replaceDraft(_ updated: MailDraft) {
        if let idx = drafts.firstIndex(where: { $0.id == updated.id }) {
            drafts[idx] = updated
        } else {
            drafts.insert(updated, at: 0)
        }
        if selectedDraftId == updated.id {
            syncEditorFromSelectedDraft()
        }
    }
}

// MARK: - Compose / Reply Modal Sheet

struct MailReplySeed: Sendable, Equatable {
    var to: String
    var subject: String
    var inReplyTo: String
    var referencesHdr: String
    var threadFolder: String
    var threadUid: Int
}

struct MailComposeSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let seed: MailReplySeed?
    let onCreated: (MailDraft) -> Void

    @State private var toText = ""
    @State private var ccText = ""
    @State private var bccText = ""
    @State private var subject = ""
    @State private var bodyText = ""
    @State private var saving = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        let isReply = seed != nil

        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(isReply ? "Reply Draft" : "Compose Email Draft")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            if let seed {
                HStack(spacing: 6) {
                    Image(systemName: "arrowshape.turn.up.left")
                        .foregroundStyle(p.accent)
                    Text("Replying in \(seed.threadFolder) #\(seed.threadUid)")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                    if !seed.inReplyTo.isEmpty {
                        Text(seed.inReplyTo)
                            .vesperText(.mono, theme)
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(1)
                    }
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            VStack(alignment: .leading, spacing: 8) {
                sheetField("To", text: $toText, placeholder: "recipient@example.com")
                sheetField("Cc", text: $ccText, placeholder: "Optional Cc")
                sheetField("Bcc", text: $bccText, placeholder: "Optional Bcc")
                sheetField("Subject", text: $subject, placeholder: "Subject line")
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Message")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                TextEditor(text: $bodyText)
                    .font(.system(size: theme.pointSize(.body)))
                    .frame(minHeight: 180)
                    .scrollContentBackground(.hidden)
                    .padding(8)
                    .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            }

            HStack {
                Text("Drafts are saved as Pending Approval so you can review before saving to IMAP or sending via SMTP.")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.tertiaryText)
                Spacer()
                Button(saving ? "Creating\u{2026}" : "Create Draft") {
                    createDraft()
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving || MailComposeLogic.parseAddressList(toText).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 560)
        .background(p.background)
        .onAppear {
            if let seed {
                toText = seed.to
                subject = seed.subject
            }
        }
    }

    private func sheetField(_ label: String, text: Binding<String>, placeholder: String) -> some View {
        HStack(spacing: 10) {
            Text(label)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
                .frame(width: 52, alignment: .trailing)
            TextField(placeholder, text: text)
                .textFieldStyle(.roundedBorder)
        }
    }

    private func createDraft() {
        guard let client = context.store.client, !saving else { return }
        let toAddrs = MailComposeLogic.parseAddressList(toText)
        guard !toAddrs.isEmpty else {
            errorMessage = "At least one recipient is required."
            return
        }
        saving = true
        errorMessage = nil

        let input = MailDraftInput(
            to: toAddrs,
            cc: MailComposeLogic.parseAddressList(ccText),
            bcc: MailComposeLogic.parseAddressList(bccText),
            subject: subject.trimmingCharacters(in: .whitespacesAndNewlines),
            bodyText: bodyText,
            inReplyTo: seed?.inReplyTo ?? "",
            referencesHdr: seed?.referencesHdr ?? "",
            threadFolder: seed?.threadFolder ?? "",
            threadUid: seed?.threadUid ?? 0
        )

        Task {
            defer { saving = false }
            do {
                let created = try await client.send(MailComposeAPI.createDraft(input))
                context.showToast(
                    ToastItemModel(id: "mail.compose.created.\(created.id)", title: "Draft created", tone: .success)
                )
                onCreated(created)
                dismiss()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

import AppKit
import SwiftUI
import VesperCore

/// Native `/mail` workbench: multi-account synced mail client with live search, filter chips,
/// keyboard-first triage (`j`/`k`/`e`/`u`/`f`/`r`/`s`/`w`), Waiting-For & Snooze Radar,
/// Newsletter Digest with RFC 8058 one-click unsubscribe, Sender Screener, sanitized thread
/// reader with Library attachment saving, and human-gated outbound drafts approval.
struct MailScreen: View {
    typealias MainMode = MailNav.Selection

    @Environment(NativeScreenContext.self) var context
    @Environment(\.vesperTheme) private var theme

    // Multi-account, folders, messages, radar, newsletters, screener & drafts state
    @State var loading = true
    @State var loadingMessages = false
    @State var syncing = false
    @State var errorMessage: String? = nil

    @State var accounts: [MailAccountSummary] = []
    @State var selectedAccountId: String? = nil
    @State var providerPresets: [MailProviderPreset] = []
    @State var folders: [MailFolderSummary] = []
    @State var messages: [MailMessageItem] = []
    @State var followups: [MailFollowup] = []
    @State var newsletterDigest: MailNewsletterDigest? = nil
    @State var screenerMessages: [MailMessageItem] = []
    @State var senderDecisions: [MailSenderDecision] = []
    @State var smtpConfig: MailSMTPConfig? = nil
    @State var drafts: [MailDraft] = []

    // Navigation, search & selection
    @State var mode: MainMode = .mailbox("INBOX")
    @State var searchQuery = ""
    @State var inboxFilter: MailInboxFilter = .all
    @State var selectedMessageId: String? = nil
    @State var selectedDraftId: String? = nil

    // Pending approval strip inline expansion & editing
    @State var expandedPendingIds: Set<String> = []
    @State var pendingBodyEdits: [String: String] = [:]

    // Draft editor fields (synced to selectedDraftId)
    @State var editTo = ""
    @State var editCc = ""
    @State var editBcc = ""
    @State var editSubject = ""
    @State var editBody = ""
    @State var savingDraft = false
    @State var busyDraftIds: Set<String> = []
    @State var busyFollowupIds: Set<String> = []
    @State var busySenders: Set<String> = []

    // Thread reader state
    @State var folderInput = "INBOX"
    @State var uidInput = ""
    @State var loadingThread = false
    @State var threadError: String? = nil
    @State var currentThread: MailThreadView? = nil
    @State var savingAttachmentKeys: Set<String> = []

    // Modals & confirmations
    @State var composeReplyContext: MailReplySeed? = nil
    @State var composeSheetPresented = false
    @State var sendConfirmDraft: MailDraft?
    @State var followupSheetSeed: MailFollowupSeed? = nil
    @State var addAccountSheetPresented = false
    @State private var confirmUnsubscribeMessage: MailMessageItem?

    private var pendingDrafts: [MailDraft] {
        drafts.filter { $0.draftStatus == .pendingApproval }
    }

    var selectedMessage: MailMessageItem? {
        guard let id = selectedMessageId else { return nil }
        return messages.first { $0.id == id }
    }

    var selectedDraft: MailDraft? {
        guard let id = selectedDraftId else { return nil }
        return drafts.first { $0.id == id }
    }

    func filteredDrafts(for status: MailDraftStatus?) -> [MailDraft] {
        guard let status else { return drafts }
        return drafts.filter { $0.draftStatus == status }
    }

    var activeAccount: MailAccountSummary? {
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

    private var mailFindTexts: [String] {
        switch mode {
        case .mailbox:
            return messages.map { [$0.subject, $0.fromName, $0.fromEmail, $0.snippet].joined(separator: " ") }
        case .drafts(let status):
            return filteredDrafts(for: status).map {
                [$0.subject, $0.bodyText, $0.to.joined(separator: " ")].joined(separator: " ")
            }
        case .radar:
            return followups.map { [$0.subject, $0.displayCounterparty, $0.note].joined(separator: " ") }
        case .screener:
            return screenerMessages.map { [$0.subject, $0.fromName, $0.fromEmail, $0.snippet].joined(separator: " ") }
        case .newsletters:
            return (newsletterDigest?.groups ?? []).map {
                [$0.senderName, $0.senderEmail, $0.latestSubject].joined(separator: " ")
            }
        }
    }

    var body: some View {
        let p = theme.palette
        let currentFindTexts = mailFindTexts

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
        .onChange(of: currentFindTexts, initial: true) { _, next in
            context.find.texts = next
        }
        .onChange(of: context.find.current) { _, idx in
            guard let idx else { return }
            switch mode {
            case .mailbox:
                if idx < messages.count {
                    selectMessage(messages[idx])
                }
            case .drafts(let status):
                let list = filteredDrafts(for: status)
                if idx < list.count {
                    selectedDraftId = list[idx].id
                }
            case .radar, .screener, .newsletters:
                break
            }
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
            context.find.texts = []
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
                        approveDraft(draft, mode: "imap_draft", preferInlineBody: true)
                    } label: {
                        Label("Save to IMAP Drafts", systemImage: "tray.and.arrow.down")
                    }
                    .buttonStyle(.vesper(.approveOutline))
                    .disabled(isBusy)

                    Button {
                        prepareSendConfirmation(draft, preferInlineBody: true)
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
                            approveDraft(draft, mode: "imap_draft", preferInlineBody: false)
                        } label: {
                            Label("Save to IMAP Drafts", systemImage: "tray.and.arrow.down")
                        }
                        .buttonStyle(.vesper(.approveOutline))
                        .disabled(isBusy)

                        Button {
                            prepareSendConfirmation(draft, preferInlineBody: false)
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
}

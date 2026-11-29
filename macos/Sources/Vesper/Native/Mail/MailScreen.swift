import AppKit
import SwiftUI
import VesperCore

/// Native `/mail` workbench: sanitized email thread reader with attachment Library saving,
/// Mail Butler triage browser, gated outbound compose/reply composer, and prominent human-approval
/// strip for persona-proposed drafts.
struct MailScreen: View {
    enum MainMode: Hashable {
        case mailbox(String)
        case drafts(MailDraftStatus?)
    }

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    // Account, SMTP, triage log & drafts state
    @State private var loading = true
    @State private var errorMessage: String?
    @State private var mailAccount: API.MailAccount?
    @State private var mailConfigured = false
    @State private var smtpConfig: MailSMTPConfig?
    @State private var triageEntries: [API.MailTriageLogEntry] = []
    @State private var drafts: [MailDraft] = []

    // Navigation & selection
    @State private var mode: MainMode = .mailbox("INBOX")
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

    private var pendingDrafts: [MailDraft] {
        drafts.filter { $0.draftStatus == .pendingApproval }
    }

    private var mailboxes: [String] {
        var ordered = ["INBOX", "Drafts", "Sent"]
        var seen = Set(ordered.map { $0.lowercased() })
        if let acct = mailAccount {
            let extras = [acct.defaultFolder] + acct.allowedFolders
            for folder in extras {
                let trimmed = folder.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !trimmed.isEmpty else { continue }
                if seen.insert(trimmed.lowercased()).inserted {
                    ordered.append(trimmed)
                }
            }
        }
        return ordered
    }

    private func filteredDrafts(for status: MailDraftStatus?) -> [MailDraft] {
        guard let status else { return drafts }
        return drafts.filter { $0.draftStatus == status }
    }

    private var selectedDraft: MailDraft? {
        guard let id = selectedDraftId else { return nil }
        return drafts.first { $0.id == id }
    }

    private func filteredTriageEntries(for mailbox: String) -> [API.MailTriageLogEntry] {
        if mailbox.caseInsensitiveCompare("INBOX") == .orderedSame {
            return triageEntries
        }
        return triageEntries.filter { entry in
            entry.targetFolder.caseInsensitiveCompare(mailbox) == .orderedSame
                || entry.sourceFolder.caseInsensitiveCompare(mailbox) == .orderedSame
        }
    }

    var body: some View {
        let p = theme.palette

        VStack(spacing: 0) {
            topBar
            Divider().overlay(p.border)

            if !pendingDrafts.isEmpty {
                pendingApprovalStrip
                Divider().overlay(p.border)
            }

            if loading && drafts.isEmpty && triageEntries.isEmpty && mailAccount == nil {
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
                HStack(spacing: 0) {
                    sidebarPane
                        .frame(width: 248)
                    Divider().overlay(p.border)
                    mainDetailPane
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        }
        .background(p.background)
        .task {
            await reloadAll()
        }
        .onChange(of: mailAccount?.email) { _, _ in
            updateChrome()
        }
        .onChange(of: pendingDrafts.count) { _, _ in
            updateChrome()
        }
        .onChange(of: selectedDraftId) { _, _ in
            syncEditorFromSelectedDraft()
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
    }

    // MARK: - Top Bar

    private var topBar: some View {
        let p = theme.palette
        return HStack(spacing: 12) {
            HStack(spacing: 8) {
                Image(systemName: "envelope.fill")
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundStyle(p.accent)
                Text("Mail")
                    .vesperText(.title, theme)
                if let acct = mailAccount {
                    Text(acct.email)
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                    TonePill(
                        label: acct.enabled ? (acct.dryRun ? "Dry-Run" : "Active") : "Paused",
                        tone: acct.enabled ? (acct.dryRun ? "review" : "done") : "neutral"
                    )
                } else if !loading && !mailConfigured {
                    TonePill(label: "Not Configured", tone: "neutral")
                }
            }

            if !pendingDrafts.isEmpty {
                Button {
                    mode = .drafts(.pendingApproval)
                    if selectedDraftId == nil {
                        selectedDraftId = pendingDrafts.first?.id
                    }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "exclamationmark.bubble.fill")
                            .font(.system(size: 11))
                        Text("\(pendingDrafts.count) Pending Approval")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    }
                    .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                    .padding(.horizontal, 9)
                    .padding(.vertical, 4)
                    .background(
                        theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.14)),
                        in: Capsule()
                    )
                }
                .buttonStyle(.plain)
            }

            Spacer()

            Button {
                composeReplyContext = nil
                composeSheetPresented = true
            } label: {
                Label("Compose", systemImage: "square.and.pencil")
            }
            .buttonStyle(.vesper(.primary))

            Button {
                Task { await reloadAll() }
            } label: {
                Image(systemName: "arrow.clockwise")
            }
            .buttonStyle(.vesper())
            .help("Refresh mail and drafts")

            Button {
                context.navigate("/settings?section=mail")
            } label: {
                Label("Mail Butler Settings", systemImage: "gearshape")
            }
            .buttonStyle(.vesper())
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 12)
        .background(p.surface)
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
                Text("Personas can only propose drafts — nothing is ever sent without your confirmation.")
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

    // MARK: - Left Sidebar

    private var sidebarPane: some View {
        let p = theme.palette
        return ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("MAILBOXES")
                        .font(.system(size: 10, weight: .semibold, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                        .padding(.horizontal, 10)
                        .padding(.bottom, 2)

                    ForEach(mailboxes, id: \.self) { folder in
                        let selected = (mode == .mailbox(folder))
                        let count = filteredTriageEntries(for: folder).count
                        sidebarRow(
                            title: folder,
                            icon: mailboxIcon(folder),
                            badgeCount: count > 0 ? count : nil,
                            badgeTone: "neutral",
                            selected: selected
                        ) {
                            mode = .mailbox(folder)
                            folderInput = folder
                        }
                    }
                }

                Divider().overlay(p.border).padding(.horizontal, 8)

                VStack(alignment: .leading, spacing: 4) {
                    Text("DRAFTS")
                        .font(.system(size: 10, weight: .semibold, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                        .padding(.horizontal, 10)
                        .padding(.bottom, 2)

                    sidebarRow(
                        title: "All Drafts",
                        icon: "doc.text",
                        badgeCount: drafts.isEmpty ? nil : drafts.count,
                        badgeTone: "neutral",
                        selected: mode == .drafts(nil)
                    ) {
                        selectDraftsMode(nil)
                    }

                    ForEach(MailDraftStatus.allCases, id: \.self) { status in
                        let count = filteredDrafts(for: status).count
                        sidebarRow(
                            title: status.label,
                            icon: draftStatusIcon(status),
                            badgeCount: count > 0 ? count : nil,
                            badgeTone: status == .pendingApproval ? "human" : "neutral",
                            selected: mode == .drafts(status)
                        ) {
                            selectDraftsMode(status)
                        }
                    }
                }

                if let smtp = smtpConfig, !smtp.effectiveHost.isEmpty {
                    Divider().overlay(p.border).padding(.horizontal, 8)
                    VStack(alignment: .leading, spacing: 4) {
                        Text("OUTBOUND SMTP")
                            .font(.system(size: 10, weight: .semibold, design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                        Text("\(smtp.effectiveHost):\(smtp.effectivePort)")
                            .vesperText(.mono, theme)
                            .foregroundStyle(p.secondaryText)
                            .lineLimit(1)
                    }
                    .padding(.horizontal, 10)
                }
            }
            .padding(.vertical, 14)
            .padding(.horizontal, 8)
        }
        .background(p.surface)
    }

    private func sidebarRow(
        title: String,
        icon: String,
        badgeCount: Int?,
        badgeTone: String,
        selected: Bool,
        action: @escaping () -> Void
    ) -> some View {
        let p = theme.palette
        return Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: icon)
                    .font(.system(size: 12))
                    .foregroundStyle(selected ? p.accent : p.secondaryText)
                    .frame(width: 16)
                Text(title)
                    .font(.system(size: theme.pointSize(.body), weight: selected ? .semibold : .regular))
                    .foregroundStyle(selected ? p.text : p.secondaryText)
                    .lineLimit(1)
                Spacer()
                if let badgeCount {
                    Text("\(badgeCount)")
                        .font(.system(size: 10, weight: .semibold, design: .monospaced))
                        .foregroundStyle(
                            badgeTone == "human"
                                ? theme.swiftUIColor("pill-human-fg", fallback: .orange)
                                : p.secondaryText
                        )
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1)
                        .background(
                            badgeTone == "human"
                                ? theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.14))
                                : p.border.opacity(0.5),
                            in: Capsule()
                        )
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(selected ? p.selected : Color.clear, in: RoundedRectangle(cornerRadius: 7))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    // MARK: - Main Detail Pane

    @ViewBuilder
    private var mainDetailPane: some View {
        switch mode {
        case .drafts(let statusFilter):
            draftsWorkbench(statusFilter: statusFilter)
        case .mailbox(let mailbox):
            mailboxAndThreadWorkbench(mailbox: mailbox)
        }
    }

    // MARK: - Drafts Workbench

    private func draftsWorkbench(statusFilter: MailDraftStatus?) -> some View {
        let p = theme.palette
        let items = filteredDrafts(for: statusFilter)

        return HStack(spacing: 0) {
            // Drafts list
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

            // Draft editor detail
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

    // MARK: - Mailbox Triage & Sanitized Thread Reader

    private func mailboxAndThreadWorkbench(mailbox: String) -> some View {
        let p = theme.palette
        let entries = filteredTriageEntries(for: mailbox)

        return HStack(spacing: 0) {
            // Left list: Folder/UID opener + recent Mail Butler triage entries
            VStack(alignment: .leading, spacing: 0) {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Open Thread by Folder & UID")
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(p.secondaryText)

                    HStack(spacing: 6) {
                        TextField("Folder", text: $folderInput)
                            .textFieldStyle(.roundedBorder)
                            .frame(maxWidth: .infinity)
                        TextField("UID", text: $uidInput)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 78)
                        Button("Read") {
                            if let uid = Int(uidInput.trimmingCharacters(in: .whitespacesAndNewlines)), uid > 0 {
                                let targetFolder = folderInput.trimmingCharacters(in: .whitespacesAndNewlines)
                                Task { await loadThread(folder: targetFolder.isEmpty ? "INBOX" : targetFolder, uid: uid) }
                            }
                        }
                        .buttonStyle(.vesper(.primary))
                        .disabled(loadingThread || (Int(uidInput.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0) <= 0)
                    }
                }
                .padding(12)
                .background(p.surface)

                Divider().overlay(p.border)

                HStack {
                    Text("Recent Mail (\(mailbox))")
                        .vesperText(.heading, theme)
                    Spacer()
                    Text("\(entries.count)")
                        .vesperText(.small, theme)
                        .monospacedDigit()
                        .foregroundStyle(p.tertiaryText)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)

                Divider().overlay(p.border)

                if entries.isEmpty {
                    VStack(spacing: 8) {
                        Image(systemName: "tray")
                            .font(.system(size: 22))
                            .foregroundStyle(p.tertiaryText)
                        Text("No recent triage entries")
                            .vesperText(.body, theme)
                            .foregroundStyle(p.secondaryText)
                        Text("Enter a folder and IMAP UID above to read any thread directly, or enable Mail Butler in Settings.")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.tertiaryText)
                            .multilineTextAlignment(.center)
                    }
                    .padding(20)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 6) {
                            ForEach(entries, id: \.id) { entry in
                                triageEntryRow(entry)
                            }
                        }
                        .padding(10)
                    }
                }
            }
            .frame(width: 330)
            .background(p.background)

            Divider().overlay(p.border)

            // Right detail: Sanitized Thread Reader
            threadReaderPane
        }
    }

    private func triageEntryRow(_ entry: API.MailTriageLogEntry) -> some View {
        let p = theme.palette
        let effectiveFolder = (entry.action == .move && !entry.dryRun && !entry.targetFolder.isEmpty)
            ? entry.targetFolder
            : (entry.sourceFolder.isEmpty ? "INBOX" : entry.sourceFolder)
        let isSelected = currentThread?.targetUid == entry.imapUid
            && currentThread?.folder.caseInsensitiveCompare(effectiveFolder) == .orderedSame
        let sender = entry.fromName.isEmpty ? entry.fromEmail : entry.fromName

        return Button {
            folderInput = effectiveFolder
            uidInput = String(entry.imapUid)
            Task { await loadThread(folder: effectiveFolder, uid: entry.imapUid) }
        } label: {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(sender.isEmpty ? "Unknown sender" : sender)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    Spacer()
                    Text("#\(entry.imapUid)")
                        .font(.system(size: 10, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                }
                Text(entry.subject.isEmpty ? "(No subject)" : entry.subject)
                    .vesperText(.small, theme)
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                HStack(spacing: 6) {
                    TonePill(
                        label: entry.action == .move ? "Moved \u{2192} \(entry.targetFolder)" : "Kept",
                        tone: entry.action == .move ? "review" : "done"
                    )
                    if entry.dryRun {
                        TonePill(label: "Dry-Run", tone: "neutral")
                    }
                    Spacer()
                    if !entry.createdAt.isEmpty {
                        Text(APIDate.timeline(entry.createdAt))
                            .font(.system(size: 10))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
            }
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(isSelected ? p.selected : p.surface, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(isSelected ? p.accent.opacity(0.6) : p.border))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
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
                    // Thread header
                    HStack(alignment: .top, spacing: 12) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(thread.subject.isEmpty ? "(No subject)" : thread.subject)
                                .vesperText(.title, theme)
                            HStack(spacing: 8) {
                                TonePill(label: thread.folder, tone: "neutral")
                                Text("\(thread.messages.count) message\(thread.messages.count == 1 ? "" : "s")")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(p.secondaryText)
                                Text("Target UID #\(thread.targetUid)")
                                    .vesperText(.mono, theme)
                                    .foregroundStyle(p.tertiaryText)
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
                Text("Select a message or enter a Folder & UID")
                    .vesperText(.heading, theme)
                Text("Emails are decoded server-side and displayed as sanitized plain text with safe attachment downloads and one-click Library saving.")
                    .vesperText(.body, theme)
                    .foregroundStyle(p.secondaryText)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 420)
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

    // MARK: - Data Loading & Actions

    private func updateChrome() {
        let subtitle: String? = {
            if let email = mailAccount?.email, !email.isEmpty {
                return pendingDrafts.isEmpty ? email : "\(email) \u{00B7} \(pendingDrafts.count) pending"
            }
            return nil
        }()
        context.chrome = NativeChrome(title: "Mail", subtitle: subtitle)
    }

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

    private func reloadAll() async {
        loading = true
        errorMessage = nil
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            loading = false
            return
        }
        do {
            async let acctResp = client.send(API.getMailAccount())
            async let draftsResp = client.send(MailComposeAPI.listDrafts(limit: 200))
            async let logResp = try? client.send(API.listMailTriageLog(limit: 50))
            async let smtpResp = try? client.send(MailComposeAPI.getSMTPConfig())

            let (loadedAcct, loadedDrafts, loadedLog, loadedSMTP) = try await (acctResp, draftsResp, logResp, smtpResp)
            mailConfigured = loadedAcct.configured
            mailAccount = loadedAcct.account?.value
            drafts = loadedDrafts.drafts
            triageEntries = loadedLog?.entries ?? []
            smtpConfig = loadedSMTP

            if selectedDraftId == nil {
                selectedDraftId = loadedDrafts.drafts.first?.id
            }
            syncEditorFromSelectedDraft()
            updateChrome()
            loading = false
        } catch is CancellationError {
            return
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            loading = false
        }
    }

    private func reloadDrafts() async {
        guard let client = context.store.client else { return }
        if let res = try? await client.send(MailComposeAPI.listDrafts(limit: 200)) {
            drafts = res.drafts
            if let id = selectedDraftId, !drafts.contains(where: { $0.id == id }) {
                selectedDraftId = drafts.first?.id
            }
            syncEditorFromSelectedDraft()
            updateChrome()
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
        updateChrome()
    }

    private func mailboxIcon(_ name: String) -> String {
        switch name.lowercased() {
        case "inbox": return "tray"
        case "drafts": return "doc.text"
        case "sent": return "paperplane"
        case "trash", "deleted messages": return "trash"
        case "junk", "spam": return "exclamationmark.octagon"
        default: return "folder"
        }
    }

    private func draftStatusIcon(_ status: MailDraftStatus) -> String {
        switch status {
        case .pendingApproval: return "clock.badge.exclamationmark"
        case .savedToImap: return "tray.and.arrow.down"
        case .sent: return "checkmark.circle"
        case .rejected: return "xmark.circle"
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

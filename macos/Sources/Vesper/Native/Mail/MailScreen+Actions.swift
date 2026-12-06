import AppKit
import SwiftUI
import VesperCore

extension MailScreen {
    // MARK: - Keyboard-First Triage Shortcuts

    func handleKeyPress(_ keyPress: KeyPress) -> KeyPress.Result {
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

    func handleCommand(_ command: NativeCommand) {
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

    // MARK: - Data Loading & Sync

    func reloadAll() async {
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

    func reloadFolders() async {
        guard let client = context.store.client else { return }
        if let res = try? await client.send(MailClientAPI.listFolders(accountId: selectedAccountId)) {
            folders = res.folders
        }
    }

    func reloadMessages() async {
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

    func reloadFollowups() async {
        guard let client = context.store.client else { return }
        if let res = try? await client.send(MailClientAPI.listFollowups(limit: 100)) {
            followups = res.followups
        }
    }

    func reloadNewsletters() async {
        guard let client = context.store.client else { return }
        if let res = try? await client.send(MailClientAPI.newsletterDigest(limit: 100)) {
            newsletterDigest = res
        }
    }

    func reloadScreener() async {
        guard let client = context.store.client else { return }
        async let msgs = try? client.send(MailClientAPI.listMessages(accountId: selectedAccountId, screener: true, limit: 60))
        async let decs = try? client.send(MailClientAPI.listSenderDecisions())
        let (loadedMsgs, loadedDecs) = await (msgs, decs)
        if let loadedMsgs { screenerMessages = loadedMsgs.messages }
        if let loadedDecs { senderDecisions = loadedDecs.senders }
    }

    func reloadDrafts() async {
        guard let client = context.store.client else { return }
        if let res = try? await client.send(MailComposeAPI.listDrafts(limit: 200)) {
            drafts = res.drafts
            if let id = selectedDraftId, !drafts.contains(where: { $0.id == id }) {
                selectedDraftId = drafts.first?.id
            }
            syncEditorFromSelectedDraft()
        }
    }

    func syncActiveAccount() async {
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

    func selectMessage(_ msg: MailMessageItem) {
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

    func openMessageInInbox(_ msg: MailMessageItem) {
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

    func openThreadFromFollowup(_ followup: MailFollowup) {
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

    func toggleRead(_ msg: MailMessageItem) {
        patchMessageState(msg, patch: MailMessageStatePatch(seen: !msg.seen))
    }

    func toggleFlag(_ msg: MailMessageItem) {
        patchMessageState(msg, patch: MailMessageStatePatch(flagged: !msg.flagged))
    }

    func archiveMessage(_ msg: MailMessageItem) {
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

    func loadThread(folder: String, uid: Int) async {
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

    func openFollowupSheet(for msg: MailMessageItem, kind: String) {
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

    func openFollowupSheet(for msg: MailThreadMessage, kind: String) {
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

    func createFollowup(seed: MailFollowupSeed, kind: String, dueDate: Date, note: String) {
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

    func rescheduleFollowup(_ followup: MailFollowup, to newDate: Date) {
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

    func updateFollowupStatus(_ followup: MailFollowup, status: String) {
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

    func executeUnsubscribe(senderEmail: String, url: String, postHeader: String) {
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

    func setSenderDecision(email: String, decision: String) {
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

    func syncEditorFromSelectedDraft() {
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

    func openReply(to message: MailThreadMessage) {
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

    func saveAttachmentToLibrary(_ att: MailAttachmentPart, folder: String, uid: Int) {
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

    func saveSelectedDraft(_ draft: MailDraft) {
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

    func saveInlinePendingEdit(_ draft: MailDraft, bodyText: String) {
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
                pendingBodyEdits.removeValue(forKey: updated.id)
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

    /// Flushes any dirty composer or inline edits for `draft` before presenting the final SMTP send
    /// confirmation alert, so the alert displays the saved recipients/subject and SMTP never sends
    /// stale draft content. Aborts and shows an error toast if saving fails.
    func prepareSendConfirmation(_ draft: MailDraft, preferInlineBody: Bool = false) {
        let pendingInput = pendingDraftUpdateInput(for: draft, preferInlineBody: preferInlineBody)
        guard let pendingInput else {
            sendConfirmDraft = draft
            return
        }
        guard let client = context.store.client, !busyDraftIds.contains(draft.id) else { return }
        busyDraftIds.insert(draft.id)

        Task {
            defer { busyDraftIds.remove(draft.id) }
            do {
                let saved = try await client.send(MailComposeAPI.updateDraft(id: draft.id, pendingInput))
                replaceDraft(saved)
                pendingBodyEdits.removeValue(forKey: saved.id)
                sendConfirmDraft = saved
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "mail.draft.flush.err",
                        title: "Couldn\u{2019}t save draft changes",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    func approveDraft(_ draft: MailDraft, mode: String, preferInlineBody: Bool = false) {
        guard let client = context.store.client else { return }
        let pendingInput = pendingDraftUpdateInput(for: draft, preferInlineBody: preferInlineBody)
        busyDraftIds.insert(draft.id)

        Task {
            defer { busyDraftIds.remove(draft.id) }
            do {
                var targetDraft = draft
                if let pendingInput {
                    let saved = try await client.send(MailComposeAPI.updateDraft(id: draft.id, pendingInput))
                    replaceDraft(saved)
                    pendingBodyEdits.removeValue(forKey: saved.id)
                    targetDraft = saved
                }
                let updated = try await client.send(MailComposeAPI.approveDraft(id: targetDraft.id, mode: mode))
                replaceDraft(updated)
                expandedPendingIds.remove(updated.id)
                pendingBodyEdits.removeValue(forKey: updated.id)
                context.showToast(
                    ToastItemModel(
                        id: "mail.draft.approve.\(updated.id)",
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

    private func pendingDraftUpdateInput(for draft: MailDraft, preferInlineBody: Bool) -> MailDraftInput? {
        MailDraftDirtyFlush.pendingUpdateInput(
            for: draft,
            selectedDraftId: selectedDraftId,
            editorFields: MailDraftDirtyFlush.EditorFields(
                to: editTo,
                cc: editCc,
                bcc: editBcc,
                subject: editSubject,
                bodyText: editBody
            ),
            pendingBodyEdit: pendingBodyEdits[draft.id],
            preferInlineBody: preferInlineBody
        )
    }

    func rejectDraft(_ draft: MailDraft) {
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

    func deleteDraft(_ draft: MailDraft) {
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

/// Pure dirty-edit detection and payload builder for `MailScreen` drafts, ensuring unsaved composer
/// fields or inline pending-strip body edits are flushed before SMTP confirmation or IMAP approval.
enum MailDraftDirtyFlush {
    struct EditorFields: Equatable, Sendable {
        let to: String
        let cc: String
        let bcc: String
        let subject: String
        let bodyText: String
    }

    static func pendingUpdateInput(
        for draft: MailDraft,
        selectedDraftId: String?,
        editorFields: EditorFields?,
        pendingBodyEdit: String?,
        preferInlineBody: Bool = false
    ) -> MailDraftInput? {
        if selectedDraftId == draft.id, let fields = editorFields {
            let parsedTo = MailComposeLogic.parseAddressList(fields.to)
            let parsedCc = MailComposeLogic.parseAddressList(fields.cc)
            let parsedBcc = MailComposeLogic.parseAddressList(fields.bcc)
            let effectiveBody: String
            if preferInlineBody, let inlineBody = pendingBodyEdit, inlineBody != draft.bodyText {
                effectiveBody = inlineBody
            } else {
                effectiveBody = fields.bodyText
            }
            let isDirty =
                parsedTo != draft.to ||
                parsedCc != draft.cc ||
                parsedBcc != draft.bcc ||
                fields.subject != draft.subject ||
                effectiveBody != draft.bodyText
            if isDirty {
                return MailDraftInput(
                    sessionId: draft.sessionId,
                    personaId: draft.personaId,
                    to: parsedTo,
                    cc: parsedCc,
                    bcc: parsedBcc,
                    subject: fields.subject,
                    bodyText: effectiveBody,
                    inReplyTo: draft.inReplyTo,
                    referencesHdr: draft.referencesHdr,
                    threadFolder: draft.threadFolder,
                    threadUid: draft.threadUid,
                    reason: draft.reason
                )
            }
        }

        if let inlineBody = pendingBodyEdit, inlineBody != draft.bodyText {
            return MailDraftInput(
                sessionId: draft.sessionId,
                personaId: draft.personaId,
                to: draft.to,
                cc: draft.cc,
                bcc: draft.bcc,
                subject: draft.subject,
                bodyText: inlineBody,
                inReplyTo: draft.inReplyTo,
                referencesHdr: draft.referencesHdr,
                threadFolder: draft.threadFolder,
                threadUid: draft.threadUid,
                reason: draft.reason
            )
        }

        return nil
    }
}

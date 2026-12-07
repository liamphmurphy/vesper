import SwiftUI
import VesperCore

struct SettingsMailPane: View {
    let aux: AuxWindows

    @State private var loaded = false
    @State private var enabled = false
    @State private var dryRun = true
    @State private var email = ""
    @State private var password = ""
    @State private var imapHost = "imap.mail.me.com"
    @State private var imapPort = "993"
    @State private var smtpHost = ""
    @State private var smtpPort = "587"
    @State private var smtpEffectiveHint = "smtp.mail.me.com:587"
    @State private var carddavUrl = "https://contacts.icloud.com/"
    @State private var defaultFolder = "Low Priority"
    @State private var allowedFoldersText = "Low Priority, Newsletters, Receipts"
    @State private var pinnedModel = ""
    @State private var pollIntervalSeconds = "60"
    @State private var triagePolicy = ""
    @State private var defaultPolicyHint = ""

    @State private var newRuleName = ""
    @State private var newRuleField = API.NewMailRule.MatchField.fromDomain
    @State private var newRuleValue = ""
    @State private var newRuleAction = API.NewMailRule.Action.move
    @State private var newRuleFolder = "Low Priority"

    @State private var busy = false
    @State private var statusMessage: String?
    @State private var errorMessage: String?
    @State private var testSummary: String?

    @State private var connectedAccounts: [MailAccountSummary] = []
    @State private var providerPresets: [MailProviderPreset] = []
    @State private var syncingAccountId: String?
    @State private var addAccountSheetPresented = false

    private var store: QueryStore? { aux.store }

    var body: some View {
        let acctEntry = store?.entry(API.getMailAccount())
        let rulesEntry = store?.entry(API.listMailRules())
        let logEntry = store?.entry(API.listMailTriageLog(limit: 40))

        let resp = acctEntry?.data
        let acct = resp?.account?.value
        let rules = rulesEntry?.data?.rules ?? []
        let logEntries = logEntry?.data?.entries ?? []

        SettingsScrollContainer {
            SettingsPaneHeader(
                "Mail Butler",
                subtitle: "Opt-in background IMAP/CardDAV organizer for iCloud Mail. Keeps Apple Contacts and important notices in Inbox, files noise into folders synced to Apple Mail, and uses an idle VM with your default persona's fast model for unknown senders."
            ) {
                Button(busy ? "Saving…" : "Save") {
                    Task { await saveAccount() }
                }
                .buttonStyle(.borderedProminent)
                .disabled(busy || email.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }

            if let errorMessage {
                SettingsBanner(tone: .blocked, title: "Mail Butler error", message: errorMessage)
            }
            if let statusMessage {
                SettingsBanner(tone: .done, title: statusMessage)
            }
            if let testSummary {
                SettingsBanner(tone: .done, title: "Connection test", message: testSummary)
            }

            SettingsCard("Connected Mail Accounts") {
                HStack {
                    Text("Connect multiple iCloud, Fastmail, Gmail (OAuth2), JMAP, or custom IMAP accounts for background mail sync and chat tools.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Spacer()
                    Button {
                        addAccountSheetPresented = true
                    } label: {
                        Label("Add Account", systemImage: "plus")
                    }
                    .controlSize(.small)
                    .disabled(busy)
                }

                if connectedAccounts.isEmpty {
                    Text("No connected accounts yet. Click Add Account to configure iCloud, Fastmail, Gmail, JMAP, or IMAP.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .padding(.top, 2)
                } else {
                    ForEach(connectedAccounts) { item in
                        HStack(alignment: .center, spacing: 10) {
                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 6) {
                                    Text(item.effectiveDisplayName)
                                        .font(.callout.weight(.medium))
                                    Text(item.providerLabel.uppercased())
                                        .font(.caption2.weight(.semibold))
                                        .padding(.horizontal, 5)
                                        .padding(.vertical, 1)
                                        .background(Color.secondary.opacity(0.15), in: Capsule())
                                    if item.isPrimary {
                                        Text("PRIMARY")
                                            .font(.caption2.weight(.semibold))
                                            .padding(.horizontal, 5)
                                            .padding(.vertical, 1)
                                            .background(Color.green.opacity(0.2), in: Capsule())
                                    }
                                    if item.dryRun {
                                        Text("DRY RUN")
                                            .font(.caption2.weight(.semibold))
                                            .padding(.horizontal, 5)
                                            .padding(.vertical, 1)
                                            .background(Color.orange.opacity(0.2), in: Capsule())
                                    }
                                }
                                HStack(spacing: 8) {
                                    Text(item.email)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                    if let synced = item.lastInboxSyncAt, !synced.isEmpty {
                                        Text("\u{00B7} Synced \(APIDate.shortAgo(synced))")
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                    }
                                }
                                if !item.lastError.isEmpty {
                                    Text(item.lastError)
                                        .font(.caption)
                                        .foregroundStyle(.red)
                                        .lineLimit(2)
                                }
                            }

                            Spacer()

                            Button(syncingAccountId == item.id ? "Syncing\u{2026}" : "Sync Now") {
                                Task { await syncConnectedAccount(item) }
                            }
                            .controlSize(.small)
                            .disabled(busy || syncingAccountId != nil)

                            if !item.isPrimary {
                                Button("Set Primary") {
                                    Task { await setPrimaryConnectedAccount(item) }
                                }
                                .controlSize(.small)
                                .disabled(busy)
                            }

                            Button(role: .destructive) {
                                Task { await deleteConnectedAccount(item) }
                            } label: {
                                Image(systemName: "trash")
                            }
                            .buttonStyle(.borderless)
                            .disabled(busy)
                        }
                        .padding(.vertical, 4)
                        if item.id != connectedAccounts.last?.id {
                            Divider()
                        }
                    }
                }
            }

            SettingsCard("Status & Safety (Opt-in)") {
                Toggle(isOn: $enabled) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Enable Mail Butler")
                        Text("Off by default. When enabled, Vesper polls INBOX, syncs Apple Contacts over CardDAV, and exposes mail_* tools in chat.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
                Toggle(isOn: $dryRun) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Dry-Run Mode")
                        Text("Logs every decision without moving messages in IMAP. Recommended for your first day.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }

                if let acct {
                    Divider()
                    HStack(spacing: 16) {
                        Label("\(acct.contactsCount) Apple Contacts synced", systemImage: "person.2")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Label("\(acct.pendingTriageCount) queued for idle VM", systemImage: "tray.full")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    if !acct.lastError.isEmpty {
                        Text("Last sync error: \(acct.lastError)")
                            .font(.caption)
                            .foregroundStyle(.red)
                    }
                }
            }

            SettingsCard("iCloud Account") {
                LabeledContent("Apple ID / iCloud Email") {
                    TextField("you@icloud.com", text: $email)
                        .textFieldStyle(.roundedBorder)
                }
                LabeledContent("App-Specific Password") {
                    SecureField(
                        acct == nil ? "xxxx-xxxx-xxxx-xxxx" : "Leave blank to keep stored password",
                        text: $password
                    )
                    .textFieldStyle(.roundedBorder)
                }
                Text("Generate at appleid.apple.com → Sign-In and Security → App-Specific Passwords. Stored encrypted at rest (AES-256-GCM) and never shared with VMs.")
                    .font(.caption)
                    .foregroundStyle(.secondary)

                DisclosureGroup("Server settings (iCloud defaults)") {
                    VStack(alignment: .leading, spacing: 8) {
                        LabeledContent("IMAP Host") {
                            TextField("imap.mail.me.com", text: $imapHost)
                                .textFieldStyle(.roundedBorder)
                        }
                        LabeledContent("IMAP Port") {
                            TextField("993", text: $imapPort)
                                .textFieldStyle(.roundedBorder)
                                .frame(width: 90)
                        }
                        LabeledContent("SMTP Host (optional)") {
                            TextField(smtpEffectiveHint, text: $smtpHost)
                                .textFieldStyle(.roundedBorder)
                        }
                        LabeledContent("SMTP Port") {
                            TextField("587", text: $smtpPort)
                                .textFieldStyle(.roundedBorder)
                                .frame(width: 90)
                        }
                        LabeledContent("CardDAV URL") {
                            TextField("https://contacts.icloud.com/", text: $carddavUrl)
                                .textFieldStyle(.roundedBorder)
                        }
                        LabeledContent("Poll Interval (seconds)") {
                            TextField("60", text: $pollIntervalSeconds)
                                .textFieldStyle(.roundedBorder)
                                .frame(width: 90)
                        }
                    }
                    .padding(.top, 6)
                }

                if acct != nil {
                    HStack(spacing: 10) {
                        Button("Test Connection") {
                            Task { await testConnection() }
                        }
                        .disabled(busy)

                        Button("Sync Contacts Now") {
                            Task { await syncContacts() }
                        }
                        .disabled(busy)

                        Spacer()

                        Button("Remove Account", role: .destructive) {
                            Task { await deleteAccount() }
                        }
                        .disabled(busy)
                    }
                    .padding(.top, 4)
                }
            }

            SettingsCard("Folders, Model & Triage Policy") {
                LabeledContent("Default Non-Important Folder") {
                    TextField("Low Priority", text: $defaultFolder)
                        .textFieldStyle(.roundedBorder)
                }
                LabeledContent("Allowed Target Folders") {
                    TextField("Low Priority, Newsletters, Receipts", text: $allowedFoldersText)
                        .textFieldStyle(.roundedBorder)
                }
                LabeledContent("Pinned Fast Model (optional)") {
                    TextField("Auto-pick from default persona", text: $pinnedModel)
                        .textFieldStyle(.roundedBorder)
                }
                Text("Leave blank to auto-pick the fast model for your default persona's harness, or pin a specific model ID.")
                    .font(.caption)
                    .foregroundStyle(.secondary)

                HStack {
                    Text("Plain-English Triage Policy")
                        .font(.subheadline.weight(.medium))
                    Spacer()
                    if !defaultPolicyHint.isEmpty {
                        Button("Use Default") {
                            triagePolicy = defaultPolicyHint
                        }
                        .font(.caption)
                    }
                }
                .padding(.top, 4)

                TextEditor(text: $triagePolicy)
                    .font(.system(.callout, design: .monospaced))
                    .frame(minHeight: 110)
                    .overlay(
                        RoundedRectangle(cornerRadius: 6)
                            .stroke(Color.secondary.opacity(0.25), lineWidth: 1)
                    )
            }

            if acct != nil {
                SettingsCard("Deterministic Rules (Checked Before LLM)") {
                    HStack(spacing: 8) {
                        Picker("", selection: $newRuleField) {
                            Text("From email").tag(API.NewMailRule.MatchField.fromEmail)
                            Text("From domain").tag(API.NewMailRule.MatchField.fromDomain)
                            Text("Subject").tag(API.NewMailRule.MatchField.subject)
                            Text("List-Id").tag(API.NewMailRule.MatchField.listId)
                        }
                        .labelsHidden()
                        .frame(width: 120)

                        TextField("e.g. substack.com", text: $newRuleValue)
                            .textFieldStyle(.roundedBorder)

                        Picker("", selection: $newRuleAction) {
                            Text("Move").tag(API.NewMailRule.Action.move)
                            Text("Keep").tag(API.NewMailRule.Action.keep)
                        }
                        .labelsHidden()
                        .frame(width: 80)

                        if newRuleAction == .move {
                            TextField("Folder", text: $newRuleFolder)
                                .textFieldStyle(.roundedBorder)
                                .frame(width: 130)
                        }

                        Button("Add") {
                            Task { await createRule() }
                        }
                        .disabled(busy || newRuleValue.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }

                    if rules.isEmpty {
                        Text("No explicit rules yet. Anyone in Apple Contacts is automatically kept in INBOX.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(rules, id: \.id) { rule in
                            HStack {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(rule.name.isEmpty ? "\(rule.matchField.rawValue): \(rule.matchValue)" : rule.name)
                                        .font(.callout.weight(.medium))
                                    Text("\(rule.matchField.rawValue) = \(rule.matchValue) → \(rule.action.rawValue)\(rule.targetFolder.isEmpty ? "" : " (\(rule.targetFolder))")")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                                Spacer()
                                Button(role: .destructive) {
                                    Task { await deleteRule(rule.id) }
                                } label: {
                                    Image(systemName: "trash")
                                }
                                .buttonStyle(.borderless)
                                .disabled(busy)
                            }
                            .padding(.vertical, 2)
                        }
                    }
                }

                SettingsCard("Recent Triage Log") {
                    if logEntries.isEmpty {
                        Text("No triage activity recorded yet.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(logEntries, id: \.id) { entry in
                            HStack(alignment: .top, spacing: 10) {
                                VStack(alignment: .leading, spacing: 3) {
                                    HStack(spacing: 6) {
                                        Text(entry.subject.isEmpty ? "(No subject)" : entry.subject)
                                            .font(.callout.weight(.medium))
                                            .lineLimit(1)
                                        Text(entry.tier.rawValue.uppercased())
                                            .font(.caption2.weight(.semibold))
                                            .padding(.horizontal, 5)
                                            .padding(.vertical, 1)
                                            .background(Color.secondary.opacity(0.15), in: Capsule())
                                        if entry.dryRun {
                                            Text("DRY RUN")
                                                .font(.caption2.weight(.semibold))
                                                .padding(.horizontal, 5)
                                                .padding(.vertical, 1)
                                                .background(Color.orange.opacity(0.2), in: Capsule())
                                        }
                                        if entry.undoneAt?.value != nil {
                                            Text("UNDONE")
                                                .font(.caption2.weight(.semibold))
                                                .foregroundStyle(.secondary)
                                        }
                                    }
                                    Text("\(entry.fromEmail) • \(entry.action.rawValue)\(entry.targetFolder.isEmpty ? "" : " → \(entry.targetFolder)") — \(entry.reason)")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .lineLimit(2)
                                }
                                Spacer()
                                if entry.action.rawValue == "move" && entry.undoneAt?.value == nil {
                                    Menu("Undo") {
                                        Button("Move back to Inbox") {
                                            Task { await undoEntry(entry.id, pinSender: false) }
                                        }
                                        Button("Move back & always keep sender") {
                                            Task { await undoEntry(entry.id, pinSender: true) }
                                        }
                                    }
                                    .controlSize(.small)
                                    .disabled(busy)
                                }
                            }
                            .padding(.vertical, 4)
                            Divider()
                        }
                    }
                }
            }
        }
        .onAppear {
            if let resp {
                syncForm(from: resp)
            }
            Task {
                await loadSMTPConfig()
                await loadConnectedAccounts()
            }
        }
        .onChange(of: resp) { _, newResp in
            if let newResp, !loaded {
                syncForm(from: newResp)
            }
        }
        .sheet(isPresented: $addAccountSheetPresented) {
            MailAddAccountSheet(
                client: store?.client,
                presets: providerPresets
            ) { created in
                statusMessage = "Connected \(created.email)."
                Task { await loadConnectedAccounts() }
            }
        }
    }

    private func loadConnectedAccounts() async {
        guard let client = store?.client else { return }
        async let accts = try? client.send(MailClientAPI.listAccounts())
        async let presets = try? client.send(MailClientAPI.providers())
        let (loadedAccts, loadedPresets) = await (accts, presets)
        if let loadedAccts {
            connectedAccounts = loadedAccts.accounts
        }
        if let loadedPresets {
            providerPresets = loadedPresets.providers
        }
    }

    private func syncConnectedAccount(_ account: MailAccountSummary) async {
        guard let client = store?.client else { return }
        syncingAccountId = account.id
        errorMessage = nil
        statusMessage = nil
        defer { syncingAccountId = nil }
        do {
            let res = try await client.send(MailClientAPI.syncAccount(id: account.id), timeout: 60)
            statusMessage = "Synced \(account.email): \(res.messagesSynced) messages across \(res.foldersSynced) folders."
            await loadConnectedAccounts()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func setPrimaryConnectedAccount(_ account: MailAccountSummary) async {
        guard let client = store?.client else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        defer { busy = false }
        do {
            _ = try await client.send(MailClientAPI.setPrimaryAccount(id: account.id))
            statusMessage = "\(account.email) is now your primary mail account."
            await loadConnectedAccounts()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func deleteConnectedAccount(_ account: MailAccountSummary) async {
        guard let client = store?.client else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        defer { busy = false }
        do {
            _ = try await client.send(MailClientAPI.deleteAccount(id: account.id))
            connectedAccounts.removeAll { $0.id == account.id }
            statusMessage = "Removed \(account.email)."
            await loadConnectedAccounts()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func loadSMTPConfig() async {
        guard let client = store?.client else { return }
        if let cfg = try? await client.send(MailComposeAPI.getSMTPConfig()) {
            smtpHost = cfg.smtpHost
            smtpPort = String(cfg.smtpPort > 0 ? cfg.smtpPort : cfg.effectivePort)
            smtpEffectiveHint = "\(cfg.effectiveHost):\(cfg.effectivePort)"
        }
    }

    private func syncForm(from resp: API.MailAccountResponse) {
        loaded = true
        defaultPolicyHint = resp.defaultTriagePolicy
        if let acct = resp.account?.value {
            enabled = acct.enabled
            dryRun = acct.dryRun
            email = acct.email
            imapHost = acct.imapHost
            imapPort = String(acct.imapPort)
            carddavUrl = acct.carddavUrl
            defaultFolder = acct.defaultFolder
            allowedFoldersText = acct.allowedFolders.joined(separator: ", ")
            pinnedModel = acct.pinnedModel
            pollIntervalSeconds = String(acct.pollIntervalSeconds)
            triagePolicy = acct.triagePolicy.isEmpty ? resp.defaultTriagePolicy : acct.triagePolicy
        } else if triagePolicy.isEmpty {
            triagePolicy = resp.defaultTriagePolicy
        }
    }

    private func saveAccount() async {
        guard let store else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        defer { busy = false }
        do {
            let folders = allowedFoldersText
                .split(separator: ",")
                .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                .filter { !$0.isEmpty }
            let body = API.UpsertMailAccount(
                allowedFolders: folders.isEmpty ? nil : folders,
                carddavUrl: carddavUrl.trimmingCharacters(in: .whitespacesAndNewlines),
                defaultFolder: defaultFolder.trimmingCharacters(in: .whitespacesAndNewlines),
                dryRun: dryRun,
                email: email.trimmingCharacters(in: .whitespacesAndNewlines),
                enabled: enabled,
                imapHost: imapHost.trimmingCharacters(in: .whitespacesAndNewlines),
                imapPort: Int(imapPort),
                password: password.isEmpty ? nil : password,
                pinnedModel: pinnedModel.trimmingCharacters(in: .whitespacesAndNewlines),
                pollIntervalSeconds: Int(pollIntervalSeconds),
                triagePolicy: triagePolicy
            )
            _ = try await store.mutate(
                API.upsertMailAccount(body: body),
                invalidating: QueryInvalidation(resources: ["mail"])
            )
            let trimmedSMTP = smtpHost.trimmingCharacters(in: .whitespacesAndNewlines)
            let parsedSMTPPort = Int(smtpPort) ?? 587
            if let cfg = try? await store.mutate(
                MailComposeAPI.updateSMTPConfig(smtpHost: trimmedSMTP, smtpPort: parsedSMTPPort),
                invalidating: QueryInvalidation(resources: ["mail"])
            ) {
                smtpEffectiveHint = "\(cfg.effectiveHost):\(cfg.effectivePort)"
            }
            password = ""
            statusMessage = enabled
                ? (dryRun ? "Saved — Mail Butler enabled in Dry-Run mode." : "Saved — Mail Butler enabled (Live).")
                : "Saved — Mail Butler is currently disabled."
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func testConnection() async {
        guard let store else { return }
        busy = true
        errorMessage = nil
        testSummary = nil
        defer { busy = false }
        do {
            let res = try await store.mutate(API.testMailAccount(), invalidating: QueryInvalidation())
            let imapPart = res.imapOk ? "IMAP OK" : "IMAP failed: \(res.imapError)"
            let cardPart = res.carddavOk ? "CardDAV OK (\(res.contactsCount) contacts)" : "CardDAV failed: \(res.carddavError)"
            testSummary = "\(imapPart) • \(cardPart)"
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func syncContacts() async {
        guard let store else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        defer { busy = false }
        do {
            let res = try await store.mutate(
                API.syncMailContacts(),
                invalidating: QueryInvalidation(resources: ["mail"])
            )
            statusMessage = "Synced \(res.contactsCount) Apple Contacts."
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func deleteAccount() async {
        guard let store else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        defer { busy = false }
        do {
            _ = try await store.mutate(
                API.deleteMailAccount(),
                invalidating: QueryInvalidation(resources: ["mail"])
            )
            loaded = false
            enabled = false
            dryRun = true
            email = ""
            password = ""
            statusMessage = "Mail Butler account removed."
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func createRule() async {
        guard let store else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        defer { busy = false }
        do {
            let body = API.NewMailRule(
                action: newRuleAction,
                enabled: true,
                matchField: newRuleField,
                matchValue: newRuleValue.trimmingCharacters(in: .whitespacesAndNewlines),
                name: newRuleName.isEmpty ? nil : newRuleName,
                priority: 100,
                targetFolder: newRuleAction == .move ? newRuleFolder.trimmingCharacters(in: .whitespacesAndNewlines) : nil
            )
            _ = try await store.mutate(
                API.createMailRule(body: body),
                invalidating: QueryInvalidation(resources: ["mail"])
            )
            newRuleValue = ""
            newRuleName = ""
            statusMessage = "Rule added."
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func deleteRule(_ id: String) async {
        guard let store else { return }
        busy = true
        errorMessage = nil
        defer { busy = false }
        do {
            _ = try await store.mutate(
                API.deleteMailRule(id: id),
                invalidating: QueryInvalidation(resources: ["mail"])
            )
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func undoEntry(_ id: String, pinSender: Bool) async {
        guard let store else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        defer { busy = false }
        do {
            _ = try await store.mutate(
                API.undoMailTriageLog(id: id, body: API.UndoMailTriageRequest(pinSender: pinSender)),
                invalidating: QueryInvalidation(resources: ["mail"])
            )
            statusMessage = pinSender ? "Moved back to Inbox and pinned sender." : "Moved back to Inbox."
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

// MARK: - Multi-Account Add Account Sheet

struct MailAddAccountSheet: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let client: APIClient?
    let presets: [MailProviderPreset]
    let onCreated: (MailAccountSummary) -> Void

    @State private var selectedProviderId = "icloud"
    @State private var displayName = ""
    @State private var email = ""
    @State private var password = ""
    @State private var authMode = "password"
    @State private var imapHost = "imap.mail.me.com"
    @State private var imapPort = "993"
    @State private var smtpHost = "smtp.mail.me.com"
    @State private var smtpPort = "587"
    @State private var carddavUrl = "https://contacts.icloud.com/"
    @State private var isPrimary = false
    @State private var dryRun = true
    @State private var showServerFields = false
    @State private var saving = false
    @State private var errorMessage: String?

    private static let fallbackPresets: [MailProviderPreset] = [
        MailProviderPreset(
            id: "icloud",
            label: "iCloud Mail",
            imapHost: "imap.mail.me.com",
            imapPort: 993,
            smtpHost: "smtp.mail.me.com",
            smtpPort: 587,
            carddavUrl: "https://contacts.icloud.com/",
            authMode: "password",
            notes: "Use an Apple App-Specific Password from appleid.apple.com."
        ),
        MailProviderPreset(
            id: "fastmail",
            label: "Fastmail",
            imapHost: "imap.fastmail.com",
            imapPort: 993,
            smtpHost: "smtp.fastmail.com",
            smtpPort: 465,
            carddavUrl: "https://carddav.fastmail.com/",
            authMode: "password",
            notes: "Use a Fastmail App Password with Mail + Contacts access."
        ),
        MailProviderPreset(
            id: "gmail_oauth",
            label: "Gmail (OAuth2)",
            imapHost: "imap.gmail.com",
            imapPort: 993,
            smtpHost: "smtp.gmail.com",
            smtpPort: 587,
            carddavUrl: "",
            authMode: "oauth2",
            notes: "Uses SASL XOAUTH2 with an OAuth2 access token (or switch to password for a Gmail App Password)."
        ),
        MailProviderPreset(
            id: "jmap",
            label: "JMAP",
            imapHost: "imap.fastmail.com",
            imapPort: 993,
            smtpHost: "smtp.fastmail.com",
            smtpPort: 465,
            carddavUrl: "",
            authMode: "password",
            notes: "Connects via IMAP/SMTP bridge endpoints alongside JMAP-compatible providers."
        ),
        MailProviderPreset(
            id: "imap",
            label: "Custom IMAP",
            imapHost: "",
            imapPort: 993,
            smtpHost: "",
            smtpPort: 587,
            carddavUrl: "",
            authMode: "password",
            notes: "Specify your provider\u{2019}s IMAP and SMTP hostnames and ports."
        ),
    ]

    private var effectivePresets: [MailProviderPreset] {
        presets.isEmpty ? Self.fallbackPresets : presets
    }

    private var activePreset: MailProviderPreset? {
        effectivePresets.first { $0.id == selectedProviderId }
    }

    var body: some View {
        let p = theme.palette

        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Connect Mail Account")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            // Provider Preset Cards
            VStack(alignment: .leading, spacing: 6) {
                Text("Provider Preset")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)

                LazyVGrid(columns: [GridItem(.adaptive(minimum: 112), spacing: 8)], spacing: 8) {
                    ForEach(effectivePresets) { preset in
                        let selected = selectedProviderId == preset.id
                        Button {
                            applyPreset(preset)
                        } label: {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(preset.label)
                                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                    .foregroundStyle(selected ? p.accent : p.text)
                                    .lineLimit(1)
                                Text(preset.authMode == "oauth2" ? "OAuth2" : "IMAP / SMTP")
                                    .font(.system(size: 10))
                                    .foregroundStyle(p.tertiaryText)
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 8)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(selected ? p.selected : p.surface, in: RoundedRectangle(cornerRadius: 8))
                            .overlay(RoundedRectangle(cornerRadius: 8).stroke(selected ? p.accent : p.border))
                        }
                        .buttonStyle(.plain)
                    }
                }

                if let notes = activePreset?.notes, !notes.isEmpty {
                    Text(notes)
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            VStack(alignment: .leading, spacing: 8) {
                formRow("Label") {
                    TextField("Work, Personal, etc. (optional)", text: $displayName)
                        .textFieldStyle(.roundedBorder)
                }
                formRow("Email") {
                    TextField("you@example.com", text: $email)
                        .textFieldStyle(.roundedBorder)
                }
                formRow(authMode == "oauth2" ? "Access Token" : "App Password") {
                    SecureField(
                        authMode == "oauth2" ? "OAuth2 bearer token" : "App-specific password",
                        text: $password
                    )
                    .textFieldStyle(.roundedBorder)
                }
                formRow("Auth Mode") {
                    Picker("", selection: $authMode) {
                        Text("Password / App Password").tag("password")
                        Text("OAuth2 (XOAUTH2)").tag("oauth2")
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                }
            }

            DisclosureGroup("Server Settings (IMAP / SMTP / CardDAV)", isExpanded: $showServerFields) {
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 8) {
                        TextField("IMAP Host", text: $imapHost)
                            .textFieldStyle(.roundedBorder)
                        TextField("Port", text: $imapPort)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 72)
                    }
                    HStack(spacing: 8) {
                        TextField("SMTP Host", text: $smtpHost)
                            .textFieldStyle(.roundedBorder)
                        TextField("Port", text: $smtpPort)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 72)
                    }
                    TextField("CardDAV URL (optional)", text: $carddavUrl)
                        .textFieldStyle(.roundedBorder)
                }
                .padding(.top, 6)
            }
            .vesperText(.small, theme)

            HStack(spacing: 16) {
                Toggle("Set as Primary", isOn: $isPrimary)
                Toggle("Start in Dry-Run", isOn: $dryRun)
            }
            .vesperText(.small, theme)

            HStack {
                Text("Credentials are encrypted at rest (AES-256-GCM).")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.tertiaryText)
                Spacer()
                Button(saving ? "Connecting\u{2026}" : "Connect Account") {
                    Task { await submit() }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(
                    saving
                        || email.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        || password.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )
            }
        }
        .padding(20)
        .frame(width: 540)
        .background(p.background)
        .onAppear {
            if let first = effectivePresets.first(where: { $0.id == selectedProviderId }) ?? effectivePresets.first {
                applyPreset(first)
            }
        }
    }

    private func formRow<Content: View>(_ label: String, @ViewBuilder content: () -> Content) -> some View {
        HStack(spacing: 10) {
            Text(label)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
                .frame(width: 88, alignment: .trailing)
            content()
        }
    }

    private func applyPreset(_ preset: MailProviderPreset) {
        selectedProviderId = preset.id
        authMode = preset.authMode
        imapHost = preset.imapHost
        imapPort = String(preset.imapPort)
        smtpHost = preset.smtpHost
        smtpPort = String(preset.smtpPort)
        carddavUrl = preset.carddavUrl
        if preset.id == "imap" {
            showServerFields = true
        }
    }

    private func submit() async {
        guard let client else {
            errorMessage = "Not connected to Vesper server."
            return
        }
        saving = true
        errorMessage = nil
        defer { saving = false }

        let input = MailCreateAccountInput(
            displayName: displayName.trimmingCharacters(in: .whitespacesAndNewlines),
            provider: selectedProviderId,
            authMode: authMode,
            isPrimary: isPrimary,
            enabled: true,
            dryRun: dryRun,
            email: email.trimmingCharacters(in: .whitespacesAndNewlines),
            password: password.trimmingCharacters(in: .whitespacesAndNewlines),
            imapHost: imapHost.trimmingCharacters(in: .whitespacesAndNewlines),
            imapPort: Int(imapPort) ?? 993,
            smtpHost: smtpHost.trimmingCharacters(in: .whitespacesAndNewlines),
            smtpPort: Int(smtpPort) ?? 587,
            carddavUrl: carddavUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        )

        do {
            let created = try await client.send(MailClientAPI.createAccount(input))
            onCreated(created)
            dismiss()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

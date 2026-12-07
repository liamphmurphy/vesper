import Foundation
import VesperClient

/// Pure `NavModel` builder and `NativeCommand` parser for Mail & Drafts (`/mail`).
public enum MailNav: Sendable {
    public static let navId = "mail"
    public static let composeActionId = "mail.compose"
    public static let refreshActionId = "mail.refresh"
    public static let syncActionId = "mail.sync"
    public static let settingsActionId = "mail.settings"
    public static let manageAccountsActionId = "mail.accounts.manage"

    public static let mailboxPrefix = "mailbox:"
    public static let allDraftsItemId = "drafts:all"
    public static let draftStatusPrefix = "drafts:"
    public static let accountItemId = "mail.account"
    public static let allAccountsItemId = "account:all"
    public static let accountPrefix = "account:"
    public static let radarItemId = "triage:radar"
    public static let newslettersItemId = "triage:newsletters"
    public static let screenerItemId = "triage:screener"

    public enum Selection: Sendable, Equatable, Hashable {
        case mailbox(String)
        case radar
        case newsletters
        case screener
        case drafts(MailDraftStatus?)
    }

    public enum Action: Sendable, Equatable {
        case compose
        case refresh
        case syncNow
        case openSettings
        case selectAccount(String?)
        case manageAccounts
        case select(Selection)
    }

    /// Extended multi-account, synced-folder, and Radar & Triage navigator model.
    public static func navModel(
        accounts: [MailAccountSummary],
        selectedAccountId: String?,
        folders: [MailFolderSummary],
        drafts: [MailDraft],
        overdueFollowupCount: Int,
        activeFollowupCount: Int = 0,
        newsletterCount: Int = 0,
        screenerCount: Int = 0,
        selection: Selection,
        syncing: Bool = false
    ) -> NavModel {
        // 1. Accounts switcher section
        var accountItems: [NavItem] = []
        if accounts.isEmpty {
            accountItems.append(
                NavItem(
                    id: accountItemId,
                    title: "Add Mail Account",
                    subtitle: "iCloud, Fastmail, Gmail, IMAP",
                    icon: "mail",
                    status: .neutral
                )
            )
        } else {
            accountItems.append(
                NavItem(
                    id: allAccountsItemId,
                    title: "All Accounts",
                    icon: "users",
                    status: selectedAccountId == nil ? .accent : nil,
                    trailing: "\(accounts.count)"
                )
            )
            for acct in accounts {
                let isSelected = selectedAccountId == acct.id
                let statusTone: Tone = {
                    if isSelected { return .accent }
                    if !acct.lastError.isEmpty { return .blocked }
                    return acct.enabled ? .done : .neutral
                }()
                let subtitle = acct.displayName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    ? acct.providerLabel
                    : "\(acct.providerLabel) \u{00B7} \(acct.email)"
                accountItems.append(
                    NavItem(
                        id: "\(accountPrefix)\(acct.id)",
                        title: acct.effectiveDisplayName,
                        subtitle: subtitle,
                        icon: "mail",
                        badge: acct.isPrimary ? NavBadge(text: "Primary", tone: .done) : nil,
                        status: statusTone
                    )
                )
            }
        }

        // 2. Mailboxes section (aggregate unseen counts by folder name for All Accounts view)
        let aggList = shNavMailAggregateFolders(
            folders: folders.map { ShNavMailFolderAgg(name: $0.name, unseen: Int64($0.unseenCount)) }
        )

        let mailboxItems: [NavItem] = aggList.map { folder in
            let isInbox = folder.name.caseInsensitiveCompare("INBOX") == .orderedSame
            return NavItem(
                id: "\(mailboxPrefix)\(folder.name)",
                title: folder.name,
                icon: mailboxIcon(folder.name),
                badge: isInbox && folder.unseen > 0 ? NavBadge(text: "\(folder.unseen)", tone: .accent) : nil,
                trailing: !isInbox && folder.unseen > 0 ? "\(folder.unseen)" : nil
            )
        }

        // 3. Radar & Triage section
        let radarItems: [NavItem] = [
            NavItem(
                id: radarItemId,
                title: "Waiting For & Snooze",
                icon: "clock",
                badge: overdueFollowupCount > 0 ? NavBadge(text: "\(overdueFollowupCount)", tone: .danger) : nil,
                trailing: overdueFollowupCount == 0 && activeFollowupCount > 0 ? "\(activeFollowupCount)" : nil
            ),
            NavItem(
                id: newslettersItemId,
                title: "Newsletters",
                icon: "bookmark",
                trailing: newsletterCount > 0 ? "\(newsletterCount)" : nil
            ),
            NavItem(
                id: screenerItemId,
                title: "Sender Screener",
                icon: "shield",
                badge: screenerCount > 0 ? NavBadge(text: "\(screenerCount)", tone: .human) : nil
            ),
        ]

        // 4. Drafts section
        let draftItems = buildDraftItems(drafts: drafts)

        return NavModel(
            id: navId,
            title: "Mail",
            actions: [
                NavAction(id: syncActionId, label: syncing ? "Syncing\u{2026}" : "Sync", icon: "sync", disabled: syncing),
                NavAction(id: refreshActionId, label: "Refresh", icon: "refresh"),
                NavAction(id: settingsActionId, label: "Mail Settings", icon: "gear"),
                NavAction(id: composeActionId, label: "Compose", icon: "compose", accent: true),
            ],
            sections: [
                NavSection(
                    id: "accounts",
                    title: "Accounts",
                    items: accountItems,
                    actions: [NavAction(id: manageAccountsActionId, label: "Add Account", icon: "plus")],
                    collapsible: true
                ),
                NavSection(id: "mailboxes", title: "Mailboxes", items: mailboxItems),
                NavSection(id: "radar", title: "Radar & Triage", items: radarItems),
                NavSection(id: "drafts", title: "Drafts", items: draftItems),
            ],
            selectedId: selectedId(for: selection)
        )
    }

    /// Legacy single-account overload preserved for compatibility with existing callers and tests.
    public static func navModel(
        mailboxes: [String],
        triageCountsByFolder: [String: Int],
        drafts: [MailDraft],
        selection: Selection,
        accountEmail: String?,
        accountEnabled: Bool,
        accountDryRun: Bool,
        accountConfigured: Bool,
        smtpSummary: String?
    ) -> NavModel {
        let mailboxItems: [NavItem] = mailboxes.map { folder in
            let count = triageCountsByFolder[folder] ?? 0
            return NavItem(
                id: "\(mailboxPrefix)\(folder)",
                title: folder,
                icon: mailboxIcon(folder),
                trailing: count > 0 ? "\(count)" : nil
            )
        }

        let draftItems = buildDraftItems(drafts: drafts)

        let accountTitle = (accountEmail?.isEmpty == false) ? accountEmail! : "Not configured"
        let accountStatusLabel: String = {
            guard accountConfigured else { return "Configure Mail Butler" }
            if !accountEnabled { return "Paused" }
            return accountDryRun ? "Dry-Run" : "Active"
        }()
        let accountSubtitle: String = {
            if let smtp = smtpSummary, !smtp.isEmpty {
                return "\(accountStatusLabel) \u{00B7} \(smtp)"
            }
            return accountStatusLabel
        }()
        let accountTone: Tone = {
            guard accountConfigured else { return .neutral }
            if !accountEnabled { return .neutral }
            return accountDryRun ? .warning : .done
        }()

        return NavModel(
            id: navId,
            title: "Mail",
            actions: [
                NavAction(id: refreshActionId, label: "Refresh", icon: "refresh"),
                NavAction(id: settingsActionId, label: "Mail Butler Settings", icon: "gear"),
                NavAction(id: composeActionId, label: "Compose", icon: "compose", accent: true),
            ],
            sections: [
                NavSection(id: "mailboxes", title: "Mailboxes", items: mailboxItems),
                NavSection(id: "drafts", title: "Drafts", items: draftItems),
                NavSection(
                    id: "account",
                    title: "Account",
                    items: [
                        NavItem(
                            id: accountItemId,
                            title: accountTitle,
                            subtitle: accountSubtitle,
                            icon: "mail",
                            status: accountTone
                        ),
                    ],
                    actions: [NavAction(id: settingsActionId, label: "Settings", icon: "gear")],
                    collapsible: true
                ),
            ],
            selectedId: selectedId(for: selection)
        )
    }

    private static func buildDraftItems(drafts: [MailDraft]) -> [NavItem] {
        var draftItems: [NavItem] = [
            NavItem(
                id: allDraftsItemId,
                title: "All Drafts",
                icon: "doc",
                trailing: drafts.isEmpty ? nil : "\(drafts.count)"
            ),
        ]
        for status in MailDraftStatus.allCases {
            let count = drafts.filter { $0.draftStatus == status }.count
            let isPending = status == .pendingApproval
            draftItems.append(
                NavItem(
                    id: "\(draftStatusPrefix)\(status.rawValue)",
                    title: status.label,
                    icon: draftStatusIcon(status),
                    badge: isPending && count > 0 ? NavBadge(text: "\(count)", tone: .human) : nil,
                    trailing: !isPending && count > 0 ? "\(count)" : nil
                )
            )
        }
        return draftItems
    }

    private static func selectedId(for selection: Selection) -> String {
        switch selection {
        case .mailbox(let folder):
            return "\(mailboxPrefix)\(folder)"
        case .radar:
            return radarItemId
        case .newsletters:
            return newslettersItemId
        case .screener:
            return screenerItemId
        case .drafts(nil):
            return allDraftsItemId
        case .drafts(let status?):
            return "\(draftStatusPrefix)\(status.rawValue)"
        }
    }

    private static func mailboxIcon(_ folder: String) -> String {
        shNavMailMailboxIcon(folder: folder)
    }

    private static func draftStatusIcon(_ status: MailDraftStatus) -> String {
        shNavMailDraftStatusIcon(status: status.rawValue)
    }

    public static func action(for command: NativeCommand) -> Action? {
        guard let raw = shNavMailRouteCommand(cmd: command.shNavInput) else { return nil }
        switch raw {
        case .compose: return .compose
        case .refresh: return .refresh
        case .syncNow: return .syncNow
        case .openSettings: return .openSettings
        case .selectAccount(let id): return .selectAccount(id)
        case .manageAccounts: return .manageAccounts
        case .selectMailbox(let folder): return .select(.mailbox(folder))
        case .selectRadar: return .select(.radar)
        case .selectNewsletters: return .select(.newsletters)
        case .selectScreener: return .select(.screener)
        case .selectDrafts(let status):
            if let status {
                return MailDraftStatus(rawValue: status).map { .select(.drafts($0)) }
            }
            return .select(.drafts(nil))
        }
    }
}

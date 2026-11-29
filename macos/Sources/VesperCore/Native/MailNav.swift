import Foundation

/// Pure `NavModel` builder and `NativeCommand` parser for Mail & Drafts (`/mail`).
public enum MailNav: Sendable {
    public static let navId = "mail"
    public static let composeActionId = "mail.compose"
    public static let refreshActionId = "mail.refresh"
    public static let settingsActionId = "mail.settings"

    public static let mailboxPrefix = "mailbox:"
    public static let allDraftsItemId = "drafts:all"
    public static let draftStatusPrefix = "drafts:"
    public static let accountItemId = "mail.account"

    public enum Selection: Sendable, Equatable, Hashable {
        case mailbox(String)
        case drafts(MailDraftStatus?)
    }

    public enum Action: Sendable, Equatable {
        case compose
        case refresh
        case openSettings
        case select(Selection)
    }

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

        let selectedId: String = {
            switch selection {
            case .mailbox(let folder):
                return "\(mailboxPrefix)\(folder)"
            case .drafts(nil):
                return allDraftsItemId
            case .drafts(let status?):
                return "\(draftStatusPrefix)\(status.rawValue)"
            }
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
            selectedId: selectedId
        )
    }

    private static func mailboxIcon(_ folder: String) -> String {
        switch folder.lowercased() {
        case "inbox": return "inbox"
        case "drafts": return "doc"
        case "sent", "sent messages", "sent mail": return "send"
        case "trash", "deleted", "deleted messages": return "trash"
        default: return "folder"
        }
    }

    private static func draftStatusIcon(_ status: MailDraftStatus) -> String {
        switch status {
        case .pendingApproval: return "clock"
        case .savedToImap: return "doc"
        case .sent: return "send"
        case .rejected: return "x"
        }
    }

    public static func action(for command: NativeCommand) -> Action? {
        switch command {
        case .navAction(navId, composeActionId, _, _):
            return .compose
        case .navAction(navId, refreshActionId, _, _):
            return .refresh
        case .navAction(navId, settingsActionId, _, _):
            return .openSettings
        case .navActivate(navId, let itemId, _):
            if itemId == accountItemId {
                return .openSettings
            }
            if itemId == allDraftsItemId {
                return .select(.drafts(nil))
            }
            if itemId.hasPrefix(mailboxPrefix) {
                return .select(.mailbox(String(itemId.dropFirst(mailboxPrefix.count))))
            }
            if itemId.hasPrefix(draftStatusPrefix) {
                let raw = String(itemId.dropFirst(draftStatusPrefix.count))
                return MailDraftStatus(rawValue: raw).map { .select(.drafts($0)) }
            }
            return nil
        default:
            return nil
        }
    }
}

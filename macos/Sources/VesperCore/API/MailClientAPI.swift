import Foundation
import VesperClient

private enum MailClientRustBridge {
    struct EffectiveDisplayNameReq: Encodable {
        let displayName: String
        let fallbackEmail: String
    }

    struct ProviderReq: Encodable {
        let provider: String
    }

    struct FolderIdReq: Encodable {
        let folderId: String?
        let accountId: String?
        let name: String
    }

    struct FollowupKindReq: Encodable {
        let kind: String
    }

    struct FollowupStatusReq: Encodable {
        let status: String
        let kind: String
    }

    struct FollowupOverdueReq: Encodable {
        let status: String
        let dueAt: String
        let nowEpochSecs: Double
    }

    struct SenderDisplayReq: Encodable {
        let fromName: String
        let fromEmail: String
    }

    struct UnsubscribeReq: Encodable {
        let url: String
        let postHeader: String
    }

    struct IsoReq: Encodable {
        let epochSecs: Int64
    }

    struct TextRes: Decodable {
        let text: String
    }

    struct BoolRes: Decodable {
        let value: Bool
    }
}

// MARK: - Provider Presets & Multi-Account Models

/// Default IMAP/SMTP/CardDAV connection preset for a mail provider.
public struct MailProviderPreset: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var label: String
    public var imapHost: String
    public var imapPort: Int
    public var smtpHost: String
    public var smtpPort: Int
    public var carddavUrl: String
    public var authMode: String
    public var notes: String

    enum CodingKeys: String, CodingKey {
        case id, label, notes
        case imapHost = "imap_host"
        case imapPort = "imap_port"
        case smtpHost = "smtp_host"
        case smtpPort = "smtp_port"
        case carddavUrl = "carddav_url"
        case authMode = "auth_mode"
    }

    public init(
        id: String,
        label: String,
        imapHost: String = "",
        imapPort: Int = 993,
        smtpHost: String = "",
        smtpPort: Int = 587,
        carddavUrl: String = "",
        authMode: String = "password",
        notes: String = ""
    ) {
        self.id = id
        self.label = label
        self.imapHost = imapHost
        self.imapPort = imapPort
        self.smtpHost = smtpHost
        self.smtpPort = smtpPort
        self.carddavUrl = carddavUrl
        self.authMode = authMode
        self.notes = notes
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? id
        imapHost = try c.decodeIfPresent(String.self, forKey: .imapHost) ?? ""
        imapPort = try c.decodeIfPresent(Int.self, forKey: .imapPort) ?? 993
        smtpHost = try c.decodeIfPresent(String.self, forKey: .smtpHost) ?? ""
        smtpPort = try c.decodeIfPresent(Int.self, forKey: .smtpPort) ?? 587
        carddavUrl = try c.decodeIfPresent(String.self, forKey: .carddavUrl) ?? ""
        authMode = try c.decodeIfPresent(String.self, forKey: .authMode) ?? "password"
        notes = try c.decodeIfPresent(String.self, forKey: .notes) ?? ""
    }
}

public struct MailProvidersResponse: Codable, Sendable, Equatable, Hashable {
    public var providers: [MailProviderPreset]

    enum CodingKeys: String, CodingKey {
        case providers
    }

    public init(providers: [MailProviderPreset] = []) {
        self.providers = providers
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        providers = try c.decodeIfPresent([MailProviderPreset].self, forKey: .providers) ?? []
    }
}

/// API-safe summary of a configured mail account.
public struct MailAccountSummary: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var displayName: String
    public var provider: String
    public var authMode: String
    public var isPrimary: Bool
    public var enabled: Bool
    public var dryRun: Bool
    public var email: String
    public var imapHost: String
    public var imapPort: Int
    public var smtpHost: String
    public var smtpPort: Int
    public var carddavUrl: String
    public var defaultFolder: String
    public var allowedFolders: [String]
    public var triagePolicy: String
    public var pinnedModel: String
    public var pollIntervalSeconds: Int
    public var signatureMd: String
    public var oauthTokenExpiresAt: String?
    public var lastSyncedAt: String?
    public var lastInboxSyncAt: String?
    public var lastContactsSyncedAt: String?
    public var lastError: String
    public var createdAt: String
    public var updatedAt: String

    public var effectiveDisplayName: String {
        let json = peCommsCall(
            op: "mail.effective_display_name",
            inputJson: RustBridge.encode(
                MailClientRustBridge.EffectiveDisplayNameReq(displayName: displayName, fallbackEmail: email)
            )
        )
        return RustBridge.decode(MailClientRustBridge.TextRes.self, from: json)?.text ?? email
    }

    public var providerLabel: String {
        let json = peCommsCall(
            op: "mail.provider_label",
            inputJson: RustBridge.encode(MailClientRustBridge.ProviderReq(provider: provider))
        )
        return RustBridge.decode(MailClientRustBridge.TextRes.self, from: json)?.text ?? "IMAP"
    }

    enum CodingKeys: String, CodingKey {
        case id, provider, enabled, email
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case displayName = "display_name"
        case authMode = "auth_mode"
        case isPrimary = "is_primary"
        case dryRun = "dry_run"
        case imapHost = "imap_host"
        case imapPort = "imap_port"
        case smtpHost = "smtp_host"
        case smtpPort = "smtp_port"
        case carddavUrl = "carddav_url"
        case defaultFolder = "default_folder"
        case allowedFolders = "allowed_folders"
        case triagePolicy = "triage_policy"
        case pinnedModel = "pinned_model"
        case pollIntervalSeconds = "poll_interval_seconds"
        case signatureMd = "signature_md"
        case oauthTokenExpiresAt = "oauth_token_expires_at"
        case lastSyncedAt = "last_synced_at"
        case lastInboxSyncAt = "last_inbox_sync_at"
        case lastContactsSyncedAt = "last_contacts_synced_at"
        case lastError = "last_error"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        displayName: String = "",
        provider: String = "icloud",
        authMode: String = "password",
        isPrimary: Bool = false,
        enabled: Bool = true,
        dryRun: Bool = true,
        email: String = "",
        imapHost: String = "",
        imapPort: Int = 993,
        smtpHost: String = "",
        smtpPort: Int = 587,
        carddavUrl: String = "",
        defaultFolder: String = "Low Priority",
        allowedFolders: [String] = [],
        triagePolicy: String = "",
        pinnedModel: String = "",
        pollIntervalSeconds: Int = 60,
        signatureMd: String = "",
        oauthTokenExpiresAt: String? = nil,
        lastSyncedAt: String? = nil,
        lastInboxSyncAt: String? = nil,
        lastContactsSyncedAt: String? = nil,
        lastError: String = "",
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.displayName = displayName
        self.provider = provider
        self.authMode = authMode
        self.isPrimary = isPrimary
        self.enabled = enabled
        self.dryRun = dryRun
        self.email = email
        self.imapHost = imapHost
        self.imapPort = imapPort
        self.smtpHost = smtpHost
        self.smtpPort = smtpPort
        self.carddavUrl = carddavUrl
        self.defaultFolder = defaultFolder
        self.allowedFolders = allowedFolders
        self.triagePolicy = triagePolicy
        self.pinnedModel = pinnedModel
        self.pollIntervalSeconds = pollIntervalSeconds
        self.signatureMd = signatureMd
        self.oauthTokenExpiresAt = oauthTokenExpiresAt
        self.lastSyncedAt = lastSyncedAt
        self.lastInboxSyncAt = lastInboxSyncAt
        self.lastContactsSyncedAt = lastContactsSyncedAt
        self.lastError = lastError
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        displayName = try c.decodeIfPresent(String.self, forKey: .displayName) ?? ""
        provider = try c.decodeIfPresent(String.self, forKey: .provider) ?? "icloud"
        authMode = try c.decodeIfPresent(String.self, forKey: .authMode) ?? "password"
        isPrimary = try c.decodeIfPresent(Bool.self, forKey: .isPrimary) ?? false
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
        dryRun = try c.decodeIfPresent(Bool.self, forKey: .dryRun) ?? true
        email = try c.decodeIfPresent(String.self, forKey: .email) ?? ""
        imapHost = try c.decodeIfPresent(String.self, forKey: .imapHost) ?? ""
        imapPort = try c.decodeIfPresent(Int.self, forKey: .imapPort) ?? 993
        smtpHost = try c.decodeIfPresent(String.self, forKey: .smtpHost) ?? ""
        smtpPort = try c.decodeIfPresent(Int.self, forKey: .smtpPort) ?? 587
        carddavUrl = try c.decodeIfPresent(String.self, forKey: .carddavUrl) ?? ""
        defaultFolder = try c.decodeIfPresent(String.self, forKey: .defaultFolder) ?? ""
        allowedFolders = try c.decodeIfPresent([String].self, forKey: .allowedFolders) ?? []
        triagePolicy = try c.decodeIfPresent(String.self, forKey: .triagePolicy) ?? ""
        pinnedModel = try c.decodeIfPresent(String.self, forKey: .pinnedModel) ?? ""
        pollIntervalSeconds = try c.decodeIfPresent(Int.self, forKey: .pollIntervalSeconds) ?? 60
        signatureMd = try c.decodeIfPresent(String.self, forKey: .signatureMd) ?? ""
        oauthTokenExpiresAt = try c.decodeIfPresent(String.self, forKey: .oauthTokenExpiresAt)
        lastSyncedAt = try c.decodeIfPresent(String.self, forKey: .lastSyncedAt)
        lastInboxSyncAt = try c.decodeIfPresent(String.self, forKey: .lastInboxSyncAt)
        lastContactsSyncedAt = try c.decodeIfPresent(String.self, forKey: .lastContactsSyncedAt)
        lastError = try c.decodeIfPresent(String.self, forKey: .lastError) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct MailAccountsResponse: Codable, Sendable, Equatable, Hashable {
    public var accounts: [MailAccountSummary]

    enum CodingKeys: String, CodingKey {
        case accounts
    }

    public init(accounts: [MailAccountSummary] = []) {
        self.accounts = accounts
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        accounts = try c.decodeIfPresent([MailAccountSummary].self, forKey: .accounts) ?? []
    }
}

public struct MailCreateAccountInput: Codable, Sendable, Equatable, Hashable {
    public var displayName: String
    public var provider: String
    public var authMode: String
    public var isPrimary: Bool
    public var enabled: Bool?
    public var dryRun: Bool?
    public var email: String
    public var password: String
    public var imapHost: String
    public var imapPort: Int
    public var smtpHost: String
    public var smtpPort: Int
    public var carddavUrl: String
    public var defaultFolder: String
    public var allowedFolders: [String]
    public var triagePolicy: String
    public var pinnedModel: String
    public var pollIntervalSeconds: Int
    public var signatureMd: String
    public var oauthTokenExpiresAt: String?

    enum CodingKeys: String, CodingKey {
        case provider, enabled, email, password
        case displayName = "display_name"
        case authMode = "auth_mode"
        case isPrimary = "is_primary"
        case dryRun = "dry_run"
        case imapHost = "imap_host"
        case imapPort = "imap_port"
        case smtpHost = "smtp_host"
        case smtpPort = "smtp_port"
        case carddavUrl = "carddav_url"
        case defaultFolder = "default_folder"
        case allowedFolders = "allowed_folders"
        case triagePolicy = "triage_policy"
        case pinnedModel = "pinned_model"
        case pollIntervalSeconds = "poll_interval_seconds"
        case signatureMd = "signature_md"
        case oauthTokenExpiresAt = "oauth_token_expires_at"
    }

    public init(
        displayName: String = "",
        provider: String = "icloud",
        authMode: String = "password",
        isPrimary: Bool = false,
        enabled: Bool? = true,
        dryRun: Bool? = true,
        email: String,
        password: String,
        imapHost: String = "",
        imapPort: Int = 993,
        smtpHost: String = "",
        smtpPort: Int = 587,
        carddavUrl: String = "",
        defaultFolder: String = "",
        allowedFolders: [String] = [],
        triagePolicy: String = "",
        pinnedModel: String = "",
        pollIntervalSeconds: Int = 60,
        signatureMd: String = "",
        oauthTokenExpiresAt: String? = nil
    ) {
        self.displayName = displayName
        self.provider = provider
        self.authMode = authMode
        self.isPrimary = isPrimary
        self.enabled = enabled
        self.dryRun = dryRun
        self.email = email
        self.password = password
        self.imapHost = imapHost
        self.imapPort = imapPort
        self.smtpHost = smtpHost
        self.smtpPort = smtpPort
        self.carddavUrl = carddavUrl
        self.defaultFolder = defaultFolder
        self.allowedFolders = allowedFolders
        self.triagePolicy = triagePolicy
        self.pinnedModel = pinnedModel
        self.pollIntervalSeconds = pollIntervalSeconds
        self.signatureMd = signatureMd
        self.oauthTokenExpiresAt = oauthTokenExpiresAt
    }
}

public struct MailUpdateAccountInput: Codable, Sendable, Equatable, Hashable {
    public var displayName: String?
    public var provider: String?
    public var authMode: String?
    public var isPrimary: Bool?
    public var enabled: Bool?
    public var dryRun: Bool?
    public var email: String?
    public var password: String?
    public var imapHost: String?
    public var imapPort: Int?
    public var smtpHost: String?
    public var smtpPort: Int?
    public var carddavUrl: String?
    public var defaultFolder: String?
    public var allowedFolders: [String]?
    public var triagePolicy: String?
    public var pinnedModel: String?
    public var pollIntervalSeconds: Int?
    public var signatureMd: String?
    public var oauthTokenExpiresAt: String?

    enum CodingKeys: String, CodingKey {
        case provider, enabled, email, password
        case displayName = "display_name"
        case authMode = "auth_mode"
        case isPrimary = "is_primary"
        case dryRun = "dry_run"
        case imapHost = "imap_host"
        case imapPort = "imap_port"
        case smtpHost = "smtp_host"
        case smtpPort = "smtp_port"
        case carddavUrl = "carddav_url"
        case defaultFolder = "default_folder"
        case allowedFolders = "allowed_folders"
        case triagePolicy = "triage_policy"
        case pinnedModel = "pinned_model"
        case pollIntervalSeconds = "poll_interval_seconds"
        case signatureMd = "signature_md"
        case oauthTokenExpiresAt = "oauth_token_expires_at"
    }

    public init(
        displayName: String? = nil,
        provider: String? = nil,
        authMode: String? = nil,
        isPrimary: Bool? = nil,
        enabled: Bool? = nil,
        dryRun: Bool? = nil,
        email: String? = nil,
        password: String? = nil,
        imapHost: String? = nil,
        imapPort: Int? = nil,
        smtpHost: String? = nil,
        smtpPort: Int? = nil,
        carddavUrl: String? = nil,
        defaultFolder: String? = nil,
        allowedFolders: [String]? = nil,
        triagePolicy: String? = nil,
        pinnedModel: String? = nil,
        pollIntervalSeconds: Int? = nil,
        signatureMd: String? = nil,
        oauthTokenExpiresAt: String? = nil
    ) {
        self.displayName = displayName
        self.provider = provider
        self.authMode = authMode
        self.isPrimary = isPrimary
        self.enabled = enabled
        self.dryRun = dryRun
        self.email = email
        self.password = password
        self.imapHost = imapHost
        self.imapPort = imapPort
        self.smtpHost = smtpHost
        self.smtpPort = smtpPort
        self.carddavUrl = carddavUrl
        self.defaultFolder = defaultFolder
        self.allowedFolders = allowedFolders
        self.triagePolicy = triagePolicy
        self.pinnedModel = pinnedModel
        self.pollIntervalSeconds = pollIntervalSeconds
        self.signatureMd = signatureMd
        self.oauthTokenExpiresAt = oauthTokenExpiresAt
    }
}

/// Summary of one local inbox/folder sync pass.
public struct MailSyncResult: Codable, Sendable, Equatable, Hashable {
    public var accountId: String
    public var foldersSynced: Int
    public var messagesSynced: Int
    public var repliesResolved: Int
    public var syncedAt: String

    enum CodingKeys: String, CodingKey {
        case accountId = "account_id"
        case foldersSynced = "folders_synced"
        case messagesSynced = "messages_synced"
        case repliesResolved = "replies_resolved"
        case syncedAt = "synced_at"
    }

    public init(
        accountId: String = "",
        foldersSynced: Int = 0,
        messagesSynced: Int = 0,
        repliesResolved: Int = 0,
        syncedAt: String = ""
    ) {
        self.accountId = accountId
        self.foldersSynced = foldersSynced
        self.messagesSynced = messagesSynced
        self.repliesResolved = repliesResolved
        self.syncedAt = syncedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        accountId = try c.decodeIfPresent(String.self, forKey: .accountId) ?? ""
        foldersSynced = try c.decodeIfPresent(Int.self, forKey: .foldersSynced) ?? 0
        messagesSynced = try c.decodeIfPresent(Int.self, forKey: .messagesSynced) ?? 0
        repliesResolved = try c.decodeIfPresent(Int.self, forKey: .repliesResolved) ?? 0
        syncedAt = try c.decodeIfPresent(String.self, forKey: .syncedAt) ?? ""
    }
}

// MARK: - Synced Folders & Messages

/// One synced (or default fallback) mailbox folder.
public struct MailFolderSummary: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String {
        let json = peCommsCall(
            op: "mail.folder_id",
            inputJson: RustBridge.encode(
                MailClientRustBridge.FolderIdReq(folderId: folderId, accountId: accountId, name: name)
            )
        )
        return RustBridge.decode(MailClientRustBridge.TextRes.self, from: json)?.text ?? "\(accountId ?? "default"):\(name)"
    }
    public var folderId: String?
    public var accountId: String?
    public var name: String
    public var delimiter: String
    public var totalCount: Int
    public var unseenCount: Int
    public var uidValidity: Int
    public var syncedAt: String?

    enum CodingKeys: String, CodingKey {
        case folderId = "id"
        case accountId = "account_id"
        case name, delimiter
        case totalCount = "total_count"
        case unseenCount = "unseen_count"
        case uidValidity = "uid_validity"
        case syncedAt = "synced_at"
    }

    public init(
        folderId: String? = nil,
        accountId: String? = nil,
        name: String,
        delimiter: String = "/",
        totalCount: Int = 0,
        unseenCount: Int = 0,
        uidValidity: Int = 0,
        syncedAt: String? = nil
    ) {
        self.folderId = folderId
        self.accountId = accountId
        self.name = name
        self.delimiter = delimiter
        self.totalCount = totalCount
        self.unseenCount = unseenCount
        self.uidValidity = uidValidity
        self.syncedAt = syncedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        folderId = try c.decodeIfPresent(String.self, forKey: .folderId)
        accountId = try c.decodeIfPresent(String.self, forKey: .accountId)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        delimiter = try c.decodeIfPresent(String.self, forKey: .delimiter) ?? "/"
        totalCount = try c.decodeIfPresent(Int.self, forKey: .totalCount) ?? 0
        unseenCount = try c.decodeIfPresent(Int.self, forKey: .unseenCount) ?? 0
        uidValidity = try c.decodeIfPresent(Int.self, forKey: .uidValidity) ?? 0
        syncedAt = try c.decodeIfPresent(String.self, forKey: .syncedAt)
    }
}

public struct MailFoldersResponse: Codable, Sendable, Equatable, Hashable {
    public var folders: [MailFolderSummary]

    enum CodingKeys: String, CodingKey {
        case folders
    }

    public init(folders: [MailFolderSummary] = []) {
        self.folders = folders
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        folders = try c.decodeIfPresent([MailFolderSummary].self, forKey: .folders) ?? []
    }
}

// MARK: - Waiting-For & Snooze Radar Models

/// A durable Waiting-For or Snooze Radar follow-up tracker.
public struct MailFollowup: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var accountId: String?
    public var kind: String
    public var folder: String
    public var imapUid: Int
    public var messageId: String
    public var threadKey: String
    public var subject: String
    public var counterpartyEmail: String
    public var counterpartyName: String
    public var note: String
    public var dueAt: String
    public var status: String
    public var calendarEventId: String?
    public var resolvedAt: String?
    public var createdAt: String
    public var updatedAt: String

    public var isWaitingFor: Bool { kind.lowercased() == "waiting_for" }
    public var isSnooze: Bool { kind.lowercased() == "snooze" }

    public var displayCounterparty: String {
        let json = peCommsCall(
            op: "mail.effective_display_name",
            inputJson: RustBridge.encode(
                MailClientRustBridge.EffectiveDisplayNameReq(
                    displayName: counterpartyName,
                    fallbackEmail: counterpartyEmail
                )
            )
        )
        return RustBridge.decode(MailClientRustBridge.TextRes.self, from: json)?.text ?? counterpartyEmail
    }

    public var kindLabel: String {
        let json = peCommsCall(
            op: "mail.followup_kind_label",
            inputJson: RustBridge.encode(MailClientRustBridge.FollowupKindReq(kind: kind))
        )
        return RustBridge.decode(MailClientRustBridge.TextRes.self, from: json)?.text ?? "Snoozed"
    }

    public var statusLabel: String {
        let json = peCommsCall(
            op: "mail.followup_status_label",
            inputJson: RustBridge.encode(MailClientRustBridge.FollowupStatusReq(status: status, kind: kind))
        )
        return RustBridge.decode(MailClientRustBridge.TextRes.self, from: json)?.text ?? status
    }

    public var statusTone: String {
        let json = peCommsCall(
            op: "mail.followup_status_tone",
            inputJson: RustBridge.encode(MailClientRustBridge.FollowupStatusReq(status: status, kind: kind))
        )
        return RustBridge.decode(MailClientRustBridge.TextRes.self, from: json)?.text ?? "neutral"
    }

    public func isOverdue(now: Date = Date()) -> Bool {
        let nowSecs = now.timeIntervalSince1970
        let safeNow = nowSecs.isFinite ? nowSecs : 0
        let json = peCommsCall(
            op: "mail.followup_is_overdue",
            inputJson: RustBridge.encode(
                MailClientRustBridge.FollowupOverdueReq(status: status, dueAt: dueAt, nowEpochSecs: safeNow)
            )
        )
        return RustBridge.decode(MailClientRustBridge.BoolRes.self, from: json)?.value ?? false
    }

    enum CodingKeys: String, CodingKey {
        case id, kind, folder, subject, note, status
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case accountId = "account_id"
        case imapUid = "imap_uid"
        case messageId = "message_id"
        case threadKey = "thread_key"
        case counterpartyEmail = "counterparty_email"
        case counterpartyName = "counterparty_name"
        case dueAt = "due_at"
        case calendarEventId = "calendar_event_id"
        case resolvedAt = "resolved_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        accountId: String? = nil,
        kind: String = "waiting_for",
        folder: String = "INBOX",
        imapUid: Int = 0,
        messageId: String = "",
        threadKey: String = "",
        subject: String = "",
        counterpartyEmail: String = "",
        counterpartyName: String = "",
        note: String = "",
        dueAt: String = "",
        status: String = "active",
        calendarEventId: String? = nil,
        resolvedAt: String? = nil,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.accountId = accountId
        self.kind = kind
        self.folder = folder
        self.imapUid = imapUid
        self.messageId = messageId
        self.threadKey = threadKey
        self.subject = subject
        self.counterpartyEmail = counterpartyEmail
        self.counterpartyName = counterpartyName
        self.note = note
        self.dueAt = dueAt
        self.status = status
        self.calendarEventId = calendarEventId
        self.resolvedAt = resolvedAt
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        accountId = try c.decodeIfPresent(String.self, forKey: .accountId)
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "waiting_for"
        folder = try c.decodeIfPresent(String.self, forKey: .folder) ?? "INBOX"
        imapUid = try c.decodeIfPresent(Int.self, forKey: .imapUid) ?? 0
        messageId = try c.decodeIfPresent(String.self, forKey: .messageId) ?? ""
        threadKey = try c.decodeIfPresent(String.self, forKey: .threadKey) ?? ""
        subject = try c.decodeIfPresent(String.self, forKey: .subject) ?? ""
        counterpartyEmail = try c.decodeIfPresent(String.self, forKey: .counterpartyEmail) ?? ""
        counterpartyName = try c.decodeIfPresent(String.self, forKey: .counterpartyName) ?? ""
        note = try c.decodeIfPresent(String.self, forKey: .note) ?? ""
        dueAt = try c.decodeIfPresent(String.self, forKey: .dueAt) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "active"
        calendarEventId = try c.decodeIfPresent(String.self, forKey: .calendarEventId)
        resolvedAt = try c.decodeIfPresent(String.self, forKey: .resolvedAt)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct MailFollowupsResponse: Codable, Sendable, Equatable, Hashable {
    public var followups: [MailFollowup]

    enum CodingKeys: String, CodingKey {
        case followups
    }

    public init(followups: [MailFollowup] = []) {
        self.followups = followups
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        followups = try c.decodeIfPresent([MailFollowup].self, forKey: .followups) ?? []
    }
}

public struct MailCreateFollowupInput: Codable, Sendable, Equatable, Hashable {
    public var accountId: String?
    public var kind: String
    public var dueAt: String
    public var subject: String
    public var counterpartyEmail: String
    public var counterpartyName: String
    public var folder: String
    public var imapUid: Int
    public var messageId: String
    public var threadKey: String
    public var note: String

    enum CodingKeys: String, CodingKey {
        case kind, subject, folder, note
        case accountId = "account_id"
        case dueAt = "due_at"
        case counterpartyEmail = "counterparty_email"
        case counterpartyName = "counterparty_name"
        case imapUid = "imap_uid"
        case messageId = "message_id"
        case threadKey = "thread_key"
    }

    public init(
        accountId: String? = nil,
        kind: String,
        dueAt: String,
        subject: String = "",
        counterpartyEmail: String = "",
        counterpartyName: String = "",
        folder: String = "INBOX",
        imapUid: Int = 0,
        messageId: String = "",
        threadKey: String = "",
        note: String = ""
    ) {
        self.accountId = accountId
        self.kind = kind
        self.dueAt = dueAt
        self.subject = subject
        self.counterpartyEmail = counterpartyEmail
        self.counterpartyName = counterpartyName
        self.folder = folder
        self.imapUid = imapUid
        self.messageId = messageId
        self.threadKey = threadKey
        self.note = note
    }
}

public struct MailUpdateFollowupInput: Codable, Sendable, Equatable, Hashable {
    public var dueAt: String?
    public var note: String?
    public var status: String?

    enum CodingKeys: String, CodingKey {
        case dueAt = "due_at"
        case note, status
    }

    public init(dueAt: String? = nil, note: String? = nil, status: String? = nil) {
        self.dueAt = dueAt
        self.note = note
        self.status = status
    }
}

// MARK: - Synced Messages & State Patch

/// A locally cached message enriched with sender decision and active follow-up.
public struct MailMessageItem: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var accountId: String
    public var accountEmail: String
    public var folder: String
    public var uidValidity: Int
    public var imapUid: Int
    public var messageId: String
    public var inReplyTo: String
    public var threadKey: String
    public var fromEmail: String
    public var fromName: String
    public var toAddrs: [String]
    public var ccAddrs: [String]
    public var subject: String
    public var snippet: String
    public var dateUtc: String
    public var seen: Bool
    public var flagged: Bool
    public var hasAttachments: Bool
    public var isNewsletter: Bool
    public var listUnsubscribeUrl: String
    public var listUnsubscribePost: String
    public var archived: Bool
    public var snoozedUntil: String?
    public var rawSize: Int64
    public var syncedAt: String
    public var senderDecision: String
    public var activeFollowup: MailFollowup?

    public var senderDisplayName: String {
        let json = peCommsCall(
            op: "mail.sender_display_name",
            inputJson: RustBridge.encode(
                MailClientRustBridge.SenderDisplayReq(fromName: fromName, fromEmail: fromEmail)
            )
        )
        return RustBridge.decode(MailClientRustBridge.TextRes.self, from: json)?.text ?? "Unknown sender"
    }

    public var hasOneClickUnsubscribe: Bool {
        let json = peCommsCall(
            op: "mail.has_one_click_unsubscribe",
            inputJson: RustBridge.encode(
                MailClientRustBridge.UnsubscribeReq(url: listUnsubscribeUrl, postHeader: listUnsubscribePost)
            )
        )
        return RustBridge.decode(MailClientRustBridge.BoolRes.self, from: json)?.value ?? false
    }

    enum CodingKeys: String, CodingKey {
        case id, folder, subject, snippet, seen, flagged, archived
        case accountId = "account_id"
        case accountEmail = "account_email"
        case uidValidity = "uid_validity"
        case imapUid = "imap_uid"
        case messageId = "message_id"
        case inReplyTo = "in_reply_to"
        case threadKey = "thread_key"
        case fromEmail = "from_email"
        case fromName = "from_name"
        case toAddrs = "to_addrs"
        case ccAddrs = "cc_addrs"
        case dateUtc = "date_utc"
        case hasAttachments = "has_attachments"
        case isNewsletter = "is_newsletter"
        case listUnsubscribeUrl = "list_unsubscribe_url"
        case listUnsubscribePost = "list_unsubscribe_post"
        case snoozedUntil = "snoozed_until"
        case rawSize = "raw_size"
        case syncedAt = "synced_at"
        case senderDecision = "sender_decision"
        case activeFollowup = "active_followup"
    }

    public init(
        id: String,
        accountId: String = "",
        accountEmail: String = "",
        folder: String = "INBOX",
        uidValidity: Int = 0,
        imapUid: Int = 0,
        messageId: String = "",
        inReplyTo: String = "",
        threadKey: String = "",
        fromEmail: String = "",
        fromName: String = "",
        toAddrs: [String] = [],
        ccAddrs: [String] = [],
        subject: String = "",
        snippet: String = "",
        dateUtc: String = "",
        seen: Bool = false,
        flagged: Bool = false,
        hasAttachments: Bool = false,
        isNewsletter: Bool = false,
        listUnsubscribeUrl: String = "",
        listUnsubscribePost: String = "",
        archived: Bool = false,
        snoozedUntil: String? = nil,
        rawSize: Int64 = 0,
        syncedAt: String = "",
        senderDecision: String = "",
        activeFollowup: MailFollowup? = nil
    ) {
        self.id = id
        self.accountId = accountId
        self.accountEmail = accountEmail
        self.folder = folder
        self.uidValidity = uidValidity
        self.imapUid = imapUid
        self.messageId = messageId
        self.inReplyTo = inReplyTo
        self.threadKey = threadKey
        self.fromEmail = fromEmail
        self.fromName = fromName
        self.toAddrs = toAddrs
        self.ccAddrs = ccAddrs
        self.subject = subject
        self.snippet = snippet
        self.dateUtc = dateUtc
        self.seen = seen
        self.flagged = flagged
        self.hasAttachments = hasAttachments
        self.isNewsletter = isNewsletter
        self.listUnsubscribeUrl = listUnsubscribeUrl
        self.listUnsubscribePost = listUnsubscribePost
        self.archived = archived
        self.snoozedUntil = snoozedUntil
        self.rawSize = rawSize
        self.syncedAt = syncedAt
        self.senderDecision = senderDecision
        self.activeFollowup = activeFollowup
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        accountId = try c.decodeIfPresent(String.self, forKey: .accountId) ?? ""
        accountEmail = try c.decodeIfPresent(String.self, forKey: .accountEmail) ?? ""
        folder = try c.decodeIfPresent(String.self, forKey: .folder) ?? "INBOX"
        uidValidity = try c.decodeIfPresent(Int.self, forKey: .uidValidity) ?? 0
        imapUid = try c.decodeIfPresent(Int.self, forKey: .imapUid) ?? 0
        messageId = try c.decodeIfPresent(String.self, forKey: .messageId) ?? ""
        inReplyTo = try c.decodeIfPresent(String.self, forKey: .inReplyTo) ?? ""
        threadKey = try c.decodeIfPresent(String.self, forKey: .threadKey) ?? ""
        fromEmail = try c.decodeIfPresent(String.self, forKey: .fromEmail) ?? ""
        fromName = try c.decodeIfPresent(String.self, forKey: .fromName) ?? ""
        toAddrs = try c.decodeIfPresent([String].self, forKey: .toAddrs) ?? []
        ccAddrs = try c.decodeIfPresent([String].self, forKey: .ccAddrs) ?? []
        subject = try c.decodeIfPresent(String.self, forKey: .subject) ?? ""
        snippet = try c.decodeIfPresent(String.self, forKey: .snippet) ?? ""
        dateUtc = try c.decodeIfPresent(String.self, forKey: .dateUtc) ?? ""
        seen = try c.decodeIfPresent(Bool.self, forKey: .seen) ?? false
        flagged = try c.decodeIfPresent(Bool.self, forKey: .flagged) ?? false
        hasAttachments = try c.decodeIfPresent(Bool.self, forKey: .hasAttachments) ?? false
        isNewsletter = try c.decodeIfPresent(Bool.self, forKey: .isNewsletter) ?? false
        listUnsubscribeUrl = try c.decodeIfPresent(String.self, forKey: .listUnsubscribeUrl) ?? ""
        listUnsubscribePost = try c.decodeIfPresent(String.self, forKey: .listUnsubscribePost) ?? ""
        archived = try c.decodeIfPresent(Bool.self, forKey: .archived) ?? false
        snoozedUntil = try c.decodeIfPresent(String.self, forKey: .snoozedUntil)
        rawSize = try c.decodeIfPresent(Int64.self, forKey: .rawSize) ?? 0
        syncedAt = try c.decodeIfPresent(String.self, forKey: .syncedAt) ?? ""
        senderDecision = try c.decodeIfPresent(String.self, forKey: .senderDecision) ?? ""
        activeFollowup = try c.decodeIfPresent(MailFollowup.self, forKey: .activeFollowup)
    }
}

public struct MailMessagesResponse: Codable, Sendable, Equatable, Hashable {
    public var messages: [MailMessageItem]

    enum CodingKeys: String, CodingKey {
        case messages
    }

    public init(messages: [MailMessageItem] = []) {
        self.messages = messages
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        messages = try c.decodeIfPresent([MailMessageItem].self, forKey: .messages) ?? []
    }
}

public struct MailMessageStatePatch: Codable, Sendable, Equatable, Hashable {
    public var seen: Bool?
    public var flagged: Bool?
    public var archived: Bool?
    public var moveToFolder: String?

    enum CodingKeys: String, CodingKey {
        case seen, flagged, archived
        case moveToFolder = "move_to_folder"
    }

    public init(
        seen: Bool? = nil,
        flagged: Bool? = nil,
        archived: Bool? = nil,
        moveToFolder: String? = nil
    ) {
        self.seen = seen
        self.flagged = flagged
        self.archived = archived
        self.moveToFolder = moveToFolder
    }
}

// MARK: - Sender Screener, Newsletter Digest & Unsubscribe Models

public struct MailSenderDecision: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var senderEmail: String
    public var decision: String
    public var note: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, decision, note
        case senderEmail = "sender_email"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        senderEmail: String = "",
        decision: String = "allow",
        note: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.senderEmail = senderEmail
        self.decision = decision
        self.note = note
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        senderEmail = try c.decodeIfPresent(String.self, forKey: .senderEmail) ?? ""
        decision = try c.decodeIfPresent(String.self, forKey: .decision) ?? ""
        note = try c.decodeIfPresent(String.self, forKey: .note) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct MailSenderDecisionsResponse: Codable, Sendable, Equatable, Hashable {
    public var senders: [MailSenderDecision]

    enum CodingKeys: String, CodingKey {
        case senders
    }

    public init(senders: [MailSenderDecision] = []) {
        self.senders = senders
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        senders = try c.decodeIfPresent([MailSenderDecision].self, forKey: .senders) ?? []
    }
}

public struct MailNewsletterGroup: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { senderEmail }
    public var senderEmail: String
    public var senderName: String
    public var messageCount: Int
    public var unreadCount: Int
    public var latestDate: String
    public var latestSubject: String
    public var listUnsubscribeUrl: String
    public var listUnsubscribePost: String
    public var oneClickSupported: Bool
    public var decision: String
    public var messages: [MailMessageItem]

    public var displayName: String {
        let json = peCommsCall(
            op: "mail.effective_display_name",
            inputJson: RustBridge.encode(
                MailClientRustBridge.EffectiveDisplayNameReq(displayName: senderName, fallbackEmail: senderEmail)
            )
        )
        return RustBridge.decode(MailClientRustBridge.TextRes.self, from: json)?.text ?? senderEmail
    }

    enum CodingKeys: String, CodingKey {
        case decision, messages
        case senderEmail = "sender_email"
        case senderName = "sender_name"
        case messageCount = "message_count"
        case unreadCount = "unread_count"
        case latestDate = "latest_date"
        case latestSubject = "latest_subject"
        case listUnsubscribeUrl = "list_unsubscribe_url"
        case listUnsubscribePost = "list_unsubscribe_post"
        case oneClickSupported = "one_click_supported"
    }

    public init(
        senderEmail: String,
        senderName: String = "",
        messageCount: Int = 0,
        unreadCount: Int = 0,
        latestDate: String = "",
        latestSubject: String = "",
        listUnsubscribeUrl: String = "",
        listUnsubscribePost: String = "",
        oneClickSupported: Bool = false,
        decision: String = "",
        messages: [MailMessageItem] = []
    ) {
        self.senderEmail = senderEmail
        self.senderName = senderName
        self.messageCount = messageCount
        self.unreadCount = unreadCount
        self.latestDate = latestDate
        self.latestSubject = latestSubject
        self.listUnsubscribeUrl = listUnsubscribeUrl
        self.listUnsubscribePost = listUnsubscribePost
        self.oneClickSupported = oneClickSupported
        self.decision = decision
        self.messages = messages
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        senderEmail = try c.decodeIfPresent(String.self, forKey: .senderEmail) ?? ""
        senderName = try c.decodeIfPresent(String.self, forKey: .senderName) ?? ""
        messageCount = try c.decodeIfPresent(Int.self, forKey: .messageCount) ?? 0
        unreadCount = try c.decodeIfPresent(Int.self, forKey: .unreadCount) ?? 0
        latestDate = try c.decodeIfPresent(String.self, forKey: .latestDate) ?? ""
        latestSubject = try c.decodeIfPresent(String.self, forKey: .latestSubject) ?? ""
        listUnsubscribeUrl = try c.decodeIfPresent(String.self, forKey: .listUnsubscribeUrl) ?? ""
        listUnsubscribePost = try c.decodeIfPresent(String.self, forKey: .listUnsubscribePost) ?? ""
        oneClickSupported = try c.decodeIfPresent(Bool.self, forKey: .oneClickSupported) ?? false
        decision = try c.decodeIfPresent(String.self, forKey: .decision) ?? ""
        messages = try c.decodeIfPresent([MailMessageItem].self, forKey: .messages) ?? []
    }
}

public struct MailNewsletterDigest: Codable, Sendable, Equatable, Hashable {
    public var totalMessages: Int
    public var totalSenders: Int
    public var groups: [MailNewsletterGroup]

    enum CodingKeys: String, CodingKey {
        case totalMessages = "total_messages"
        case totalSenders = "total_senders"
        case groups
    }

    public init(
        totalMessages: Int = 0,
        totalSenders: Int = 0,
        groups: [MailNewsletterGroup] = []
    ) {
        self.totalMessages = totalMessages
        self.totalSenders = totalSenders
        self.groups = groups
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        totalMessages = try c.decodeIfPresent(Int.self, forKey: .totalMessages) ?? 0
        totalSenders = try c.decodeIfPresent(Int.self, forKey: .totalSenders) ?? 0
        groups = try c.decodeIfPresent([MailNewsletterGroup].self, forKey: .groups) ?? []
    }
}

public struct MailUnsubscribeResult: Codable, Sendable, Equatable, Hashable {
    public var senderEmail: String
    public var method: String
    public var url: String
    public var oneClick: Bool
    public var executed: Bool
    public var statusCode: Int
    public var decision: String
    public var note: String

    enum CodingKeys: String, CodingKey {
        case method, url, executed, decision, note
        case senderEmail = "sender_email"
        case oneClick = "one_click"
        case statusCode = "status_code"
    }

    public init(
        senderEmail: String = "",
        method: String = "",
        url: String = "",
        oneClick: Bool = false,
        executed: Bool = false,
        statusCode: Int = 0,
        decision: String = "",
        note: String = ""
    ) {
        self.senderEmail = senderEmail
        self.method = method
        self.url = url
        self.oneClick = oneClick
        self.executed = executed
        self.statusCode = statusCode
        self.decision = decision
        self.note = note
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        senderEmail = try c.decodeIfPresent(String.self, forKey: .senderEmail) ?? ""
        method = try c.decodeIfPresent(String.self, forKey: .method) ?? ""
        url = try c.decodeIfPresent(String.self, forKey: .url) ?? ""
        oneClick = try c.decodeIfPresent(Bool.self, forKey: .oneClick) ?? false
        executed = try c.decodeIfPresent(Bool.self, forKey: .executed) ?? false
        statusCode = try c.decodeIfPresent(Int.self, forKey: .statusCode) ?? 0
        decision = try c.decodeIfPresent(String.self, forKey: .decision) ?? ""
        note = try c.decodeIfPresent(String.self, forKey: .note) ?? ""
    }
}

// MARK: - Private Request Bodies

private struct SetSenderDecisionBody: Codable, Sendable, Equatable {
    var decision: String
    var note: String
}

private struct UnsubscribeBody: Codable, Sendable, Equatable {
    var senderEmail: String
    var unsubscribeUrl: String
    var unsubscribePost: String
    var dryRun: Bool

    enum CodingKeys: String, CodingKey {
        case senderEmail = "sender_email"
        case unsubscribeUrl = "unsubscribe_url"
        case unsubscribePost = "unsubscribe_post"
        case dryRun = "dry_run"
    }
}

// MARK: - RFC 3339 Formatting Helper

public enum MailClientDate: Sendable {
    public static func iso8601String(from date: Date) -> String {
        let secs = date.timeIntervalSince1970
        let epochSecs: Int64 = secs.isFinite ? Int64(floor(secs)) : 0
        let json = peCommsCall(
            op: "mail.iso8601_string",
            inputJson: RustBridge.encode(MailClientRustBridge.IsoReq(epochSecs: epochSecs))
        )
        return RustBridge.decode(MailClientRustBridge.TextRes.self, from: json)?.text ?? ""
    }
}

// MARK: - API Request Builders

public enum MailClientAPI {
    public static let mailInvalidation = QueryInvalidation(prefixes: [["mail"], ["home"]])

    /// GET /api/v1/mail/providers
    public static func providers() -> APIRequest<MailProvidersResponse> {
        APIRequest.get("/mail/providers")
    }

    /// GET /api/v1/mail/accounts
    public static func listAccounts() -> APIRequest<MailAccountsResponse> {
        APIRequest.get("/mail/accounts")
    }

    /// POST /api/v1/mail/accounts
    public static func createAccount(_ input: MailCreateAccountInput) -> APIRequest<MailAccountSummary> {
        APIRequest.post("/mail/accounts", body: .json(input))
    }

    /// PATCH /api/v1/mail/accounts/{id}
    public static func updateAccount(id: String, _ input: MailUpdateAccountInput) -> APIRequest<MailAccountSummary> {
        APIRequest.patch("/mail/accounts/\(APIPath.escape(id))", template: "/mail/accounts/{id}", body: .json(input))
    }

    /// DELETE /api/v1/mail/accounts/{id}
    public static func deleteAccount(id: String) -> APIRequest<APIEmpty> {
        APIRequest.delete("/mail/accounts/\(APIPath.escape(id))", template: "/mail/accounts/{id}", decode: .empty)
    }

    /// POST /api/v1/mail/accounts/{id}/primary
    public static func setPrimaryAccount(id: String) -> APIRequest<MailAccountSummary> {
        APIRequest.post("/mail/accounts/\(APIPath.escape(id))/primary", template: "/mail/accounts/{id}/primary")
    }

    /// POST /api/v1/mail/accounts/{id}/sync
    public static func syncAccount(id: String) -> APIRequest<MailSyncResult> {
        APIRequest.post("/mail/accounts/\(APIPath.escape(id))/sync", template: "/mail/accounts/{id}/sync")
    }

    /// GET /api/v1/mail/folders
    public static func listFolders(accountId: String? = nil) -> APIRequest<MailFoldersResponse> {
        APIRequest.get("/mail/folders", query: APIQuery.items(("account_id", accountId)))
    }

    /// GET /api/v1/mail/messages
    public static func listMessages(
        accountId: String? = nil,
        folder: String? = nil,
        query: String? = nil,
        unread: Bool? = nil,
        flagged: Bool? = nil,
        newsletters: Bool? = nil,
        includeArchived: Bool? = nil,
        screener: Bool? = nil,
        limit: Int? = nil,
        offset: Int? = nil
    ) -> APIRequest<MailMessagesResponse> {
        APIRequest.get(
            "/mail/messages",
            query: APIQuery.items(
                ("account_id", accountId),
                ("folder", folder),
                ("q", query),
                ("unread", unread),
                ("flagged", flagged),
                ("newsletters", newsletters),
                ("include_archived", includeArchived),
                ("screener", screener),
                ("limit", limit),
                ("offset", offset)
            )
        )
    }

    /// PATCH /api/v1/mail/messages/{id}
    public static func updateMessageState(id: String, _ patch: MailMessageStatePatch) -> APIRequest<MailMessageItem> {
        APIRequest.patch("/mail/messages/\(APIPath.escape(id))", template: "/mail/messages/{id}", body: .json(patch))
    }

    /// GET /api/v1/mail/followups
    public static func listFollowups(
        status: String? = nil,
        kind: String? = nil,
        limit: Int? = nil
    ) -> APIRequest<MailFollowupsResponse> {
        APIRequest.get(
            "/mail/followups",
            query: APIQuery.items(("status", status), ("kind", kind), ("limit", limit))
        )
    }

    /// GET /api/v1/mail/followups/due
    public static func listDueFollowups(limit: Int? = nil) -> APIRequest<MailFollowupsResponse> {
        APIRequest.get("/mail/followups/due", query: APIQuery.items(("limit", limit)))
    }

    /// POST /api/v1/mail/followups
    public static func createFollowup(_ input: MailCreateFollowupInput) -> APIRequest<MailFollowup> {
        APIRequest.post("/mail/followups", body: .json(input))
    }

    /// PATCH /api/v1/mail/followups/{id}
    public static func updateFollowup(id: String, _ input: MailUpdateFollowupInput) -> APIRequest<MailFollowup> {
        APIRequest.patch("/mail/followups/\(APIPath.escape(id))", template: "/mail/followups/{id}", body: .json(input))
    }

    /// GET /api/v1/mail/newsletters/digest
    public static func newsletterDigest(limit: Int? = nil) -> APIRequest<MailNewsletterDigest> {
        APIRequest.get("/mail/newsletters/digest", query: APIQuery.items(("limit", limit)))
    }

    /// GET /api/v1/mail/senders
    public static func listSenderDecisions() -> APIRequest<MailSenderDecisionsResponse> {
        APIRequest.get("/mail/senders")
    }

    /// PUT /api/v1/mail/senders/{email}
    public static func setSenderDecision(
        email: String,
        decision: String,
        note: String = ""
    ) -> APIRequest<MailSenderDecision> {
        APIRequest.put(
            "/mail/senders/\(APIPath.escape(email))",
            template: "/mail/senders/{email}",
            body: .json(SetSenderDecisionBody(decision: decision, note: note))
        )
    }

    /// POST /api/v1/mail/unsubscribe
    public static func unsubscribe(
        senderEmail: String,
        unsubscribeUrl: String,
        unsubscribePost: String = "",
        dryRun: Bool = false
    ) -> APIRequest<MailUnsubscribeResult> {
        APIRequest.post(
            "/mail/unsubscribe",
            body: .json(
                UnsubscribeBody(
                    senderEmail: senderEmail,
                    unsubscribeUrl: unsubscribeUrl,
                    unsubscribePost: unsubscribePost,
                    dryRun: dryRun
                )
            )
        )
    }
}

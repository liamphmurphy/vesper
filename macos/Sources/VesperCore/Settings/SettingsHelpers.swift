import Foundation
import VesperClient

// MARK: - Memory helpers (`web/lib/memory-ui.ts`)

public struct MemoryImportParseResult: Sendable, Equatable {
    public var entries: [API.MemoryImportEntry]
    public var skipped: Int
    public var error: String?

    public init(entries: [API.MemoryImportEntry], skipped: Int, error: String? = nil) {
        self.entries = entries
        self.skipped = skipped
        self.error = error
    }
}

public enum MemoryUIHelpers {
    public static let memoryTypes: [String] = shSetMemoryTypes()
    public static let personaMemoryTypes: [String] = shSetMemoryPersonaTypes()
    public static let importMax = 200

    public static let importPrompt = shSetMemoryImportPrompt()

    public static func typeLabel(_ t: String) -> String {
        shSetMemoryTypeLabel(t: t)
    }

    /// `"a, B ,a,,c"` -> `["a", "b", "c"]`: lowercase, trimmed, `#` stripped, deduped, <=40 chars, max 12.
    public static func parseTags(_ text: String) -> [String] {
        shSetMemoryParseTags(text: text)
    }

    public static func exportMarkdown(memories: [API.Memory], exportedAt: String) -> String {
        let items = memories.map { m in
            ShSetMemoryExportItem(
                id: m.id,
                title: m.title,
                summary: m.summary,
                body: m.body,
                kind: m.type,
                tags: m.tags,
                source: m.source,
                createdAt: m.createdAt,
                updatedAt: m.updatedAt,
                personaId: m.personaId,
                supersededBy: m.supersededBy
            )
        }
        return shSetMemoryExportMarkdown(memories: items, exportedAt: exportedAt)
    }

    public static func parseImport(_ text: String) -> MemoryImportParseResult {
        let res = shSetMemoryParseImport(text: text)
        return MemoryImportParseResult(
            entries: res.entries.map {
                API.MemoryImportEntry(body: $0.body, summary: $0.summary, tags: $0.tags, title: $0.title, type: $0.kind)
            },
            skipped: Int(res.skipped),
            error: res.error
        )
    }
}

// MARK: - Persona helpers (`web/lib/persona-ui.ts`)

public struct PersonaToneInfo: Sendable, Equatable, Identifiable {
    public let value: API.PersonaTone
    public let label: String
    public let hint: String
    public let sample: [String]
    public var id: String { value.rawValue }
}

public struct PersonaContrastWarning: Sendable, Equatable {
    public let ratio: String
    public let suggestion: String
}

public enum PersonaUIHelpers {
    public static let nameMax = 60
    public static let instructionsMax = 2000
    public static let maxPersonas = 40
    public static let avatarMaxBytes = 1_048_576
    public static let avatarHint = "PNG, JPG or WebP · up to 1 MB · shown as a circle."
    public static let builtinColor = "#9b8cff"
    public static let chatBg = "#1e1e1e"
    public static let maxRepos = 10
    public static let repoMaxLength = 500
    public static let credentialsHint = "Don’t put a token in the URL. Store it in Settings → Credentials & API Secrets instead."
    public static let repoFormatHint = "Use https://host/owner/repo, ssh://git@host/owner/repo or git@host:owner/repo."

    public static let presetColors: [String] = shSetPersonaPresetColors()

    public static let tones: [PersonaToneInfo] = shSetPersonaTones().map {
        PersonaToneInfo(
            value: API.PersonaTone(rawValue: $0.value),
            label: $0.label,
            hint: $0.hint,
            sample: $0.sample
        )
    }

    public static func toneLabel(_ tone: API.PersonaTone) -> String {
        shSetPersonaToneLabel(tone: tone.rawValue)
    }

    public static func parseHex(_ input: String) -> String? {
        shSetPersonaParseHex(input: input)
    }

    public static func unusedPreset(in personas: [API.Persona]) -> String {
        shSetPersonaUnusedPreset(usedColors: personas.map(\.color))
    }

    public static func contrastWarning(hex: String, against bg: String = chatBg) -> PersonaContrastWarning? {
        shSetPersonaContrastWarning(hex: hex, bg: bg).map {
            PersonaContrastWarning(ratio: $0.ratio, suggestion: $0.suggestion)
        }
    }

    public static func initial(for name: String) -> String {
        shSetPersonaInitial(name: name)
    }

    public static func sortPersonas(_ personas: [API.Persona]) -> [API.Persona] {
        let indices = shSetPersonaSortIndices(isDefault: personas.map(\.isDefault), names: personas.map(\.name))
        return indices.map { personas[Int($0)] }
    }

    public static func deleteConsequence(chatCount: Int) -> String {
        shSetPersonaDeleteConsequence(chatCount: Int64(chatCount))
    }

    public enum RepoCheckResult: Equatable {
        case ok(String)
        case error(String)
    }

    public static func checkRepoURL(_ input: String) -> RepoCheckResult {
        switch shSetPersonaCheckRepoUrl(input: input) {
        case .ok(let url): return .ok(url)
        case .error(let msg): return .error(msg)
        }
    }

    public static func addRepo(to repos: [String], input: String) -> Result<[String], RepoAddError> {
        switch shSetPersonaAddRepo(repos: repos, input: input) {
        case .ok(let next): return .success(next)
        case .error(let msg): return .failure(RepoAddError(message: msg))
        }
    }

    public struct RepoAddError: Error, LocalizedError, Equatable {
        public let message: String
        public var errorDescription: String? { message }
    }

    public static func validateAvatarData(_ data: Data, fileName: String, contentType: String? = nil) -> String? {
        shSetPersonaValidateAvatar(byteCount: Int64(data.count), fileName: fileName, contentType: contentType)
    }
}

// MARK: - Provider & API Secrets helpers (`web/lib/settings.ts` & `web/lib/secrets-ui.ts`)

public struct ProviderConnection: Sendable, Equatable, Identifiable {
    public let name: String
    public let label: String
    public let symbolName: String
    public let unlocks: [String]
    public let without: String
    public let required: Bool
    public let signIn: API.SignInProvider?

    public var id: String { name }
}

public enum ProviderConnectionState: Equatable, Sendable {
    case set(API.SecretInfo)
    case projects([String])
    case unset
}

public enum SignInViewState: Equatable, Sendable {
    case starting
    case open(url: String, code: String, pasteBack: Bool)
    case verifying
    case done
    case failed(message: String)
}

public enum ProviderSecretsHelpers {
    public static let connections: [ProviderConnection] = shSetProviderConnections().map {
        ProviderConnection(
            name: $0.name,
            label: $0.label,
            symbolName: $0.symbolName,
            unlocks: $0.unlocks,
            without: $0.without,
            required: $0.required,
            signIn: $0.signIn.map(API.SignInProvider.init(rawValue:))
        )
    }

    public static let signInSteps: [API.SignInProvider: String] = {
        var out: [API.SignInProvider: String] = [:]
        for key in ["claude", "codex", "antigravity", "github"] {
            if let step = shSetProviderSignInStep(provider: key) {
                out[API.SignInProvider(rawValue: key)] = step
            }
        }
        return out
    }()

    public static func connectionState(_ secrets: [API.SecretInfo], name: String) -> ProviderConnectionState {
        if let ws = secrets.first(where: { $0.name == name }) {
            return .set(ws)
        }
        return .unset
    }

    public static func missingConnections(_ secrets: [API.SecretInfo]) -> [ProviderConnection] {
        let missingNames = Set(shSetProviderMissingConnectionNames(presentNames: secrets.map(\.name)))
        return connections.filter { missingNames.contains($0.name) }
    }

    public static func otherSecrets(_ secrets: [API.SecretInfo]) -> [API.SecretInfo] {
        secrets.filter { !shSetProviderIsKnownConnection(name: $0.name) }
    }

    public static func savedMessage(name: String) -> String {
        shSetProviderSavedMessage(name: name)
    }

    public static func signInView(_ s: API.SignIn) -> SignInViewState {
        switch shSetProviderSignInView(
            status: s.status.rawValue,
            error: s.error,
            url: s.url,
            userCode: s.userCode,
            needsCode: s.needsCode
        ) {
        case .starting: return .starting
        case .open(let url, let code, let pasteBack): return .open(url: url, code: code, pasteBack: pasteBack)
        case .verifying: return .verifying
        case .done: return .done
        case .failed(let message): return .failed(message: message)
        }
    }
}

public enum SettingsBadgeTone: Sendable, Equatable {
    case done, human, blocked, neutral

    init(ffi: String) {
        switch ffi {
        case "done": self = .done
        case "human": self = .human
        case "blocked": self = .blocked
        default: self = .neutral
        }
    }
}

public struct APISecretOAuthPreset: Sendable, Equatable, Identifiable {
    public let value: String
    public let label: String
    public let authorizeUrl: String
    public let tokenUrl: String
    public let hosts: [String]
    public let scopesHint: String
    public let scopesRequired: Bool
    public var id: String { value }
}

public enum APISecretsHelpers {
    public static let placements: [(value: API.ApiSecretPlacement, label: String)] = [
        (.bearer, "Bearer token"),
        (.header, "Custom header"),
        (.query, "Query param"),
        (.basic, "Basic auth"),
    ]

    public static let policies: [(value: API.ApiSecretPolicy, label: String)] = [
        (.allow, "Allow"),
        (.ask, "Ask"),
        (.off, "Off"),
    ]

    public static let readMethods = "GET, HEAD"
    public static let writeMethods = "POST, PUT, PATCH, DELETE"

    public static let oauthPresets: [APISecretOAuthPreset] = shSetApiSecretOauthPresets().map {
        APISecretOAuthPreset(
            value: $0.value,
            label: $0.label,
            authorizeUrl: $0.authorizeUrl,
            tokenUrl: $0.tokenUrl,
            hosts: $0.hosts,
            scopesHint: $0.scopesHint,
            scopesRequired: $0.scopesRequired
        )
    }

    public static func sentAs(placement: API.ApiSecretPlacement, key: String, handle: String) -> String {
        shSetApiSecretSentAs(placement: placement.rawValue, key: key, handle: handle)
    }

    public static func placementLabel(placement: API.ApiSecretPlacement, key: String) -> String {
        shSetApiSecretPlacementLabel(placement: placement.rawValue, key: key)
    }

    public static func handleFor(name: String) -> String {
        shSetApiSecretHandleFor(name: name)
    }

    public static func hostOf(_ raw: String) -> String? {
        shSetApiSecretHostOf(raw: raw)
    }

    public static func jwtExpiry(_ value: String) -> Date? {
        shSetApiSecretJwtExpiryEpoch(value: value).map { Date(timeIntervalSince1970: $0) }
    }

    public static func expiryPill(_ expiresAt: String?, now: Date = Date()) -> (label: String, tone: SettingsBadgeTone)? {
        shSetApiSecretExpiryPill(expiresAt: expiresAt, nowEpochSecs: now.timeIntervalSince1970).map {
            ($0.label, SettingsBadgeTone(ffi: $0.tone))
        }
    }

    public static func expiryText(_ expiresAt: Date?, now: Date = Date()) -> String {
        shSetApiSecretExpiryText(
            expiresAtEpochSecs: expiresAt?.timeIntervalSince1970,
            nowEpochSecs: now.timeIntervalSince1970
        )
    }

    public static func splitScopes(_ raw: String) -> [String] {
        shSetApiSecretSplitScopes(raw: raw)
    }

    public static func oauthStatus(_ oauth: API.ApiSecretOAuth?) -> (label: String, tone: SettingsBadgeTone, action: String)? {
        guard let oauth else { return nil }
        let s = shSetApiSecretOauthStatus(signedInAt: oauth.signedInAt, error: oauth.error)
        return (s.label, SettingsBadgeTone(ffi: s.tone), s.action)
    }

    static func parseISODate(_ raw: String) -> Date? {
        let f1 = ISO8601DateFormatter()
        f1.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let d = f1.date(from: raw) { return d }
        let f2 = ISO8601DateFormatter()
        f2.formatOptions = [.withInternetDateTime]
        return f2.date(from: raw)
    }
}

// MARK: - Workspace Setup & Image Engine helpers (`web/lib/setup.ts` & `web/lib/image-engine.ts`)

public struct SetupChecklistItem: Sendable, Equatable, Identifiable {
    public let id: String
    public let label: String
    public let href: String
    public let linkLabel: String
    public let done: Bool
    public let detail: String
}

public struct ImageEngineChoice: Sendable, Equatable, Identifiable {
    public let value: API.ImageEngineSettings.Engine
    public let label: String
    public let detail: String
    public var id: String { value.rawValue }
}

public enum WorkspaceSetupHelpers {
    public static func imageEngineChoices(_ options: [API.ImageEngineSettings.OptionsItem]) -> [ImageEngineChoice] {
        let inputs = options.map {
            ShSetImageEngineOptionInput(
                engine: $0.engine.rawValue,
                label: $0.label,
                available: $0.available,
                model: $0.model,
                reason: $0.reason
            )
        }
        return shSetImageEngineChoices(options: inputs).map {
            ImageEngineChoice(
                value: API.ImageEngineSettings.Engine(rawValue: $0.value),
                label: $0.label,
                detail: $0.detail
            )
        }
    }

    public static func activeImageEngineSummary(_ settings: API.ImageEngineSettings) -> String {
        let inputs = settings.options.map {
            ShSetImageEngineOptionInput(
                engine: $0.engine.rawValue,
                label: $0.label,
                available: $0.available,
                model: $0.model,
                reason: $0.reason
            )
        }
        return shSetActiveImageEngineSummary(engine: settings.engine.rawValue, options: inputs)
    }

    public static func harnessHealth(_ groups: [API.ChatHarnessModels]) -> (ready: Bool, checking: Bool, reasons: [String]) {
        let inputs = groups.map {
            ShSetHarnessModelHealthInput(
                label: $0.label,
                available: $0.available,
                checking: $0.checking == true,
                unavailableReason: $0.unavailableReason
            )
        }
        let res = shSetHarnessHealth(groups: inputs)
        return (ready: res.ready, checking: res.checking, reasons: res.reasons)
    }

    public static func checklist(
        reposCount: Int,
        firstWorkSpaceId: String?,
        harnessSecretSet: Bool,
        harnessModels: [API.ChatHarnessModels],
        runner: API.RunnerStatus?
    ) -> [SetupChecklistItem] {
        let modelInputs = harnessModels.map {
            ShSetHarnessModelHealthInput(
                label: $0.label,
                available: $0.available,
                checking: $0.checking == true,
                unavailableReason: $0.unavailableReason
            )
        }
        let runnerInputs = (runner?.runners ?? []).map {
            ShSetRunnerSlotInput(backend: $0.backend.rawValue, maxConcurrent: Int64($0.maxConcurrent))
        }
        return shSetSetupChecklist(
            reposCount: Int64(reposCount),
            firstWorkSpaceId: firstWorkSpaceId,
            harnessSecretSet: harnessSecretSet,
            harnessModels: modelInputs,
            runnerOnline: runner?.online ?? false,
            runnerStarting: runner?.starting == true,
            runners: runnerInputs
        ).map {
            SetupChecklistItem(
                id: $0.id,
                label: $0.label,
                href: $0.href,
                linkLabel: $0.linkLabel,
                done: $0.done,
                detail: $0.detail
            )
        }
    }
}

// MARK: - Dev Workspace helpers (`web/lib/dev-workspace.ts`)

public enum DevWorkspaceHelpers {
    public static func statusTone(_ state: API.DevWorkspace.State) -> SettingsBadgeTone {
        SettingsBadgeTone(ffi: shSetDevWorkspaceStatusTone(state: state.rawValue))
    }

    public static func statusLabel(enabled: Bool, state: API.DevWorkspace.State, step: String?) -> String {
        shSetDevWorkspaceStatusLabel(enabled: enabled, state: state.rawValue, step: step)
    }

    public static func filterRepos(_ repos: [API.DevWorkspaceRepo], query: String) -> [API.DevWorkspaceRepo] {
        let indices = shSetDevWorkspaceFilterIndices(
            repoUrls: repos.map(\.repoUrl),
            directories: repos.map(\.directory),
            query: query
        )
        return indices.map { repos[Int($0)] }
    }
}

import Foundation
import VesperClient

// MARK: - Memory helpers

public enum MemoryUIHelpers {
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

// MARK: - Persona helpers

extension PersonaToneInfo: Identifiable {
    public var id: String { value.rawValue }
}

public typealias PersonaContrastWarning = ShSetPersonaContrastWarning

public enum PersonaUIHelpers {
    public static let nameMax = 60
    public static let maxPersonas = 40
    public static let chatBg = "#1e1e1e"

    public static let tones: [PersonaToneInfo] = shSetPersonaTones().map {
        PersonaToneInfo(
            value: API.PersonaTone(rawValue: $0.value),
            label: $0.label,
            hint: $0.hint,
            sample: $0.sample
        )
    }

    public static func contrastWarning(hex: String, against bg: String = chatBg) -> PersonaContrastWarning? {
        shSetPersonaContrastWarning(hex: hex, bg: bg)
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

    public struct RepoAddError: Error, LocalizedError, Equatable {
        public let message: String
        public var errorDescription: String? { message }
    }
}

// MARK: - Provider & API Secrets helpers

extension ProviderConnection: Identifiable {
    public var id: String { name }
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

    public static func missingConnections(_ secrets: [API.SecretInfo]) -> [ProviderConnection] {
        let missingNames = Set(shSetProviderMissingConnectionNames(presentNames: secrets.map(\.name)))
        return connections.filter { missingNames.contains($0.name) }
    }
}

extension ShSetApiSecretOAuthPreset: Identifiable {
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

    public static func jwtExpiry(_ value: String) -> Date? {
        shSetApiSecretJwtExpiryEpoch(value: value).map { Date(timeIntervalSince1970: $0) }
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

// MARK: - Workspace Setup & Image Engine helpers

public typealias SetupChecklistItem = ShSetSetupChecklistItem

extension ShSetSetupChecklistItem: Identifiable {}

extension ImageEngineChoice: Identifiable {
    public var id: String { value.rawValue }
}

public enum WorkspaceSetupHelpers {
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
        let runnerInputs = (runner?.runners ?? []).filter { $0.online != false }.map {
            ShSetRunnerSlotInput(backend: $0.backend, maxConcurrent: Int64($0.maxConcurrent))
        }
        return shSetSetupChecklist(
            reposCount: Int64(reposCount),
            firstWorkSpaceId: firstWorkSpaceId,
            harnessSecretSet: harnessSecretSet,
            harnessModels: modelInputs,
            runnerOnline: runner?.online ?? false,
            runnerStarting: runner?.starting == true,
            runners: runnerInputs
        )
    }
}

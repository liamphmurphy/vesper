import Foundation
import VesperClient

/// Pure logic for automatic subagent tier routing and per-harness Deep / Standard / Fast model ladders.
public enum SubagentTierRulesLogic {
    public struct HarnessSpec: Sendable, Equatable, Identifiable {
        public let id: String
        public let label: String
        public init(id: String, label: String) {
            self.id = id
            self.label = label
        }
    }

    public enum TierKey: String, CaseIterable, Sendable, Identifiable {
        case deep
        case standard
        case fast

        public var id: String { rawValue }
        public var label: String {
            shSetSubagentTierLabel(tier: rawValue)
        }
    }

    public static let harnesses: [HarnessSpec] = shSetSubagentHarnesses().map {
        HarnessSpec(id: $0.id, label: $0.label)
    }

    private static func ffiEntry(_ entry: API.SubagentTierModels) -> ShSetSubagentTierModels {
        ShSetSubagentTierModels(deep: entry.deep, standard: entry.standard, fast: entry.fast)
    }

    private static func apiEntry(_ entry: ShSetSubagentTierModels) -> API.SubagentTierModels {
        API.SubagentTierModels(deep: entry.deep, fast: entry.fast, standard: entry.standard)
    }

    /// Filters out orchestrator wrapper entries when choosing subagent target models.
    public static func selectableModels(_ models: [API.ChatModel]?) -> [API.ChatModel] {
        guard let models, !models.isEmpty else { return [] }
        let indices = shSetSubagentSelectableModelIndices(ids: models.map(\.id), labels: models.map(\.label))
        return indices.map { models[Int($0)] }
    }

    /// True when a configured model ID is no longer present in a loaded non-empty live catalog.
    public static func isStaleModel(_ modelId: String?, catalog: [API.ChatModel]?) -> Bool {
        shSetSubagentIsStaleModel(modelId: modelId, catalogIds: catalog?.map(\.id) ?? [])
    }

    public static func model(for tier: TierKey, in entry: API.SubagentTierModels?) -> String {
        shSetSubagentModelForTier(tier: tier.rawValue, entry: entry.map(ffiEntry))
    }

    public static func hasCustomRules(_ entry: API.SubagentTierModels?) -> Bool {
        shSetSubagentHasCustomRules(entry: entry.map(ffiEntry))
    }

    /// Returns an updated rules map with empty strings trimmed and empty harness entries removed.
    public static func settingModel(
        in rules: [String: API.SubagentTierModels]?,
        harness: String,
        tier: TierKey,
        modelId: String
    ) -> [String: API.SubagentTierModels] {
        let ffiRules = (rules ?? [:]).mapValues(ffiEntry)
        return shSetSubagentSettingModel(rules: ffiRules, harness: harness, tier: tier.rawValue, modelId: modelId)
            .mapValues(apiEntry)
    }

    /// Returns an updated rules map with the given harness rule removed.
    public static func clearingHarness(
        in rules: [String: API.SubagentTierModels]?,
        harness: String
    ) -> [String: API.SubagentTierModels] {
        let ffiRules = (rules ?? [:]).mapValues(ffiEntry)
        return shSetSubagentClearingHarness(rules: ffiRules, harness: harness)
            .mapValues(apiEntry)
    }
}

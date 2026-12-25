import Foundation
import VesperClient

/// Pure logic for automatic subagent tier routing and per-harness Deep / Standard / Fast model ladders.
public enum SubagentTierRulesLogic {
    public typealias HarnessSpec = ShSetSubagentHarnessSpec

    public enum TierKey: String, CaseIterable, Sendable, Identifiable {
        case deep
        case standard
        case fast

        public var id: String { rawValue }
        public var label: String {
            shSetSubagentTierLabel(tier: rawValue)
        }
    }

    public static let harnesses: [HarnessSpec] = shSetSubagentHarnesses()

    private static func ffiEntry(_ entry: API.SubagentTierModels) -> ShSetSubagentTierModels {
        ShSetSubagentTierModels(deep: entry.deep, standard: entry.standard, fast: entry.fast)
    }

    public static func model(for tier: TierKey, in entry: API.SubagentTierModels?) -> String {
        shSetSubagentModelForTier(tier: tier.rawValue, entry: entry.map(ffiEntry))
    }
}

extension ShSetSubagentHarnessSpec: Identifiable {}

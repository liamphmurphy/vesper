import Foundation

/// Pure logic for Space Coordinator thread bucketing, budget formatting, and inbox ID parsing.
public enum SpaceCoordinatorLogic {
    public enum Bucket: String, CaseIterable, Sendable, Identifiable {
        case waitingOnYou
        case working
        case readyForReview
        case resolved

        public var id: String { rawValue }

        public var label: String {
            switch self {
            case .waitingOnYou: "Waiting on You"
            case .working: "Working"
            case .readyForReview: "Ready for Review"
            case .resolved: "Resolved"
            }
        }
    }

    public struct GroupedThreads: Equatable, Sendable {
        public var waitingOnYou: [API.SpaceCoordinatorThread]
        public var working: [API.SpaceCoordinatorThread]
        public var readyForReview: [API.SpaceCoordinatorThread]
        public var resolved: [API.SpaceCoordinatorThread]

        public init(
            waitingOnYou: [API.SpaceCoordinatorThread] = [],
            working: [API.SpaceCoordinatorThread] = [],
            readyForReview: [API.SpaceCoordinatorThread] = [],
            resolved: [API.SpaceCoordinatorThread] = []
        ) {
            self.waitingOnYou = waitingOnYou
            self.working = working
            self.readyForReview = readyForReview
            self.resolved = resolved
        }

        public var totalCount: Int {
            waitingOnYou.count + working.count + readyForReview.count + resolved.count
        }

        public var activeCount: Int {
            waitingOnYou.count + working.count + readyForReview.count
        }
    }

    /// Standard token cap presets offered in Space Coordinator settings.
    public static let budgetPresets: [Int] = [50_000, 100_000, 250_000, 500_000]

    /// Default token increment when continuing a budget-paused child thread.
    public static let defaultContinueTokens = 50_000

    /// Groups child threads into the 4 coordinator status buckets.
    /// Both `waiting_on_you` and `paused_budget` belong in `waitingOnYou`.
    public static func groupThreads(_ threads: [API.SpaceCoordinatorThread]) -> GroupedThreads {
        var waiting: [API.SpaceCoordinatorThread] = []
        var working: [API.SpaceCoordinatorThread] = []
        var ready: [API.SpaceCoordinatorThread] = []
        var resolved: [API.SpaceCoordinatorThread] = []

        for thread in threads {
            switch thread.coordinatorState {
            case .waitingOnYou, .pausedBudget:
                waiting.append(thread)
            case .working:
                working.append(thread)
            case .readyForReview:
                ready.append(thread)
            case .resolved:
                resolved.append(thread)
            default:
                working.append(thread)
            }
        }

        func newestFirst(_ a: API.SpaceCoordinatorThread, _ b: API.SpaceCoordinatorThread) -> Bool {
            let ta = APIDate.parse(a.updatedAt) ?? .distantPast
            let tb = APIDate.parse(b.updatedAt) ?? .distantPast
            if ta != tb { return ta > tb }
            return a.chatId < b.chatId
        }

        // In Waiting on You, surface paused budgets and pending approvals first, then newest.
        waiting.sort { a, b in
            let aPaused = a.coordinatorState == .pausedBudget ? 1 : 0
            let bPaused = b.coordinatorState == .pausedBudget ? 1 : 0
            if aPaused != bPaused { return aPaused > bPaused }
            if a.pendingApprovals != b.pendingApprovals { return a.pendingApprovals > b.pendingApprovals }
            return newestFirst(a, b)
        }
        working.sort(by: newestFirst)
        ready.sort(by: newestFirst)
        resolved.sort(by: newestFirst)

        return GroupedThreads(
            waitingOnYou: waiting,
            working: working,
            readyForReview: ready,
            resolved: resolved
        )
    }

    public static func stateLabel(_ state: API.SpaceCoordinatorState) -> String {
        switch state {
        case .working: "Working"
        case .waitingOnYou: "Waiting on You"
        case .readyForReview: "Ready for Review"
        case .pausedBudget: "Budget Paused"
        case .resolved: "Resolved"
        default: state.rawValue.replacingOccurrences(of: "_", with: " ").capitalized
        }
    }

    public static func tierLabel(_ tier: API.SpaceCoordinatorTier) -> String {
        switch tier {
        case .auto: "Auto"
        case .fast: "Fast"
        case .standard: "Standard"
        case .deep: "Deep"
        default: tier.rawValue.capitalized
        }
    }

    public static func budgetPausedReasonLabel(_ reason: API.SpaceCoordinatorThread.BudgetPausedReason?) -> String {
        switch reason {
        case .rateLimit: "Rate limit"
        case .tokenCap: "Token cap"
        default: "Paused"
        }
    }

    public static func budgetLabel(used: Int, cap: Int?) -> String {
        let usedText = SpacesLogic.formatTokens(max(0, used), precise: true)
        if let cap, cap > 0 {
            let capText = SpacesLogic.formatTokens(cap, precise: true)
            return "\(usedText) / \(capText)"
        }
        return "\(usedText) tok"
    }

    public static func budgetFraction(used: Int, cap: Int?) -> Double? {
        guard let cap, cap > 0 else { return nil }
        return min(1.0, max(0.0, Double(max(0, used)) / Double(cap)))
    }

    /// Extracts the child chat UUID from a `budget_paused:<uuid>` inbox item id.
    public static func budgetPausedChatId(fromInboxItemId id: String) -> String? {
        extractUUIDSuffix(id, prefix: "budget_paused:")
    }

    /// Extracts the proposal UUID from a `space_memory_proposal:<uuid>` inbox item id.
    public static func memoryProposalId(fromInboxItemId id: String) -> String? {
        extractUUIDSuffix(id, prefix: "space_memory_proposal:")
    }

    private static func extractUUIDSuffix(_ id: String, prefix: String) -> String? {
        guard id.hasPrefix(prefix) else { return nil }
        let suffix = String(id.dropFirst(prefix.count))
        guard suffix.range(of: uuidPattern, options: .regularExpression) != nil else { return nil }
        return suffix
    }
}

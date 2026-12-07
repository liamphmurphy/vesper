import Foundation
import VesperClient

/// Pure logic for Space Coordinator thread bucketing, budget formatting, and inbox ID parsing.
/// Backed by Rust core (`shell/workspace/space_coordinator.rs`).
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
        let byId = Dictionary(threads.map { ($0.chatId, $0) }, uniquingKeysWith: { first, _ in first })
        let inputs = threads.map {
            ShWsSpaceCoordThreadInput(
                chatId: $0.chatId,
                coordinatorState: $0.coordinatorState.rawValue,
                pendingApprovals: Int64($0.pendingApprovals),
                updatedAt: $0.updatedAt
            )
        }
        let grouped = shWsSpaceCoordGroupThreads(threads: inputs)
        return GroupedThreads(
            waitingOnYou: grouped.waitingOnYou.compactMap { byId[$0] },
            working: grouped.working.compactMap { byId[$0] },
            readyForReview: grouped.readyForReview.compactMap { byId[$0] },
            resolved: grouped.resolved.compactMap { byId[$0] }
        )
    }

    public static func stateLabel(_ state: API.SpaceCoordinatorState) -> String {
        shWsSpaceCoordStateLabel(state: state.rawValue)
    }

    public static func tierLabel(_ tier: API.SpaceCoordinatorTier) -> String {
        shWsSpaceCoordTierLabel(tier: tier.rawValue)
    }

    public static func budgetPausedReasonLabel(_ reason: API.SpaceCoordinatorThread.BudgetPausedReason?) -> String {
        shWsSpaceCoordBudgetPausedReasonLabel(reason: reason?.rawValue)
    }

    public static func budgetLabel(used: Int, cap: Int?) -> String {
        shWsSpaceCoordBudgetLabel(used: Int64(used), cap: cap.map(Int64.init))
    }

    public static func budgetFraction(used: Int, cap: Int?) -> Double? {
        shWsSpaceCoordBudgetFraction(used: Int64(used), cap: cap.map(Int64.init))
    }

    /// Extracts the child chat UUID from a `budget_paused:<uuid>` inbox item id.
    public static func budgetPausedChatId(fromInboxItemId id: String) -> String? {
        shWsSpaceCoordBudgetPausedChatId(inboxItemId: id)
    }

    /// Extracts the proposal UUID from a `space_memory_proposal:<uuid>` inbox item id.
    public static func memoryProposalId(fromInboxItemId id: String) -> String? {
        shWsSpaceCoordMemoryProposalId(inboxItemId: id)
    }
}

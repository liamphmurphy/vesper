import Foundation
import VesperClient

/// Per-chat execution backend display (microVM vs. the person's own machine); logic lives in
/// `rust/crates/client/vesper-client-chat/src/chat/execution_display.rs`.
public enum ChatExecutionDisplay {
    public typealias MarkerKind = CcChatExecMarkerKind
    public typealias Pill = CcChatExecPill
    public typealias MenuState = CcChatExecMenuState

    public static func marker(forSystemBody body: String) -> MarkerKind? { ccChatExecMarker(body: body) }

    static func labels(_ node: API.HostNode?, persona: String? = nil) -> CcChatExecHostLabels {
        ccChatExecHostLabels(nodeName: node?.name, persona: persona)
    }

    public static func nodeName(_ node: API.HostNode?) -> String { labels(node).nodeName }
    public static func runButtonLabel(_ node: API.HostNode?) -> String { labels(node).runButton }
    public static func proposalTitle(_ node: API.HostNode?) -> String { labels(node).proposalTitle }
    public static func containedProposalTitle(_ node: API.HostNode?) -> String { labels(node).containedProposalTitle }
    public static func runContainedButtonLabel(_ node: API.HostNode?) -> String { labels(node).runContainedButton }
    public static func liveApprovalTitle(persona: String?, node: API.HostNode?) -> String {
        labels(node, persona: persona).liveApprovalTitle
    }

    static func coreBackend(_ backend: API.ExecutionBackend?) -> CcChatExecBackend {
        if backend == .host { return .host }
        if backend == .contained { return .contained }
        return .microvm
    }

    static func input(_ exec: API.ChatExecution) -> CcChatExecInput {
        CcChatExecInput(backend: coreBackend(exec.backend), hasOverride: exec.override != nil,
                        spaceDefault: coreBackend(exec.spaceDefault), locked: exec.locked,
                        hostNodeName: exec.hostNode.map { $0.name },
                        hostAllowLabels: exec.hostToolAllows.map { $0.label },
                        allowAll: exec.approvalMode == .yolo)
    }

    /// The header pill for where the next turn runs.
    public static func pill(for exec: API.ChatExecution) -> Pill { ccChatExecPill(input: input(exec)) }

    public static func menuState(for exec: API.ChatExecution, spaceName: String) -> MenuState {
        ccChatExecMenuState(input: input(exec), spaceName: spaceName)
    }

    /// Whether a message's run ran on host (gets the HOST badge).
    public static func isHostRun(runId: String?, hostRunIds: [String]) -> Bool {
        ccChatExecIsHostRun(runId: runId, hostRunIds: hostRunIds)
    }

    /// Whether a message's run ran in the sandboxed host (gets the SANDBOXED badge).
    public static func isContainedRun(runId: String?, containedRunIds: [String]) -> Bool {
        ccChatExecIsContainedRun(runId: runId, containedRunIds: containedRunIds)
    }

    // MARK: Host approval cards (install / sudo / ordinary)

    public typealias CommandKind = CcHostCommandKind
    public typealias ApprovalCard = CcHostApprovalCard
    public typealias ResolvedRow = CcHostResolvedRow

    public static func commandKind(of approval: API.Approval) -> CommandKind {
        ccHostCommandKind(raw: approval.commandKind?.rawValue)
    }

    /// The shell command a shell-tool approval will run (nil for other tools).
    public static func shellCommand(of approval: API.Approval) -> String? {
        guard let data = try? JSONEncoder().encode(approval.actionDetail),
              let json = String(data: data, encoding: .utf8) else { return nil }
        return ccHostApprovalShellCommand(actionDetailJson: json)
    }

    public static func approvalCard(for approval: API.Approval) -> ApprovalCard {
        ccHostApprovalCard(kind: commandKind(of: approval), persona: approval.agent.name,
                           allowLabel: approval.allowInChatLabel)
    }

    /// The compact row for a resolved install/sudo approval; nil keeps the standard card.
    public static func resolvedRow(for approval: API.Approval) -> ResolvedRow? {
        ccHostApprovalResolvedRow(
            kind: commandKind(of: approval), state: approval.state.rawValue,
            persona: approval.agent.name,
            command: shellCommand(of: approval) ?? approval.actionSummary)
    }
}

import Foundation
import VesperClient

// MARK: - Fence Helpers

public enum ChatFenceParsers {
    public static func firstWord(of info: String?) -> String {
        (info ?? "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .split(whereSeparator: \.isWhitespace)
            .first
            .map { $0.lowercased() } ?? ""
    }

    public static func isUUID(_ raw: String) -> Bool {
        let s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard s.count == 36 else { return false }
        let bytes = Array(s.utf8)
        for (i, b) in bytes.enumerated() {
            if i == 8 || i == 13 || i == 18 || i == 23 {
                if b != UInt8(ascii: "-") { return false }
            } else {
                let isHex = (b >= UInt8(ascii: "0") && b <= UInt8(ascii: "9"))
                    || (b >= UInt8(ascii: "a") && b <= UInt8(ascii: "f"))
                    || (b >= UInt8(ascii: "A") && b <= UInt8(ascii: "F"))
                if !isHex { return false }
            }
        }
        return true
    }
}

// MARK: - Choices, Recommend, Workflow Run & Research Plan Fences

public typealias ChatChoicesCard = RbChoicesCard
public typealias ChatRecommendCard = RbRecommendCard
public typealias ChatWorkflowRunCard = RbWorkflowRunCard
public typealias ChatResearchPlanCard = RbResearchPlanCard

// MARK: - Interactive Card State Helpers

public enum ChatCardDisplay {
    public static func stateBadge(for state: String) -> (label: String, tone: Tone) {
        switch state.lowercased() {
        case "pending", "waiting", "awaiting_approval": return ("Pending", .human)
        case "approved", "applied", "pushed", "merged", "done", "completed": return (state.capitalized, .done)
        case "rejected", "declined", "failed", "cancelled", "closed": return (state.capitalized, .blocked)
        case "running", "in_progress", "pushing": return ("Running", .accent)
        default: return (state.capitalized, .neutral)
        }
    }

    public static func pushSummary(branch: String, commitCount: Int, fileCount: Int) -> String {
        // A push always carries at least one commit; zero of both means
        // staging hasn't counted them yet, so don't claim an empty push.
        if commitCount == 0 && fileCount == 0 {
            return branch
        }
        let c = commitCount == 1 ? "1 commit" : "\(commitCount) commits"
        let f = fileCount == 1 ? "1 file" : "\(fileCount) files"
        return "\(branch) · \(c) · \(f)"
    }

    public static func secretPlacementLabel(placement: String, key: String) -> String {
        switch placement {
        case "bearer": return "Authorization: Bearer"
        case "header": return "\(key) header"
        case "query": return "\(key) query parameter"
        case "basic": return "Basic auth"
        default: return placement
        }
    }

    public static func secretSentAs(placement: String, key: String, handle: String) -> String {
        let ph = "‹\(handle.isEmpty ? "secret" : handle)›"
        switch placement {
        case "bearer": return "Authorization: Bearer \(ph)"
        case "header": return "\(key.isEmpty ? "X-Api-Key" : key): \(ph)"
        case "query": return "?\(key.isEmpty ? "api_key" : key)=\(ph)"
        case "basic": return "Authorization: Basic \(ph)"
        default: return ph
        }
    }

    public static func canApprovePersonaProposal(state: String, avatarState: String?) -> Bool {
        state == "pending" && avatarState != "pending"
    }

    /// Pretty-prints a non-empty JSON object (such as connector MCP tool arguments) with sorted keys.
    /// Returns nil when `arguments` is empty so cards omit an empty `{}` block.
    public static func formattedJSONObject(_ arguments: [String: JSONValue]) -> String? {
        guard !arguments.isEmpty else { return nil }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        guard let data = try? encoder.encode(arguments),
              let text = String(data: data, encoding: .utf8) else {
            return nil
        }
        return text
    }

    /// Matches server `DecideApiSecretApproval`: only read methods (GET/HEAD) may be set to always allow from a card.
    public static func canAlwaysAllowSecretApproval(method: String) -> Bool {
        let upper = method.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        return upper == "GET" || upper == "HEAD"
    }

    /// True when any tool, connector, API secret, or microVM dependency approval is waiting for the person in a chat.
    public static func hasPendingChatApprovals(
        toolApprovals: [API.Approval],
        connectorApprovals: [API.ConnectorApproval],
        secretApprovals: [API.ApiSecretApproval],
        vmDepRequests: [API.VMDependencyRequest] = []
    ) -> Bool {
        toolApprovals.contains(where: { $0.state == .pending })
            || !connectorApprovals.isEmpty
            || !secretApprovals.isEmpty
            || vmDepRequests.contains(where: { $0.state == .pending })
    }

    // MARK: Audio & Video Cards

    public static let audioStages: [ChatMediaStage] = [
        ChatMediaStage(id: "compose", label: "Compose", failed: "Composing failed", retry: "Retry composing"),
        ChatMediaStage(id: "render", label: "Render", failed: "Rendering failed", retry: "Retry render"),
        ChatMediaStage(id: "check", label: "Mix check", failed: "Checking the mix failed", retry: "Retry mix check"),
        ChatMediaStage(id: "save", label: "Save to Library", failed: "Saving failed", retry: "Retry save"),
    ]

    public static let musicStages: [ChatMediaStage] = [
        ChatMediaStage(id: "compose", label: "Queued", failed: "Couldn’t start generation", retry: "Retry"),
        ChatMediaStage(id: "render", label: "Generating", failed: "Music generation failed", retry: "Retry"),
        ChatMediaStage(id: "save", label: "Save to Library", failed: "Saving failed", retry: "Retry"),
    ]

    public static let videoStages: [ChatMediaStage] = [
        ChatMediaStage(id: "write", label: "Write renderer", failed: "Writing the renderer failed", retry: "Retry writing"),
        ChatMediaStage(id: "stills", label: "Check stills", failed: "Checking the stills failed", retry: "Retry stills"),
        ChatMediaStage(id: "render", label: "Render frames", failed: "Rendering failed", retry: "Retry render"),
        ChatMediaStage(id: "encode", label: "Encode", failed: "Encoding failed", retry: "Retry encode"),
        ChatMediaStage(id: "save", label: "Save to Library", failed: "Saving failed", retry: "Retry save"),
    ]

    public static func mediaStageStates(stages: [ChatMediaStage], currentStage: String, state: String) -> [ChatMediaStageState] {
        let at = stages.firstIndex(where: { $0.id == currentStage }) ?? -1
        return stages.indices.map { i in
            if state == "done" || i < at { return .done }
            if i > at { return .pending }
            return state == "failed" ? .failed : .active
        }
    }

    public static func waveBars(peaks: [Int]?, count: Int = 64) -> [Double] {
        guard count > 0 else { return [] }
        guard let peaks, !peaks.isEmpty else {
            return Array(repeating: 0.08, count: count)
        }
        return (0..<count).map { i in
            let from = (i * peaks.count) / count
            let to = max(from + 1, ((i + 1) * peaks.count) / count)
            var top = 0
            for j in from..<min(to, peaks.count) { top = max(top, peaks[j]) }
            return max(0.08, Double(top) / 255.0)
        }
    }

    public static func mediaClock(ms: Int) -> String {
        let s = max(0, ms / 1000)
        let h = s / 3600
        let m = (s % 3600) / 60
        let ss = String(format: "%02d", s % 60)
        return h > 0 ? "\(h):\(String(format: "%02d", m)):\(ss)" : "\(m):\(ss)"
    }

    public static func mediaClock(ms: Int64) -> String {
        mediaClock(ms: Int(ms))
    }

    public static func videoPlannedMeta(width: Int, height: Int, fps: Int, durationMs: Int) -> String {
        let secs = Double(durationMs) / 1000.0
        let secStr = secs.rounded() == secs ? String(Int(secs)) : String(format: "%.1f", secs)
        return "\(width)×\(height) · \(fps) fps · \(secStr) s"
    }

    public static func formattedFileSize(_ bytes: Int) -> String {
        if bytes < 1024 { return "\(bytes) B" }
        let kb = Double(bytes) / 1024.0
        if kb < 1024 { return String(format: "%.1f KB", kb) }
        return String(format: "%.1f MB", kb / 1024.0)
    }

    public static func isImageAttachment(contentType: String) -> Bool {
        contentType.lowercased().hasPrefix("image/")
    }

    public static func canvasKindLabel(_ kind: String) -> String {
        switch kind.lowercased() {
        case "design": return "Design"
        case "svg", "diagram": return "Diagram"
        case "code": return "Code"
        default: return "Document"
        }
    }
}

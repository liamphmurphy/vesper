import Foundation
import VesperClient

/// Pure logic for the PR Workbench's guided review: the order to read a pull
/// request in, what starts folded away, and where the reviewer goes next.
public enum PRGuideLogic: Sendable {
    public static let viewUnviewed = "unviewed"
    public static let viewViewed = "viewed"
    public static let viewChanged = "changed"
    public static let categoryMechanical = "mechanical"

    private struct GuideFileWire: Encodable {
        let path: String
        let category: String
        let view: String
    }

    private struct GuideStopWire: Encodable {
        let id: String
        let path: String
    }

    private struct GuideWire: Encodable {
        let stops: [GuideStopWire]
        let files: [GuideFileWire]
    }

    private struct FindFileReq: Encodable {
        let path: String
        let files: [GuideFileWire]
    }

    private struct OptIndexResp: Decodable {
        let index: Int?
    }

    private struct ReadingOrderReq: Encodable {
        let filenames: [String]
        let guide: GuideWire?
    }

    private struct IndicesResp: Decodable {
        let indices: [Int]
    }

    private struct StartsFoldedReq: Encodable {
        let file: GuideFileWire?
    }

    private struct BoolResp: Decodable {
        let value: Bool
    }

    private struct SettingViewedReq: Encodable {
        let viewed: Bool
        let path: String
        let viewedAt: String
        let files: [GuideFileWire]
    }

    private struct SettingViewedResp: Decodable {
        let changed: Bool
        let fileIndex: Int?
        let newView: String
        let newViewedAt: String
        let viewedCount: Int
        let changedSinceViewedCount: Int
    }

    private struct NextStopReq: Encodable {
        let currentId: String?
        let step: Int
        let guide: GuideWire
        let skippingViewed: Bool
    }

    private struct OptStopIdResp: Decodable {
        let stopId: String?
    }

    private struct StopPositionReq: Encodable {
        let stopId: String?
        let stops: [GuideStopWire]
    }

    private struct OptPositionResp: Decodable {
        let position: Int?
    }

    private struct ProgressLineReq: Encodable {
        let files: Int
        let viewed: Int
        let changedSinceViewed: Int
        let mechanical: Int
    }

    private struct ProgressFractionReq: Encodable {
        let files: [GuideFileWire]
    }

    private struct FloatResp: Decodable {
        let value: Double
    }

    private struct ValueReq: Encodable {
        let value: String
    }

    private struct StringResp: Decodable {
        let value: String
    }

    private static func wireFile(_ file: PRGuideFile) -> GuideFileWire {
        GuideFileWire(path: file.path, category: file.category, view: file.view)
    }

    private static func wireGuide(_ guide: PRReviewGuide) -> GuideWire {
        GuideWire(
            stops: guide.stops.map { GuideStopWire(id: $0.id, path: $0.path) },
            files: guide.files.map(wireFile)
        )
    }

    /// The guide's entry for one file.
    public static func file(_ path: String, in guide: PRReviewGuide?) -> PRGuideFile? {
        guard let guide else { return nil }
        let req = FindFileReq(path: path, files: guide.files.map(wireFile))
        let json = enPrCall(op: "guide.find_file", inputJson: RustBridge.encode(req))
        guard let idx = RustBridge.decode(OptIndexResp.self, from: json)?.index,
              idx >= 0, idx < guide.files.count
        else { return nil }
        return guide.files[idx]
    }

    /// The pull request's files in reading order: files with stops by their
    /// riskiest stop, then the rest that need reading, then mechanical files.
    /// Without a guide the order is GitHub's.
    public static func readingOrder(_ files: [PRFile], guide: PRReviewGuide?) -> [PRFile] {
        let req = ReadingOrderReq(
            filenames: files.map(\.filename),
            guide: guide.map(wireGuide)
        )
        let json = enPrCall(op: "guide.reading_order", inputJson: RustBridge.encode(req))
        guard let indices = RustBridge.decode(IndicesResp.self, from: json)?.indices else {
            return files
        }
        return indices.compactMap { $0 < files.count ? files[$0] : nil }
    }

    /// Whether a file's diff starts folded: it needs no reading, or the
    /// reviewer already viewed this exact diff. A file that changed since it
    /// was viewed opens again.
    public static func startsFolded(_ file: PRGuideFile?) -> Bool {
        let req = StartsFoldedReq(file: file.map(wireFile))
        let json = enPrCall(op: "guide.starts_folded", inputJson: RustBridge.encode(req))
        return RustBridge.decode(BoolResp.self, from: json)?.value ?? false
    }

    /// The guide after marking `path` viewed or not, with its counts redone,
    /// so the screen answers at once and the server's answer confirms it.
    public static func settingViewed(_ viewed: Bool, path: String, in guide: PRReviewGuide, at viewedAt: String = "") -> PRReviewGuide {
        let req = SettingViewedReq(
            viewed: viewed,
            path: path,
            viewedAt: viewedAt,
            files: guide.files.map(wireFile)
        )
        let json = enPrCall(op: "guide.setting_viewed", inputJson: RustBridge.encode(req))
        guard let resp = RustBridge.decode(SettingViewedResp.self, from: json),
              resp.changed,
              let index = resp.fileIndex,
              index >= 0, index < guide.files.count
        else { return guide }
        var next = guide
        next.files[index].view = resp.newView
        next.files[index].viewedAt = resp.newViewedAt
        next.summary.viewed = resp.viewedCount
        next.summary.changedSinceViewed = resp.changedSinceViewedCount
        return next
    }

    /// The stop `step` places from `currentId` in guide order (wrapping), or
    /// the first stop when nothing is current. With `skippingViewed`, stops in
    /// files the reviewer already viewed are passed over while any other
    /// remain.
    public static func stop(
        from currentId: String?,
        step: Int,
        in guide: PRReviewGuide,
        skippingViewed: Bool = true
    ) -> PRGuideStop? {
        let req = NextStopReq(
            currentId: currentId,
            step: step,
            guide: wireGuide(guide),
            skippingViewed: skippingViewed
        )
        let json = enPrCall(op: "guide.next_stop", inputJson: RustBridge.encode(req))
        guard let stopId = RustBridge.decode(OptStopIdResp.self, from: json)?.stopId else {
            return nil
        }
        return guide.stops.first { $0.id == stopId }
    }

    /// The 1-based place of a stop in the guide, for "Stop 3 of 12".
    public static func position(of stopId: String?, in guide: PRReviewGuide) -> Int? {
        let req = StopPositionReq(
            stopId: stopId,
            stops: guide.stops.map { GuideStopWire(id: $0.id, path: $0.path) }
        )
        let json = enPrCall(op: "guide.stop_position", inputJson: RustBridge.encode(req))
        return RustBridge.decode(OptPositionResp.self, from: json)?.position
    }

    /// "5 of 12 files viewed · 1 changed since · 3 need no reading".
    public static func progressLine(_ summary: PRGuideSummary) -> String {
        let req = ProgressLineReq(
            files: summary.files,
            viewed: summary.viewed,
            changedSinceViewed: summary.changedSinceViewed,
            mechanical: summary.mechanical
        )
        let json = enPrCall(op: "guide.progress_line", inputJson: RustBridge.encode(req))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? ""
    }

    /// The share of files that need reading which the reviewer has viewed.
    /// Mechanical files don't count either way.
    public static func progressFraction(_ guide: PRReviewGuide) -> Double {
        let req = ProgressFractionReq(files: guide.files.map(wireFile))
        let json = enPrCall(op: "guide.progress_fraction", inputJson: RustBridge.encode(req))
        return RustBridge.decode(FloatResp.self, from: json)?.value ?? 1
    }

    /// Pill tone (`TonePill`) for a risk level.
    public static func levelTone(_ level: String) -> String {
        let json = enPrCall(op: "guide.level_tone", inputJson: RustBridge.encode(ValueReq(value: level)))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "neutral"
    }

    public static func levelLabel(_ level: String) -> String {
        let json = enPrCall(op: "guide.level_label", inputJson: RustBridge.encode(ValueReq(value: level)))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "Low"
    }

    /// Pill tone for a piece of evidence: a covering test reassures, a missing
    /// one and a finding warn.
    public static func evidenceTone(_ kind: String) -> String {
        let json = enPrCall(op: "guide.evidence_tone", inputJson: RustBridge.encode(ValueReq(value: kind)))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "neutral"
    }

    public static func evidenceSymbol(_ kind: String) -> String {
        let json = enPrCall(op: "guide.evidence_symbol", inputJson: RustBridge.encode(ValueReq(value: kind)))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "info.circle"
    }
}

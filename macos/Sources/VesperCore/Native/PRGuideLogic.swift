import Foundation
import VesperClient

/// Pure logic for the PR Workbench's guided review: the order to read a pull
/// request in, what starts folded away, and where the reviewer goes next.
public enum PRGuideLogic: Sendable {
    public static let viewUnviewed = "unviewed"
    public static let viewViewed = "viewed"
    public static let viewChanged = "changed"
    public static let categoryMechanical = "mechanical"

    private static func rustFile(_ file: PRGuideFile) -> EnPrGuideFile {
        EnPrGuideFile(path: file.path, category: file.category, view: file.view)
    }

    private static func rustGuide(_ guide: PRReviewGuide) -> EnPrGuide {
        EnPrGuide(
            stops: guide.stops.map { EnPrGuideStop(id: $0.id, path: $0.path) },
            files: guide.files.map(rustFile)
        )
    }

    /// The guide's entry for one file.
    public static func file(_ path: String, in guide: PRReviewGuide?) -> PRGuideFile? {
        guard let guide,
              let idx = enPrGuideFindFile(path: path, files: guide.files.map(rustFile)).map(Int.init),
              idx >= 0, idx < guide.files.count
        else { return nil }
        return guide.files[idx]
    }

    /// The pull request's files in reading order: files with stops by their
    /// riskiest stop, then the rest that need reading, then mechanical files.
    /// Without a guide the order is GitHub's.
    public static func readingOrder(_ files: [PRFile], guide: PRReviewGuide?) -> [PRFile] {
        let indices = enPrGuideReadingOrder(
            filenames: files.map(\.filename),
            guide: guide.map(rustGuide)
        )
        return indices.compactMap { idx in
            let i = Int(idx)
            return i >= 0 && i < files.count ? files[i] : nil
        }
    }

    /// Whether a file's diff starts folded: it needs no reading, or the
    /// reviewer already viewed this exact diff. A file that changed since it
    /// was viewed opens again.
    public static func startsFolded(_ file: PRGuideFile?) -> Bool {
        enPrGuideStartsFolded(file: file.map(rustFile))
    }

    /// The guide after marking `path` viewed or not, with its counts redone,
    /// so the screen answers at once and the server's answer confirms it.
    public static func settingViewed(_ viewed: Bool, path: String, in guide: PRReviewGuide, at viewedAt: String = "") -> PRReviewGuide {
        let resp = enPrGuideSettingViewed(
            viewed: viewed,
            path: path,
            viewedAt: viewedAt,
            files: guide.files.map(rustFile)
        )
        guard resp.changed,
              let index = resp.fileIndex.map(Int.init),
              index >= 0, index < guide.files.count
        else { return guide }
        var next = guide
        next.files[index].view = resp.newView
        next.files[index].viewedAt = resp.newViewedAt
        next.summary.viewed = Int(resp.viewedCount)
        next.summary.changedSinceViewed = Int(resp.changedSinceViewedCount)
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
        guard let stopId = enPrGuideNextStop(
            currentId: currentId,
            step: Int64(step),
            guide: rustGuide(guide),
            skippingViewed: skippingViewed
        ) else {
            return nil
        }
        return guide.stops.first { $0.id == stopId }
    }

    /// The 1-based place of a stop in the guide, for "Stop 3 of 12".
    public static func position(of stopId: String?, in guide: PRReviewGuide) -> Int? {
        enPrGuideStopPosition(
            stopId: stopId,
            stops: guide.stops.map { EnPrGuideStop(id: $0.id, path: $0.path) }
        ).map(Int.init)
    }

    /// "5 of 12 files viewed · 1 changed since · 3 need no reading".
    public static func progressLine(_ summary: PRGuideSummary) -> String {
        enPrGuideProgressLine(
            files: Int64(summary.files),
            viewed: Int64(summary.viewed),
            changedSinceViewed: Int64(summary.changedSinceViewed),
            mechanical: Int64(summary.mechanical)
        )
    }

    /// The share of files that need reading which the reviewer has viewed.
    /// Mechanical files don't count either way.
    public static func progressFraction(_ guide: PRReviewGuide) -> Double {
        enPrGuideProgressFraction(files: guide.files.map(rustFile))
    }

    /// Pill tone (`TonePill`) for a risk level.
    public static func levelTone(_ level: String) -> String {
        enPrGuideLevelTone(level: level)
    }

    public static func levelLabel(_ level: String) -> String {
        enPrGuideLevelLabel(level: level)
    }

    /// Pill tone for a piece of evidence: a covering test reassures, a missing
    /// one and a finding warn.
    public static func evidenceTone(_ kind: String) -> String {
        enPrGuideEvidenceTone(kind: kind)
    }

    public static func evidenceSymbol(_ kind: String) -> String {
        enPrGuideEvidenceSymbol(kind: kind)
    }
}

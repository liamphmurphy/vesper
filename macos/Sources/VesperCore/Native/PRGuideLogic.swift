import Foundation

/// Pure logic for the PR Workbench's guided review: the order to read a pull
/// request in, what starts folded away, and where the reviewer goes next.
public enum PRGuideLogic: Sendable {
    public static let viewUnviewed = "unviewed"
    public static let viewViewed = "viewed"
    public static let viewChanged = "changed"
    public static let categoryMechanical = "mechanical"

    /// The guide's entry for one file.
    public static func file(_ path: String, in guide: PRReviewGuide?) -> PRGuideFile? {
        guide?.files.first { $0.path == path }
    }

    /// The pull request's files in reading order: files with stops by their
    /// riskiest stop, then the rest that need reading, then mechanical files.
    /// Without a guide the order is GitHub's.
    public static func readingOrder(_ files: [PRFile], guide: PRReviewGuide?) -> [PRFile] {
        guard let guide, !guide.files.isEmpty else { return files }
        var stopRank: [String: Int] = [:]
        for (index, stop) in guide.stops.enumerated() where stopRank[stop.path] == nil {
            stopRank[stop.path] = index
        }
        let mechanical = Set(guide.files.filter { $0.category == categoryMechanical }.map(\.path))
        func bucket(_ file: PRFile) -> (Int, Int) {
            if mechanical.contains(file.filename) { return (2, 0) }
            if let rank = stopRank[file.filename] { return (0, rank) }
            return (1, 0)
        }
        return files.enumerated().sorted { a, b in
            let (ba, bb) = (bucket(a.element), bucket(b.element))
            if ba != bb { return ba < bb }
            return a.offset < b.offset
        }.map(\.element)
    }

    /// Whether a file's diff starts folded: it needs no reading, or the
    /// reviewer already viewed this exact diff. A file that changed since it
    /// was viewed opens again.
    public static func startsFolded(_ file: PRGuideFile?) -> Bool {
        guard let file else { return false }
        return file.category == categoryMechanical || file.view == viewViewed
    }

    /// The guide after marking `path` viewed or not, with its counts redone,
    /// so the screen answers at once and the server's answer confirms it.
    public static func settingViewed(_ viewed: Bool, path: String, in guide: PRReviewGuide, at viewedAt: String = "") -> PRReviewGuide {
        var next = guide
        guard let index = next.files.firstIndex(where: { $0.path == path }) else { return guide }
        next.files[index].view = viewed ? viewViewed : viewUnviewed
        next.files[index].viewedAt = viewed ? viewedAt : ""
        next.summary.viewed = next.files.filter { $0.view == viewViewed }.count
        next.summary.changedSinceViewed = next.files.filter { $0.view == viewChanged }.count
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
        var stops = guide.stops
        if skippingViewed {
            let viewed = Set(guide.files.filter { $0.view == viewViewed }.map(\.path))
            let unread = stops.filter { !viewed.contains($0.path) || $0.id == currentId }
            if unread.contains(where: { $0.id != currentId }) {
                stops = unread
            }
        }
        guard !stops.isEmpty else { return nil }
        guard let currentId, let index = stops.firstIndex(where: { $0.id == currentId }) else {
            return step < 0 ? stops.last : stops.first
        }
        let count = stops.count
        return stops[((index + step) % count + count) % count]
    }

    /// The 1-based place of a stop in the guide, for "Stop 3 of 12".
    public static func position(of stopId: String?, in guide: PRReviewGuide) -> Int? {
        guard let stopId, let index = guide.stops.firstIndex(where: { $0.id == stopId }) else { return nil }
        return index + 1
    }

    /// "5 of 12 files viewed · 1 changed since · 3 need no reading".
    public static func progressLine(_ summary: PRGuideSummary) -> String {
        var parts = ["\(summary.viewed) of \(summary.files) \(summary.files == 1 ? "file" : "files") viewed"]
        if summary.changedSinceViewed > 0 {
            parts.append("\(summary.changedSinceViewed) changed since")
        }
        if summary.mechanical > 0 {
            parts.append("\(summary.mechanical) \(summary.mechanical == 1 ? "needs" : "need") no reading")
        }
        return parts.joined(separator: " · ")
    }

    /// The share of files that need reading which the reviewer has viewed.
    /// Mechanical files don't count either way.
    public static func progressFraction(_ guide: PRReviewGuide) -> Double {
        let toRead = guide.files.filter { $0.category != categoryMechanical }
        guard !toRead.isEmpty else { return 1 }
        return Double(toRead.filter { $0.view == viewViewed }.count) / Double(toRead.count)
    }

    /// Pill tone (`TonePill`) for a risk level.
    public static func levelTone(_ level: String) -> String {
        switch level.lowercased() {
        case "high": "blocked"
        case "medium": "human"
        default: "neutral"
        }
    }

    public static func levelLabel(_ level: String) -> String {
        switch level.lowercased() {
        case "high": "High risk"
        case "medium": "Medium"
        default: "Low"
        }
    }

    /// Pill tone for a piece of evidence: a covering test reassures, a missing
    /// one and a finding warn.
    public static func evidenceTone(_ kind: String) -> String {
        switch kind {
        case "test": "done"
        case "no_test", "thread": "human"
        case "finding": "blocked"
        default: "neutral"
        }
    }

    public static func evidenceSymbol(_ kind: String) -> String {
        switch kind {
        case "test": "testtube.2"
        case "no_test": "exclamationmark.triangle"
        case "finding": "sparkles"
        case "thread": "bubble.left"
        default: "info.circle"
        }
    }
}

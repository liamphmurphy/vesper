import Foundation
import VesperClient

/// Pure logic for the PR Workbench's guided review: the order to read a pull
/// request in, what starts folded away, and where the reviewer goes next.
public enum PRGuideLogic: Sendable {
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

    /// The share of files that need reading which the reviewer has viewed.
    /// Mechanical files don't count either way.
    public static func progressFraction(_ guide: PRReviewGuide) -> Double {
        enPrGuideProgressFraction(files: guide.files.map(rustFile))
    }
}

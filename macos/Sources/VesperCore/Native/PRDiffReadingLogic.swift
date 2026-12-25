import Foundation
import VesperClient

/// What the PR Workbench's focus reader needs to make a diff easy to read: which words
/// changed inside a replaced line, before/after rows for the split view, the change blocks
/// J/K step through, how many unchanged lines sit between hunks, and where margin notes go.
public enum PRDiffReadingLogic: Sendable {
    private static func rustRow(_ row: RunFilesLogic.DiffRow) -> EnPrDiffRow {
        EnPrDiffRow(
            id: Int64(row.id),
            kind: row.kind.rawValue,
            text: row.text,
            oldLine: row.oldLine.map(Int64.init),
            newLine: row.newLine.map(Int64.init)
        )
    }

    // MARK: - Change navigation

    /// The index `step` places from `current` (clamped), or the first/last when nothing is current.
    public static func step(from current: Int?, by step: Int, count: Int) -> Int? {
        enPrDiffStep(current: current.map(Int64.init), by: Int64(step), count: Int64(count)).map(Int.init)
    }
}

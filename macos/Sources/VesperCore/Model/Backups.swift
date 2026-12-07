import Foundation
import VesperClient

// Port of desktop/src/backups.ts: Time Machine exclusion and scheduled exports to a folder.

public enum Backups {
    /// Data-directory folders Time Machine should skip. All are rebuilt or re-downloaded: per-run VM
    /// disks and cache generations (vm/), and the kernel and agent image (images/).
    public static func timeMachineTargets(dataDirectory: String) -> [String] {
        shSetBackupsTimeMachineTargets(dataDirectory: dataDirectory)
    }

    /// Reads `tmutil isexcluded <path>`: "[Excluded]    /path" or "[Included]    /path".
    public static func parseIsExcluded(_ stdout: String) -> Bool? {
        shSetBackupsParseIsExcluded(stdout: stdout)
    }

    /// "vesper-export-2026-11-17-1405.zip" (or `.vesper.enc` when encrypted), in local time, sortable by name.
    public static func exportFileName(_ now: Date, encrypted: Bool = false, calendar: Calendar = .current) -> String {
        let c = calendar.dateComponents([.year, .month, .day, .hour, .minute], from: now)
        return shSetBackupsExportFileName(
            year: Int64(c.year ?? 0),
            month: Int64(c.month ?? 0),
            day: Int64(c.day ?? 0),
            hour: Int64(c.hour ?? 0),
            minute: Int64(c.minute ?? 0),
            encrypted: encrypted
        )
    }

    /// Exports to delete so only the newest `keep` remain. Considers Vesper's own export archives
    /// (`.zip` and `.vesper.enc`) and their evicted iCloud Drive placeholders (`.<name>.icloud`),
    /// ordered by export timestamp regardless of eviction state; anything else is left alone.
    public static func exportsToPrune(_ names: [String], keep: Int) -> [String] {
        shSetBackupsExportsToPrune(names: names, keep: Int64(keep))
    }

    /// Milliseconds since the epoch, as the Electron app stored them.
    public static func isExportDue(lastAt: Double?, now: Double, everyHours: Int) -> Bool {
        shSetBackupsIsExportDue(lastAt: lastAt, now: now, everyHours: Int64(everyHours))
    }
}

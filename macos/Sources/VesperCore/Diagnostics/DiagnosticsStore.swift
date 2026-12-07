import Foundation
import VesperClient

/// What a stored MetricKit report holds; the tag in its file name.
public enum DiagnosticsKind: String, Sendable, CaseIterable {
    /// Crashes, hangs, CPU and disk-write exceptions.
    case diagnostic
    /// Daily performance metrics.
    case metric

    fileprivate var rust: ShBrDiagnosticsKind {
        switch self {
        case .diagnostic: .diagnostic
        case .metric: .metric
        }
    }

    fileprivate init(rust: ShBrDiagnosticsKind) {
        switch rust {
        case .diagnostic: self = .diagnostic
        case .metric: self = .metric
        }
    }
}

/// One stored report, named `2026-12-05T10-11-12Z-diagnostic.json` (a `-2` suffix when a second
/// arrives in the same second).
public struct DiagnosticsReport: Equatable, Sendable {
    public var url: URL
    public var date: Date
    public var kind: DiagnosticsKind

    public var fileName: String { url.lastPathComponent }
}

/// MetricKit reports on disk: one JSON file each, bounded by count and age. Knows nothing about
/// MetricKit so it can be tested with a temp directory and a fixed clock.
public struct DiagnosticsStore: Sendable {
    public let directory: URL
    public let maxFiles: Int
    public let maxAge: TimeInterval
    private let now: @Sendable () -> Date

    public init(directory: URL, maxFiles: Int = 50, maxAge: TimeInterval = 30 * 24 * 60 * 60,
                now: @escaping @Sendable () -> Date = Date.init) {
        self.directory = directory
        self.maxFiles = maxFiles
        self.maxAge = maxAge
        self.now = now
    }

    /// `<dataDir>/diagnostics` on the Mac.
    public static func directory(inDataDirectory dataDir: URL) -> URL {
        dataDir.appendingPathComponent("diagnostics", isDirectory: true)
    }

    /// Application Support/Diagnostics in the app container (the iOS companion).
    public static func containerDirectory() -> URL {
        URL.applicationSupportDirectory.appendingPathComponent("Diagnostics", isDirectory: true)
    }

    // MARK: Naming

    public static func timestamp(_ date: Date) -> String {
        shBrDiagFormatTimestamp(unixSecs: Int64(floor(date.timeIntervalSince1970)))
    }

    public static func fileName(date: Date, kind: DiagnosticsKind, sequence: Int = 1) -> String {
        shBrDiagFileName(
            unixSecs: Int64(floor(date.timeIntervalSince1970)),
            kind: kind.rust,
            sequence: Int64(sequence)
        )
    }

    /// The date and kind a stored name encodes; nil for anything else in the folder.
    public static func parse(fileName name: String) -> (date: Date, kind: DiagnosticsKind)? {
        guard let parsed = shBrDiagParseFileName(name: name) else { return nil }
        return (Date(timeIntervalSince1970: TimeInterval(parsed.timestampSecs)), DiagnosticsKind(rust: parsed.kind))
    }

    // MARK: Reading and writing

    /// Stored reports, newest first. Ignores files the store didn't name.
    public func reports() -> [DiagnosticsReport] {
        let names = (try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? []
        return shBrDiagSortReports(fileNames: names).map { entry in
            DiagnosticsReport(
                url: directory.appendingPathComponent(entry.fileName),
                date: Date(timeIntervalSince1970: TimeInterval(entry.timestampSecs)),
                kind: DiagnosticsKind(rust: entry.kind)
            )
        }
    }

    /// Writes one payload's JSON atomically, then prunes. Returns nil when an identical report is
    /// already stored: the past-payloads read at launch can hand back ones already delivered live.
    @discardableResult
    public func save(_ json: Data, kind: DiagnosticsKind) throws -> URL? {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let existing = reports()
        for report in existing where report.kind == kind {
            if (try? Data(contentsOf: report.url)) == json { return nil }
        }
        let date = now()
        let nextName = shBrDiagNextFileName(
            existingNames: existing.map(\.fileName),
            unixSecs: Int64(floor(date.timeIntervalSince1970)),
            kind: kind.rust
        )
        let url = directory.appendingPathComponent(nextName)
        try json.write(to: url, options: .atomic)
        prune()
        return url
    }

    /// Deletes reports older than `maxAge`, then all but the newest `maxFiles`.
    public func prune() {
        let names = (try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? []
        let toPrune = shBrDiagFilesToPrune(
            fileNames: names,
            nowSecs: now().timeIntervalSince1970,
            maxFiles: Int64(maxFiles),
            maxAgeSecs: maxAge
        )
        for name in toPrune {
            try? FileManager.default.removeItem(at: directory.appendingPathComponent(name))
        }
    }

    // MARK: Export

    /// Writes every stored report, newest first, into one JSON array at `destination`:
    /// `[{"file": …, "kind": …, "payload": {…}}]`. Returns how many it wrote.
    @discardableResult
    public func exportArchive(to destination: URL) throws -> Int {
        let inputs: [ShBrDiagnosticsExportInput] = reports().compactMap { report in
            guard let data = try? Data(contentsOf: report.url) else { return nil }
            return ShBrDiagnosticsExportInput(
                fileName: report.fileName,
                kind: report.kind.rust,
                payloadBytes: data
            )
        }
        let data = try shBrDiagBuildExportJson(entries: inputs)
        try data.write(to: destination, options: .atomic)
        return inputs.count
    }

    /// `vesper-diagnostics-2026-12-05T10-11-12Z.json`: the default name for an export.
    public func exportFileName() -> String {
        shBrDiagExportFileName(unixSecs: Int64(floor(now().timeIntervalSince1970)))
    }

    /// Exports to a fresh file in the temporary directory, for a share sheet. nil when there's
    /// nothing to export.
    public func exportToTemporaryFile() throws -> URL? {
        guard !reports().isEmpty else { return nil }
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(exportFileName())
        try exportArchive(to: url)
        return url
    }
}

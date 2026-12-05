import Foundation

/// What a stored MetricKit report holds; the tag in its file name.
public enum DiagnosticsKind: String, Sendable, CaseIterable {
    /// Crashes, hangs, CPU and disk-write exceptions.
    case diagnostic
    /// Daily performance metrics.
    case metric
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

    // DateFormatter is thread-safe; ISO8601FormatStyle can't drop the colons, which Finder shows as slashes.
    nonisolated(unsafe) private static let stamp: DateFormatter = {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.timeZone = TimeZone(secondsFromGMT: 0)
        f.dateFormat = "yyyy-MM-dd'T'HH-mm-ss'Z'"
        return f
    }()
    private static let stampLength = 20

    public static func timestamp(_ date: Date) -> String { stamp.string(from: date) }

    public static func fileName(date: Date, kind: DiagnosticsKind, sequence: Int = 1) -> String {
        let suffix = sequence > 1 ? "-\(sequence)" : ""
        return "\(timestamp(date))-\(kind.rawValue)\(suffix).json"
    }

    /// The date and kind a stored name encodes; nil for anything else in the folder.
    public static func parse(fileName name: String) -> (date: Date, kind: DiagnosticsKind)? {
        guard name.hasSuffix(".json"), name.count > stampLength + 1 else { return nil }
        let base = name.dropLast(".json".count)
        guard let date = stamp.date(from: String(base.prefix(stampLength))),
              base.dropFirst(stampLength).first == "-" else { return nil }
        let parts = base.dropFirst(stampLength + 1).split(separator: "-")
        guard let first = parts.first, let kind = DiagnosticsKind(rawValue: String(first)),
              parts.count == 1 || (parts.count == 2 && Int(parts[1]).map { $0 > 1 } == true) else { return nil }
        return (date, kind)
    }

    // MARK: Reading and writing

    /// Stored reports, newest first. Ignores files the store didn't name.
    public func reports() -> [DiagnosticsReport] {
        let names = (try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? []
        return names.compactMap { name in
            Self.parse(fileName: name).map {
                DiagnosticsReport(url: directory.appendingPathComponent(name), date: $0.date, kind: $0.kind)
            }
        }
        .sorted { ($0.date, $0.fileName) > ($1.date, $1.fileName) }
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
        let taken = Set(existing.map(\.fileName))
        var sequence = 1
        while taken.contains(Self.fileName(date: date, kind: kind, sequence: sequence)) { sequence += 1 }
        let url = directory.appendingPathComponent(Self.fileName(date: date, kind: kind, sequence: sequence))
        try json.write(to: url, options: .atomic)
        prune()
        return url
    }

    /// Deletes reports older than `maxAge`, then all but the newest `maxFiles`.
    public func prune() {
        let cutoff = now().addingTimeInterval(-maxAge)
        for (index, report) in reports().enumerated() where index >= maxFiles || report.date < cutoff {
            try? FileManager.default.removeItem(at: report.url)
        }
    }

    // MARK: Export

    /// Writes every stored report, newest first, into one JSON array at `destination`:
    /// `[{"file": …, "kind": …, "payload": {…}}]`. Returns how many it wrote.
    @discardableResult
    public func exportArchive(to destination: URL) throws -> Int {
        let entries: [[String: Any]] = reports().compactMap { report in
            guard let data = try? Data(contentsOf: report.url) else { return nil }
            // A payload that isn't valid JSON still goes out, as text, rather than being dropped.
            let payload: Any = (try? JSONSerialization.jsonObject(with: data))
                ?? String(decoding: data, as: UTF8.self)
            return ["file": report.fileName, "kind": report.kind.rawValue, "payload": payload]
        }
        let data = try JSONSerialization.data(withJSONObject: entries, options: [.prettyPrinted, .sortedKeys])
        try data.write(to: destination, options: .atomic)
        return entries.count
    }

    /// `vesper-diagnostics-2026-12-05T10-11-12Z.json`: the default name for an export.
    public func exportFileName() -> String {
        "vesper-diagnostics-\(Self.timestamp(now())).json"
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

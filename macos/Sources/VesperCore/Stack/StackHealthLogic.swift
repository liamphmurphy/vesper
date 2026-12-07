import Foundation
import VesperClient

public typealias StackAction = ShBrStackAction

extension ShBrStackAction: RawRepresentable, Encodable, Decodable {
    public var rawValue: String {
        switch self {
        case .restart: "restart"
        case .logs: "logs"
        case .retry: "retry"
        case .settings: "settings"
        case .storage: "storage"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "restart": self = .restart
        case "logs": self = .logs
        case "retry": self = .retry
        case "settings": self = .settings
        case "storage": self = .storage
        default: return nil
        }
    }

    public init(from decoder: any Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        guard let value = Self(rawValue: raw) else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "Invalid StackAction: \(raw)"))
        }
        self = value
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(rawValue)
    }
}

#if os(macOS)
// Port of desktop/src/stack-health.ts: the health of the bundled `vesper app` stack, derived from
// what the shell can observe. Pure, so every state has a unit test. (The Electron "remote" and
// "external" modes are dropped: the Swift app is local only.)

public typealias StackExitInfo = ShBrStackExitInfo

extension ShBrStackExitInfo {
    public init(code: Int32? = nil, signal: Int32? = nil) {
        self.init(code: code, signal: signal, stderrTail: "")
    }

    public init(code: Int32? = nil, stderrTail: String) {
        self.init(code: code, signal: nil, stderrTail: stderrTail)
    }
}

public struct StackHealthInput: Sendable {
    public var arch: String
    /// Darwin kernel major (`uname -r`), e.g. 24 for macOS 15.
    public var darwinMajor: Int?
    public var starting: Bool
    public var processRunning: Bool
    public var startError: String?
    public var exit: StackExitInfo?
    public var freeDiskBytes: Int64?
    public var minFreeDiskGb: Int
    public var image: RootfsStatus?
    public var runnerOnline: Bool?
    public var runnerStarting: Bool

    public init(
        arch: String = "arm64", darwinMajor: Int? = 24, starting: Bool = false, processRunning: Bool = true,
        startError: String? = nil, exit: StackExitInfo? = nil, freeDiskBytes: Int64? = nil, minFreeDiskGb: Int = 10,
        image: RootfsStatus? = nil, runnerOnline: Bool? = nil, runnerStarting: Bool = false
    ) {
        self.arch = arch
        self.darwinMajor = darwinMajor
        self.starting = starting
        self.processRunning = processRunning
        self.startError = startError
        self.exit = exit
        self.freeDiskBytes = freeDiskBytes
        self.minFreeDiskGb = minFreeDiskGb
        self.image = image
        self.runnerOnline = runnerOnline
        self.runnerStarting = runnerStarting
    }
}

public typealias ClassifiedStackError = ShBrClassifiedStackError

/// Live first-run sandbox preparation snapshot rendered by the window pill, Welcome Wizard, and Chat.
public typealias SandboxPrepState = ShBrSandboxPrepState

extension ShBrSandboxPrepState {
    public typealias Stage = ShBrSandboxPrepStage

    public var percentInt: Int? {
        shBrStackSandboxPrepPercent(fraction: fraction).map(Int.init)
    }

    public var bytesSummary: String? {
        shBrStackSandboxPrepBytesSummary(downloadedBytes: downloadedBytes, totalBytes: totalBytes)
    }

    public var rateText: String? {
        guard stage == .downloading, let rate = bytesPerSecond, rate > 0 else { return nil }
        return StackHealthLogic.formatRate(rate)
    }

    public var etaText: String? {
        guard stage == .downloading else { return nil }
        return StackHealthLogic.formatETA(downloadedBytes: downloadedBytes, totalBytes: totalBytes, bytesPerSecond: bytesPerSecond)
    }

    public var pillHeadline: String {
        shBrStackSandboxPrepHeadlines(stage: stage).pill
    }

    public var cardHeadline: String {
        shBrStackSandboxPrepHeadlines(stage: stage).card
    }
}

private extension StackPhase {
    var rustPhase: ShBrStackPhase {
        switch self {
        case .starting: .starting
        case .downloading: .downloading
        case .running: .running
        case .degraded: .degraded
        case .error: .error
        case .stopped: .stopped
        }
    }

    init(rustPhase: ShBrStackPhase) {
        switch rustPhase {
        case .starting: self = .starting
        case .downloading: self = .downloading
        case .running: self = .running
        case .degraded: self = .degraded
        case .error: self = .error
        case .stopped: self = .stopped
        }
    }
}

private extension RootfsStatus {
    var rustStatus: ShBrRootfsStatus {
        let st: ShBrRootfsState = switch state {
        case .checking: .checking
        case .downloading: .downloading
        case .verifying: .verifying
        case .ready: .ready
        case .error: .error
        }
        return ShBrRootfsStatus(
            state: st,
            downloadedBytes: downloadedBytes,
            totalBytes: totalBytes,
            bytesPerSecond: bytesPerSecond,
            error: error
        )
    }
}

private extension StackHealth {
    var rustHealth: ShBrStackHealth {
        ShBrStackHealth(
            phase: phase.rustPhase,
            title: title,
            message: message,
            nextStep: nextStep,
            downloadFraction: downloadFraction,
            actions: actions,
            downloadedBytes: downloadedBytes,
            totalBytes: totalBytes,
            downloadBytesPerSecond: downloadBytesPerSecond,
            isVerifyingImage: isVerifyingImage
        )
    }

    init(rustHealth h: ShBrStackHealth) {
        self.init(
            phase: StackPhase(rustPhase: h.phase),
            title: h.title,
            message: h.message,
            nextStep: h.nextStep,
            downloadFraction: h.downloadFraction,
            actions: h.actions,
            downloadedBytes: h.downloadedBytes,
            totalBytes: h.totalBytes,
            downloadBytesPerSecond: h.downloadBytesPerSecond,
            isVerifyingImage: h.isVerifyingImage
        )
    }
}

public enum StackHealthLogic {
    /// macOS 15 (Darwin 24) on Apple Silicon is the microVM runner's floor.
    public static let minDarwinMajor = 24
    static let gb: Int64 = 1 << 30

    public static func darwinMajor(release: String) -> Int? {
        shBrStackDarwinMajor(release: release).map(Int.init)
    }

    public static func formatBytes(_ n: Int64) -> String {
        shBrStackFormatBytes(n: n)
    }

    public static func formatRate(_ bytesPerSecond: Int64) -> String {
        shBrStackFormatRate(bytesPerSecond: bytesPerSecond)
    }

    public static func formatETA(downloadedBytes: Int64, totalBytes: Int64, bytesPerSecond: Int64?) -> String? {
        shBrStackFormatEta(
            downloadedBytes: downloadedBytes,
            totalBytes: totalBytes,
            bytesPerSecond: bytesPerSecond
        )
    }

    public static func sandboxPrep(
        health: StackHealth, image: RootfsStatus?, runnerOnline: Bool?, runnerStarting: Bool
    ) -> SandboxPrepState? {
        shBrStackSandboxPrep(
            health: health.rustHealth,
            image: image?.rustStatus,
            runnerOnline: runnerOnline,
            runnerStarting: runnerStarting
        )
    }

    /// Turns a start error or crash output into a named failure with a next step. First match wins.
    public static func classifyStackError(_ text: String) -> ClassifiedStackError {
        shBrStackClassifyError(text: text)
    }

    public static func derive(_ input: StackHealthInput) -> StackHealth {
        let rustInput = ShBrStackHealthInput(
            arch: input.arch,
            darwinMajor: input.darwinMajor.map(Int64.init),
            starting: input.starting,
            processRunning: input.processRunning,
            startError: input.startError,
            exit: input.exit,
            freeDiskBytes: input.freeDiskBytes,
            minFreeDiskGb: Int64(input.minFreeDiskGb),
            image: input.image?.rustStatus,
            runnerOnline: input.runnerOnline,
            runnerStarting: input.runnerStarting
        )
        return StackHealth(rustHealth: shBrStackDerive(input: rustInput))
    }

    /// Auto-restart guard: at most `max` restarts within `window` seconds.
    public static func shouldAutoRestart(restartTimes: [Date], now: Date, max: Int = 3, window: TimeInterval = 600) -> Bool {
        shBrStackShouldAutoRestart(
            restartTimestamps: restartTimes.map(\.timeIntervalSince1970),
            now: now.timeIntervalSince1970,
            max: Int64(max),
            window: window
        )
    }

    /// The last `maxBytes` of a log file, starting at a line boundary. Empty when missing.
    public static func readLogTail(_ url: URL, maxBytes: Int = 64 * 1024) -> String {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return "" }
        defer { try? handle.close() }
        guard let size = try? handle.seekToEnd() else { return "" }
        let start = size > UInt64(maxBytes) ? size - UInt64(maxBytes) : 0
        guard (try? handle.seek(toOffset: start)) != nil, let data = try? handle.readToEnd() else { return "" }
        return shBrStackSliceLogTail(bytes: data, truncated: start > 0)
    }

    public static func freeDiskBytes(at url: URL) -> Int64? {
        var probe = url
        // The data directory may not exist yet; ask its nearest existing parent.
        while !FileManager.default.fileExists(atPath: probe.path), probe.pathComponents.count > 1 {
            probe = probe.deletingLastPathComponent()
        }
        guard let values = try? probe.resourceValues(forKeys: [.volumeAvailableCapacityKey]),
              let free = values.volumeAvailableCapacity
        else { return nil }
        return Int64(free)
    }
}
#endif

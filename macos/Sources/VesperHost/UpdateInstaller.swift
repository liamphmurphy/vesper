import AppKit
import CryptoKit
import Foundation
import os
import VesperCore

/// Zero-dependency, cryptographically verified in-place macOS app updater for Developer ID signed
/// and notarized Vesper.app releases (`Vesper-arm64.dmg` + `Vesper-arm64.dmg.sha256`).
enum UpdateInstaller {
    struct StagedUpdate: Sendable {
        let version: String
        let stagedAppURL: URL
        let targetAppURL: URL
        let cleanupDirURL: URL
    }

    struct InstallError: LocalizedError, Sendable {
        let message: String
        var errorDescription: String? { message }
        init(_ message: String) { self.message = message }
    }

    /// Viewer-only packaged apps update via `Vesper-arm64-client.dmg`; full local apps use `Vesper-arm64.dmg`.
    static func preferredDmgAssetName(bundle: Bundle = .main) -> String {
        guard BundledResources.isPackaged(bundle: bundle), let res = bundle.resourceURL else {
            return Updates.dmgAssetName
        }
        return BundledResources.resolve(baseDir: res) != nil ? Updates.dmgAssetName : Updates.clientDmgAssetName
    }

    /// Reads the running bundle's Apple Developer TeamIdentifier via `codesign -dv --verbose=4`.
    /// Returns nil for unbundled binaries or ad-hoc signed development builds.
    static func currentBundleTeamIdentifier(bundlePath: String = Bundle.main.bundlePath) -> String? {
        guard bundlePath.hasSuffix(".app") else { return nil }
        guard let output = try? runTool("/usr/bin/codesign", ["-dv", "--verbose=4", bundlePath]) else {
            return nil
        }
        return shSetUpdatesParseCodesignTeamId(output: output.combined)
    }

    /// Downloads the release DMG and its `.sha256` checksum, verifies the digest, mounts the DMG
    /// read-only, verifies `Vesper.app`'s signature, matching Team ID, and Gatekeeper notarization,
    /// and stages a verified copy ready to swap after clean shutdown.
    static func downloadAndStage(
        update: UpdateInfo,
        runningTeamID: String,
        dmgAssetName: String = Updates.dmgAssetName,
        targetAppURL: URL = Bundle.main.bundleURL,
        onProgress: @MainActor @Sendable @escaping (String) -> Void,
        onDownload: @MainActor @Sendable @escaping (Int64, Int64) -> Void = { _, _ in }
    ) async throws -> StagedUpdate {
        guard let dmgRaw = update.dmgURL, let dmgURL = URL(string: dmgRaw),
              let shaRaw = update.sha256URL, let shaURL = URL(string: shaRaw) else {
            throw InstallError("This release is missing a verified DMG or SHA-256 asset.")
        }
        let targetParent = targetAppURL.deletingLastPathComponent()
        let targetWritable = !FileManager.default.fileExists(atPath: targetAppURL.path)
            || FileManager.default.isWritableFile(atPath: targetAppURL.path)
        guard FileManager.default.isWritableFile(atPath: targetParent.path), targetWritable else {
            throw InstallError("Vesper doesn\u{2019}t have permission to replace \(targetAppURL.path). Open the release page and drag Vesper.app into Applications instead.")
        }

        let sessionConfig = URLSessionConfiguration.ephemeral
        sessionConfig.httpShouldSetCookies = false
        sessionConfig.requestCachePolicy = .reloadIgnoringLocalCacheData
        let session = URLSession(configuration: sessionConfig)
        defer { session.invalidateAndCancel() }

        await onProgress("Fetching SHA-256 checksum\u{2026}")
        let (shaData, shaResp) = try await session.data(from: shaURL)
        guard let shaHTTP = shaResp as? HTTPURLResponse, (200..<300).contains(shaHTTP.statusCode) else {
            throw InstallError("Couldn\u{2019}t download the release checksum.")
        }
        guard let shaText = String(data: shaData, encoding: .utf8),
              let expectedHash = Updates.parseSHA256Checksum(shaText, expectedFileName: dmgAssetName) else {
            throw InstallError("The release SHA-256 checksum file is malformed.")
        }

        let workDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-update-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: workDir, withIntermediateDirectories: true)

        var keepWorkDir = false
        defer {
            if !keepWorkDir {
                try? FileManager.default.removeItem(at: workDir)
            }
        }

        await onProgress("Downloading Vesper \(update.version)\u{2026}")
        let (downloadedTmp, dmgResp) = try await session.download(from: dmgURL, delegate: TransferProgress(report: onDownload))
        guard let dmgHTTP = dmgResp as? HTTPURLResponse, (200..<300).contains(dmgHTTP.statusCode) else {
            try? FileManager.default.removeItem(at: downloadedTmp)
            throw InstallError("Couldn\u{2019}t download Vesper-\(update.version) DMG.")
        }
        let dmgFile = workDir.appendingPathComponent(dmgAssetName)
        try FileManager.default.moveItem(at: downloadedTmp, to: dmgFile)

        await onProgress("Verifying SHA-256 checksum\u{2026}")
        let actualHash = try computeSHA256(of: dmgFile)
        guard actualHash == expectedHash else {
            throw InstallError("Downloaded DMG failed SHA-256 verification. Update aborted.")
        }

        await onProgress("Mounting and verifying signature & notarization\u{2026}")
        let mountPoint = try mountReadOnlyDMG(at: dmgFile)
        defer {
            _ = try? runTool("/usr/bin/hdiutil", ["detach", "-quiet", "-force", mountPoint.path])
        }

        let mountedApp = mountPoint.appendingPathComponent("Vesper.app", isDirectory: true)
        guard FileManager.default.fileExists(atPath: mountedApp.path) else {
            throw InstallError("Vesper.app was not found inside the downloaded DMG.")
        }

        let verifyResult = try runTool("/usr/bin/codesign", ["--verify", "--deep", "--strict", mountedApp.path])
        guard verifyResult.status == 0 else {
            throw InstallError("Downloaded Vesper.app failed code signature verification.")
        }

        let infoResult = try runTool("/usr/bin/codesign", ["-dv", "--verbose=4", mountedApp.path])
        guard infoResult.status == 0,
              let mountedTeamID = shSetUpdatesParseCodesignTeamId(output: infoResult.combined),
              mountedTeamID == runningTeamID else {
            throw InstallError("Downloaded Vesper.app was signed by a different Team ID. Update aborted.")
        }

        let spctlResult = try runTool("/usr/sbin/spctl", ["--assess", "--type", "execute", "-vv", mountedApp.path])
        guard spctlResult.status == 0 else {
            throw InstallError("Downloaded Vesper.app failed Gatekeeper notarization assessment.")
        }

        await onProgress("Staging verified update\u{2026}")
        let stagedApp = workDir.appendingPathComponent("Vesper.app", isDirectory: true)
        let dittoResult = try runTool("/usr/bin/ditto", [mountedApp.path, stagedApp.path])
        guard dittoResult.status == 0 else {
            throw InstallError("Couldn\u{2019}t stage the verified app bundle.")
        }
        try? FileManager.default.removeItem(at: dmgFile)

        keepWorkDir = true
        return StagedUpdate(
            version: update.version,
            stagedAppURL: stagedApp,
            targetAppURL: targetAppURL,
            cleanupDirURL: workDir
        )
    }

    /// Spawns a detached swap-and-relaunch helper that waits for the current Vesper process to exit
    /// cleanly (aborting safely without touching the bundle if quit is cancelled), atomically swaps
    /// the verified app into place, and relaunches it.
    @MainActor
    static func installAndRelaunch(_ staged: StagedUpdate) throws {
        let script = """
        set -eu
        pid="$1"
        staged="$2"
        target="$3"
        workdir="$4"
        version="$5"
        backup="${target}.vesper-old"

        echo "[$(/bin/date -u '+%Y-%m-%dT%H:%M:%SZ')] Vesper updater starting swap to ${version} (pid=${pid}, target=${target})"

        # Wait up to 45s for the running app (and its embedded stack) to shut down cleanly.
        waited=0
        while kill -0 "$pid" 2>/dev/null; do
            sleep 0.5
            waited=$((waited + 1))
            if [ "$waited" -ge 90 ]; then
                echo "[$(/bin/date -u '+%Y-%m-%dT%H:%M:%SZ')] Timed out waiting for pid ${pid} to exit; aborting update." >&2
                rm -rf "$workdir"
                exit 0
            fi
        done

        rm -rf "$backup"
        if ! mv "$target" "$backup"; then
            echo "[$(/bin/date -u '+%Y-%m-%dT%H:%M:%SZ')] Failed to move ${target} to ${backup}; aborting update." >&2
            rm -rf "$workdir"
            exit 1
        fi
        if ! /usr/bin/ditto "$staged" "$target"; then
            echo "[$(/bin/date -u '+%Y-%m-%dT%H:%M:%SZ')] Failed to copy staged bundle into ${target}; restoring backup." >&2
            rm -rf "$target"
            mv "$backup" "$target"
            rm -rf "$workdir"
            exit 1
        fi
        rm -rf "$backup" "$workdir"
        echo "[$(/bin/date -u '+%Y-%m-%dT%H:%M:%SZ')] Swap succeeded; relaunching ${target}"
        /usr/bin/open -n "$target"
        """

        let logHandle = openUpdateLogHandle()
        defer {
            if logHandle !== FileHandle.nullDevice {
                try? logHandle.close()
            }
        }

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/bin/sh")
        proc.arguments = [
            "-c", script, "--",
            String(ProcessInfo.processInfo.processIdentifier),
            staged.stagedAppURL.path,
            staged.targetAppURL.path,
            staged.cleanupDirURL.path,
            staged.version,
        ]
        proc.standardInput = FileHandle.nullDevice
        proc.standardOutput = logHandle
        proc.standardError = logHandle
        try proc.run()

        DesktopHost.emit(["action": "quit"])
    }

    // MARK: - Helpers

    struct ToolOutput: Sendable {
        let status: Int32
        let stdout: Data
        let stderr: Data
        var combined: String {
            (String(data: stdout, encoding: .utf8) ?? "") + "\n" + (String(data: stderr, encoding: .utf8) ?? "")
        }
    }

    static func runTool(_ path: String, _ args: [String]) throws -> ToolOutput {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: path)
        proc.arguments = args
        let outPipe = Pipe()
        let errPipe = Pipe()
        proc.standardOutput = outPipe
        proc.standardError = errPipe
        try proc.run()

        let outHandle = outPipe.fileHandleForReading
        let errHandle = errPipe.fileHandleForReading
        let outBox = OSAllocatedUnfairLock<Data>(initialState: Data())
        let errBox = OSAllocatedUnfairLock<Data>(initialState: Data())
        let group = DispatchGroup()
        let queue = DispatchQueue.global(qos: .userInitiated)

        group.enter()
        queue.async {
            let data = outHandle.readDataToEndOfFile()
            outBox.withLock { $0 = data }
            group.leave()
        }
        group.enter()
        queue.async {
            let data = errHandle.readDataToEndOfFile()
            errBox.withLock { $0 = data }
            group.leave()
        }

        group.wait()
        proc.waitUntilExit()
        let outData = outBox.withLock { $0 }
        let errData = errBox.withLock { $0 }
        return ToolOutput(status: proc.terminationStatus, stdout: outData, stderr: errData)
    }

    private static func openUpdateLogHandle() -> FileHandle {
        let logDir = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Logs/Vesper", isDirectory: true)
        let logURL = logDir.appendingPathComponent("update.log", isDirectory: false)
        do {
            try FileManager.default.createDirectory(at: logDir, withIntermediateDirectories: true)
            if !FileManager.default.fileExists(atPath: logURL.path) {
                FileManager.default.createFile(atPath: logURL.path, contents: nil)
            }
            let handle = try FileHandle(forWritingTo: logURL)
            try handle.truncate(atOffset: 0)
            return handle
        } catch {
            return FileHandle.nullDevice
        }
    }

    private static func computeSHA256(of fileURL: URL) throws -> String {
        let handle = try FileHandle(forReadingFrom: fileURL)
        defer { try? handle.close() }
        var hasher = SHA256()
        while autoreleasepool(invoking: {
            let chunk = handle.readData(ofLength: 1024 * 1024)
            if chunk.isEmpty { return false }
            hasher.update(data: chunk)
            return true
        }) {}
        return hasher.finalize().map { String(format: "%02x", $0) }.joined()
    }

    private static func mountReadOnlyDMG(at dmgURL: URL) throws -> URL {
        let res = try runTool("/usr/bin/hdiutil", ["attach", "-nobrowse", "-readonly", "-plist", dmgURL.path])
        guard res.status == 0 else {
            throw InstallError("Couldn\u{2019}t mount the downloaded DMG.")
        }
        guard let plist = try PropertyListSerialization.propertyList(from: res.stdout, format: nil) as? [String: Any],
              let entities = plist["system-entities"] as? [[String: Any]] else {
            throw InstallError("Couldn\u{2019}t read mounted DMG volume information.")
        }
        for entity in entities {
            if let path = entity["mount-point"] as? String, !path.isEmpty {
                return URL(fileURLWithPath: path, isDirectory: true)
            }
        }
        throw InstallError("Mounted DMG had no readable volume mount point.")
    }
}

/// Keep the standard URLSession download and its verification path. Sample the
/// task at a bounded rate, suppressing percentages for unknown content lengths.
private final class TransferProgress: NSObject, URLSessionTaskDelegate {
    let report: @MainActor @Sendable (Int64, Int64) -> Void
    init(report: @MainActor @Sendable @escaping (Int64, Int64) -> Void) {
        self.report = report
    }

    func urlSession(_ session: URLSession, didCreateTask task: URLSessionTask) {
        Task { @MainActor [report] in
            var previous: Int64 = -1
            while task.state != .completed && task.state != .canceling {
                let total = task.countOfBytesExpectedToReceive
                let received = task.countOfBytesReceived
                if total > 0 && received != previous {
                    report(received, total)
                    previous = received
                }
                try? await Task.sleep(for: .milliseconds(300))
            }
        }
    }
}

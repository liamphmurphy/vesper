import Darwin
import Foundation

/// Finds and stops `vesper runner connect` processes still running on a
/// contributed runner's state directory that this VesperHost didn't start:
/// ones an earlier VesperHost left behind when it was killed or the app was
/// replaced without a clean quit (launchd adopts them and they keep running).
///
/// Two runners on one state directory share its VM disks and node credential:
/// the second can't attach disks the first one's VMs hold, and the server
/// hands the node's session to whichever connected last, cutting the other's
/// turns every few seconds. `vesper runner connect` refuses to start while
/// another holds the directory's lock, so the stale one must go first.
enum LeftoverRunnerReaper {
    /// Whether `argv` is `vesper runner connect` with `--data-dir stateDirectory`
    /// (or `--data-dir=stateDirectory`).
    static func isRunnerConnect(argv: [String], stateDirectory: String) -> Bool {
        guard let exe = argv.first, URL(fileURLWithPath: exe).lastPathComponent == "vesper" else {
            return false
        }
        let args = Array(argv.dropFirst())
        guard let runner = args.firstIndex(of: "runner"),
              args.index(after: runner) < args.endIndex,
              args[args.index(after: runner)] == "connect"
        else { return false }
        let wanted = standardized(stateDirectory)
        for (i, arg) in args.enumerated() {
            if arg == "--data-dir", i + 1 < args.count, standardized(args[i + 1]) == wanted {
                return true
            }
            if arg.hasPrefix("--data-dir="), standardized(String(arg.dropFirst("--data-dir=".count))) == wanted {
                return true
            }
        }
        return false
    }

    /// Runners on `stateDirectory` other than `excluding` (the ones this
    /// supervisor owns).
    static func leftoverRunners(stateDirectory: URL, excluding: Set<pid_t>) -> [pid_t] {
        let me = getpid()
        return allPIDs().filter { pid in
            // The executable's name first: reading argv costs a `KERN_ARGMAX`
            // buffer per process.
            guard pid > 1, pid != me, !excluding.contains(pid),
                  executableName(of: pid) == "vesper",
                  let argv = arguments(of: pid)
            else { return false }
            return isRunnerConnect(argv: argv, stateDirectory: stateDirectory.path)
        }
    }

    /// Stops the leftover runners on `stateDirectory`: `SIGTERM`, so each
    /// cancels its turns and stops its VMs and `vesper-vz`, then `SIGKILL` for
    /// any still running after `grace`. A killed runner can't stop its
    /// `vesper-vz` (whose VMs hold the run disks), so the `vesper-vz` children
    /// it had are stopped the same way once it's gone. Returns the runners'
    /// pids.
    @discardableResult
    static func stopLeftoverRunners(
        stateDirectory: URL,
        excluding: Set<pid_t>,
        grace: Duration = .seconds(10)
    ) async -> [pid_t] {
        let pids = leftoverRunners(stateDirectory: stateDirectory, excluding: excluding)
        guard !pids.isEmpty else { return [] }
        vlog("contributed runner: stopping leftover runner(s) \(pids) on \(stateDirectory.path)")
        // Before signalling: once a runner exits, its children are launchd's.
        let helpers = pids.flatMap { children(of: $0) }.filter { executableName(of: $0) == "vesper-vz" }
        await terminate(pids, grace: grace, label: "leftover runner") {
            isSameRunner($0, stateDirectory: stateDirectory)
        }
        let liveHelpers = helpers.filter { executableName(of: $0) == "vesper-vz" }
        if !liveHelpers.isEmpty {
            await terminate(liveHelpers, grace: grace, label: "leftover vesper-vz") {
                executableName(of: $0) == "vesper-vz"
            }
        }
        return pids
    }

    /// `SIGTERM`s `pids`, waits up to `grace` while `stillThere` holds, then
    /// `SIGKILL`s those left. `stillThere` re-checks each pid is the same
    /// process, so a reused pid is never signalled.
    private static func terminate(
        _ pids: [pid_t],
        grace: Duration,
        label: String,
        stillThere: (pid_t) -> Bool
    ) async {
        for pid in pids {
            kill(pid, SIGTERM)
        }
        let deadline = ContinuousClock.now + grace
        var alive = pids
        while !alive.isEmpty, ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(50))
            alive = alive.filter(stillThere)
        }
        for pid in alive {
            vlog("contributed runner: \(label) \(pid) ignored SIGTERM; killing it")
            kill(pid, SIGKILL)
        }
    }

    /// The file name of `pid`'s executable, or `nil` once it has exited.
    static func executableName(of pid: pid_t) -> String? {
        var path = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
        let count = proc_pidpath(pid, &path, UInt32(path.count))
        guard count > 0 else { return nil }
        let raw = String(decoding: path.prefix(Int(count)).map { UInt8(bitPattern: $0) }, as: UTF8.self)
        return URL(fileURLWithPath: raw).lastPathComponent
    }

    static func children(of pid: pid_t) -> [pid_t] {
        var pids = [pid_t](repeating: 0, count: 256)
        let bytes = pids.withUnsafeMutableBytes { buf in
            proc_listchildpids(pid, buf.baseAddress, Int32(buf.count))
        }
        guard bytes > 0 else { return [] }
        // Returns a count of pids on current macOS (bytes on some older ones).
        let count = min(Int(bytes), pids.count)
        return pids.prefix(count).filter { $0 > 1 }
    }

    /// Whether `pid` is still the runner on `stateDirectory` (not exited, and
    /// not a reused pid), so a signal never reaches some other process.
    private static func isSameRunner(_ pid: pid_t, stateDirectory: URL) -> Bool {
        guard let argv = arguments(of: pid) else { return false }
        return isRunnerConnect(argv: argv, stateDirectory: stateDirectory.path)
    }

    private static func standardized(_ path: String) -> String {
        URL(fileURLWithPath: path).standardizedFileURL.path
    }

    private static func allPIDs() -> [pid_t] {
        let capacity = proc_listallpids(nil, 0)
        guard capacity > 0 else { return [] }
        var pids = [pid_t](repeating: 0, count: Int(capacity) + 64)
        let count = pids.withUnsafeMutableBytes { buf in
            proc_listallpids(buf.baseAddress, Int32(buf.count))
        }
        guard count > 0 else { return [] }
        return Array(pids.prefix(Int(count)))
    }

    /// `pid`'s argv from `KERN_PROCARGS2` (`argc`, the executable path, then
    /// NUL-separated arguments); `nil` for a process this user can't inspect.
    static func arguments(of pid: pid_t) -> [String]? {
        var mib: [Int32] = [CTL_KERN, KERN_ARGMAX]
        var argMax: Int32 = 0
        var size = MemoryLayout<Int32>.size
        guard sysctl(&mib, 2, &argMax, &size, nil, 0) == 0, argMax > 0 else { return nil }

        var buffer = [UInt8](repeating: 0, count: Int(argMax))
        mib = [CTL_KERN, KERN_PROCARGS2, pid]
        size = buffer.count
        guard sysctl(&mib, 3, &buffer, &size, nil, 0) == 0,
              size > MemoryLayout<Int32>.size
        else { return nil }

        let argc = buffer.withUnsafeBytes { $0.loadUnaligned(as: Int32.self) }
        guard argc > 0 else { return nil }
        var index = MemoryLayout<Int32>.size
        // Skip the executable path and the NUL padding after it.
        while index < size, buffer[index] != 0 { index += 1 }
        while index < size, buffer[index] == 0 { index += 1 }

        var argv: [String] = []
        argv.reserveCapacity(Int(argc))
        while argv.count < Int(argc), index < size {
            let start = index
            while index < size, buffer[index] != 0 { index += 1 }
            argv.append(String(decoding: buffer[start..<index], as: UTF8.self))
            index += 1
        }
        return argv.count == Int(argc) ? argv : nil
    }
}

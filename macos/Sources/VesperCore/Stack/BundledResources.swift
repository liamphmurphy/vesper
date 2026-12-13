import Foundation

/// The files `vesper app` needs, found under a resources directory (Contents/Resources of the
/// packaged app, or `macos/staged` in development).
public struct BundledResources: Sendable, Equatable {
    public var baseDir: URL
    public var vesperBin: URL
    public var postgresBinDir: URL
    public var kernelPath: URL?
    /// `<base>/fonts` (Inter + Liberation TTFs for native PDF and design rendering), when bundled.
    public var fontsDir: URL?
    /// `<base>/bin/vesper-vz`, the Apple Virtualization.framework helper for the Rust runner, when bundled.
    public var vzBin: URL?

    public init(baseDir: URL, vesperBin: URL, postgresBinDir: URL, kernelPath: URL? = nil, fontsDir: URL? = nil, vzBin: URL? = nil) {
        self.baseDir = baseDir
        self.vesperBin = vesperBin
        self.postgresBinDir = postgresBinDir
        self.kernelPath = kernelPath
        self.fontsDir = fontsDir
        self.vzBin = vzBin
    }

    /// nil unless `bin/vesper` and `postgres/bin/postgres` exist.
    public static func resolve(baseDir: URL) -> BundledResources? {
        let fm = FileManager.default
        let vesper = baseDir.appendingPathComponent("bin/vesper")
        let postgres = baseDir.appendingPathComponent("postgres/bin/postgres")
        guard fm.fileExists(atPath: vesper.path), fm.fileExists(atPath: postgres.path) else { return nil }
        let kernel = baseDir.appendingPathComponent("images/vmlinux")
        let fonts = baseDir.appendingPathComponent("fonts")
        let vz = baseDir.appendingPathComponent("bin/vesper-vz")
        var isFontsDir: ObjCBool = false
        let hasFonts = fm.fileExists(atPath: fonts.path, isDirectory: &isFontsDir) && isFontsDir.boolValue
        return BundledResources(
            baseDir: baseDir,
            vesperBin: vesper,
            postgresBinDir: baseDir.appendingPathComponent("postgres/bin"),
            kernelPath: fm.fileExists(atPath: kernel.path) ? kernel : nil,
            fontsDir: hasFonts ? fonts : nil,
            vzBin: fm.isExecutableFile(atPath: vz.path) ? vz : nil
        )
    }

    /// Where the resources are: `VESPER_RESOURCES_DIR`, else the packaged app's Resources, else
    /// (not in a .app) `<repo>/macos/staged` found by walking up from the executable and the
    /// current directory.
    public static func locate(environment: [String: String] = ProcessInfo.processInfo.environment, bundle: Bundle = .main) -> URL? {
        if let override = environment["VESPER_RESOURCES_DIR"]?.trimmingCharacters(in: .whitespaces), !override.isEmpty {
            return URL(fileURLWithPath: override, isDirectory: true)
        }
        if bundle.bundleURL.pathExtension == "app", let resources = bundle.resourceURL { return resources }
        let starts = [bundle.executableURL?.deletingLastPathComponent(), URL(fileURLWithPath: FileManager.default.currentDirectoryPath)].compactMap { $0 }
        for start in starts {
            var dir = start
            for _ in 0..<12 {
                let candidate = dir.appendingPathComponent("macos/staged", isDirectory: true)
                if FileManager.default.fileExists(atPath: candidate.appendingPathComponent("bin/vesper").path) { return candidate }
                let parent = dir.deletingLastPathComponent()
                if parent.path == dir.path { break }
                dir = parent
            }
        }
        return nil
    }

    /// True when running from a .app bundle.
    public static func isPackaged(bundle: Bundle = .main) -> Bool { bundle.bundleURL.pathExtension == "app" }
}

/// The environment and arguments for `vesper app` (docs/dev/native-mac-app.md, "Shell ↔ Rust").
public struct StackLaunch: Sendable {
    public var resources: BundledResources
    public var dataDirectory: URL
    public var secretsKey: String
    public var port: Int
    /// Where to download agent-base.erofs on first launch (packaged builds). VESPER_ROOTFS_URL in the environment wins.
    public var rootfsUrl: String?
    /// Runs the local runner executes at once (RUNNER_MAX_CONCURRENT). The variable in the environment wins.
    public var runnerSlots: Int?
    /// Most memory one agent VM may use, in MiB (RUNNER_MEMORY_MB). The variable in the environment wins.
    public var runnerMemoryMb: Int?
    /// PEM or DER files of roots agent VMs trust, for a TLS-inspecting proxy (RUNNER_EXTRA_CA_FILE). The variable in the environment wins.
    public var extraCaFiles: [String]
    /// Optional TLS listen address for LAN/Tailscale companion devices (VESPER_COMPANION_ADDR), e.g. ":8443".
    public var companionAddr: String?

    public init(
        resources: BundledResources, dataDirectory: URL, secretsKey: String, port: Int = 8080,
        rootfsUrl: String? = nil, runnerSlots: Int? = nil, runnerMemoryMb: Int? = nil, extraCaFiles: [String] = [],
        companionAddr: String? = nil
    ) {
        self.resources = resources
        self.dataDirectory = dataDirectory
        self.secretsKey = secretsKey
        self.port = port
        self.rootfsUrl = rootfsUrl
        self.runnerSlots = runnerSlots
        self.runnerMemoryMb = runnerMemoryMb
        self.extraCaFiles = extraCaFiles
        self.companionAddr = companionAddr
    }

    public var address: String { "127.0.0.1:\(port)" }

    /// RUNNER_MEMORY_MB for the VM memory setting: its GB, or with 0 ("automatic") a quarter of host RAM
    /// clamped to 8–32 GB. VMs only take host RAM they touch, but each concurrent run can grow to this.
    public static func runnerMemoryMb(settingGb: Int, physicalMemory: UInt64 = ProcessInfo.processInfo.physicalMemory) -> Int {
        if settingGb > 0 { return settingGb * 1024 }
        let quarterGb = Int(physicalMemory / 4 / (1 << 30))
        return min(max(quarterGb, 8), 32) * 1024
    }

    public var arguments: [String] { ["app", "-data-dir", dataDirectory.path, "-addr", address] }

    /// The environment `vesper app` runs with: inherit, then set ours; never VESPER_NO_SIGNIN.
    public func environment(base: [String: String] = ProcessInfo.processInfo.environment) -> [String: String] {
        var env = base
        env["SECRETS_KEY"] = secretsKey
        env["VESPER_APP_DATA_DIR"] = dataDirectory.path
        env["VESPER_APP_ADDR"] = address
        env["VESPER_POSTGRES_BIN_DIR"] = resources.postgresBinDir.path
        if let kernel = resources.kernelPath { env["VESPER_KERNEL_PATH"] = kernel.path }
        if let fonts = resources.fontsDir { env["VESPER_FONTS_DIR"] = fonts.path }
        if let vz = resources.vzBin, base["VESPER_VZ_BIN"]?.trimmingCharacters(in: .whitespaces).isEmpty ?? true {
            env["VESPER_VZ_BIN"] = vz.path
        }
        if let url = rootfsUrl, base["VESPER_ROOTFS_URL"]?.trimmingCharacters(in: .whitespaces).isEmpty ?? true {
            env["VESPER_ROOTFS_URL"] = url
        }
        if let slots = runnerSlots, slots > 0, base["RUNNER_MAX_CONCURRENT"]?.trimmingCharacters(in: .whitespaces).isEmpty ?? true {
            env["RUNNER_MAX_CONCURRENT"] = String(slots)
        }
        if let mb = runnerMemoryMb, mb > 0, base["RUNNER_MEMORY_MB"]?.trimmingCharacters(in: .whitespaces).isEmpty ?? true {
            env["RUNNER_MEMORY_MB"] = String(mb)
        }
        let caPaths = extraCaFiles.filter { !$0.isEmpty }
        if !caPaths.isEmpty, base["RUNNER_EXTRA_CA_FILE"]?.trimmingCharacters(in: .whitespaces).isEmpty ?? true {
            env["RUNNER_EXTRA_CA_FILE"] = caPaths.joined(separator: ":")
        }
        if let addr = companionAddr, !addr.isEmpty, base["VESPER_COMPANION_ADDR"]?.trimmingCharacters(in: .whitespaces).isEmpty ?? true {
            env["VESPER_COMPANION_ADDR"] = addr
        }
        env["VESPER_APP_SIGN_IN_CODE"] = "stdout"
        env.removeValue(forKey: "VESPER_NO_SIGNIN")
        return env
    }
}

import SwiftUI
import VesperCore

struct SettingsRunnersPane: View {
    let aux: AuxWindows
    @Bindable var navigation: SettingsNavigation

    @State private var selectedSnapshotRunId = ""
    @State private var editingRecipeRepo: String?
    @State private var recipeDraft = ""
    @State private var recipeParseError: String?
    @State private var newToolboxPkg = ""
    @State private var editingPin = false
    @State private var pinChannelDraft = ""
    @State private var pinRevDraft = ""
    @State private var repoNewPkgDrafts: [String: String] = [:]
    @State private var meshNodes: [RunnerMeshNodeItem] = []
    @State private var meshLoading = false
    @State private var meshError: String?
    @State private var showingMintEnrollment = false
    @State private var enrollmentLabelDraft = ""
    @State private var mintedEnrollment: MintedEnrollmentCodeInfo?
    @State private var copiedEnrollmentField: String?
    @State private var busy = false
    @State private var errorMessage: String?
    @State private var statusMessage: String?

    private var store: QueryStore? { aux.store }

    var body: some View {
        let runnerEntry = store?.entry(API.getRunnerStatus())
        let vmDepsEntry = store?.entry(API.getVMDepsConfig())
        let storageEntry = store?.entry(API.getRunnerStorage())
        let modelsEntry = store?.entry(API.listChatModels())
        let envRequest = API.getRunnerEnvironment(runId: navigation.runnerRunId)
        let envEntry = store?.entry(envRequest)
        let testEnvEntry = store?.entry(API.listTestEnvironments())

        SettingsScrollContainer {
            SettingsPaneHeader(
                "Runners",
                subtitle: "Online runner capacity, shared Nix binary cache, workspace toolbox, environment snapshots, and repo recipes."
            ) {
                Button("Refresh") {
                    Task {
                        await store?.refetch(API.getRunnerStatus())
                        await store?.refetch(API.getVMDepsConfig())
                        await store?.refetch(API.getRunnerStorage())
                        await store?.refetch(API.listChatModels())
                        await store?.refetch(envRequest)
                        await store?.refetch(API.listTestEnvironments())
                        await loadRunnerMeshNodes()
                    }
                }
            }

            if let errorMessage {
                SettingsBanner(tone: .blocked, title: "Runner action failed", message: errorMessage)
            }
            if let statusMessage {
                SettingsBanner(tone: .done, title: statusMessage)
            }

            // MARK: Runner status & settings
            if let status = runnerEntry?.data {
                let vmDeps = vmDepsEntry?.data
                HStack(spacing: 12) {
                    statBox(
                        label: "Runners online",
                        value: "\(status.runners.count)",
                        sub: "\(status.busy)/\(status.slots) slots · \(status.online ? "Online" : (status.starting == true ? "Starting\u{2026}" : "Offline"))"
                    )
                    statBox(
                        label: "Pinned nixpkgs",
                        value: vmDeps?.shortRev ?? "\u{2014}",
                        sub: vmDeps.map {
                            let mode = $0.autoUpdate ? VMDepsDisplay.cadenceLabel(days: $0.refreshIntervalDays) : "Manual"
                            return "\($0.nixpkgsChannel) · \(mode)"
                        } ?? "Loading pin\u{2026}"
                    )
                    statBox(
                        label: "Shared Nix Cache",
                        value: vmDeps.map { VMDepsDisplay.formatBytes($0.cacheStats.totalBytes) } ?? "\u{2014}",
                        sub: vmDeps.map { "\(VMDepsDisplay.overallHitRate(buckets: $0.cacheStats.buckets)) hit · \($0.cacheStats.nixClosures) closures" } ?? "Pull-through cache"
                    )
                    statBox(
                        label: "Workspace Toolbox",
                        value: vmDeps.map { "\($0.approvedToolbox.count) pkgs" } ?? "\u{2014}",
                        sub: "Zero-prompt across personas"
                    )
                }

                if let vmDeps {
                    sharedNixCacheCard(vmDeps: vmDeps)
                    if let storage = storageEntry?.data {
                        runnerStorageCard(storage: storage)
                    }
                    workspaceToolboxCard(vmDeps: vmDeps)
                } else if vmDepsEntry?.isFetching == true {
                    SettingsCard("Shared Nix Cache & Toolbox") {
                        ProgressView("Loading Nix cache configuration\u{2026}")
                    }
                }

                SettingsCard("Runner settings & backends") {
                    Toggle(isOn: Binding(
                        get: { status.hostFolderWorkspaces },
                        set: { next in updateHostFolderWorkspaces(next) }
                    )) {
                        Text("Host-folder workspaces")
                        Text("Keep git checkouts in each runner's host_workspaces_dir instead of inside temporary run disks.")
                    }
                    .disabled(busy)

                    if !status.runners.isEmpty {
                        Divider()
                        ForEach(status.runners, id: \.id) { runner in
                            HStack(alignment: .top, spacing: 10) {
                                VStack(alignment: .leading, spacing: 3) {
                                    HStack(spacing: 6) {
                                        Text(runner.id).font(.callout.monospaced().weight(.medium))
                                        SettingsBadge(label: runner.backend.rawValue, tone: .done)
                                        if let version = runner.version, !version.isEmpty {
                                            Text("v\(version)").font(.caption).foregroundStyle(.secondary)
                                        }
                                    }
                                    if let dir = runner.hostWorkspacesDir, !dir.isEmpty {
                                        Text("Host dir: \(dir)").font(.caption.monospaced()).foregroundStyle(.secondary)
                                    }
                                    Text("Heartbeat \(SettingsDateFormatter.relative(runner.heartbeatAt))")
                                        .font(.caption2)
                                        .foregroundStyle(.tertiary)
                                }
                                Spacer()
                                Text("\(runner.running) / \(runner.slotLimit ?? runner.maxConcurrent) running")
                                    .font(.callout.monospaced())
                                    .foregroundStyle(.secondary)
                            }
                            Divider()
                        }
                    } else {
                        Text("No runner online. Active chats and workflows wait until a runner connects.")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    }
                }

                subagentTierRulesCard(status: status, groups: modelsEntry?.data)
            } else if runnerEntry?.isFetching == true {
                SettingsCard { ProgressView("Loading runner status…") }
            } else {
                SettingsUnavailableCard(title: "Couldn't load runner status", error: runnerEntry?.error) {
                    Task { await store?.refetch(API.getRunnerStatus()) }
                }
            }

            // MARK: Compute Runner Mesh (/api/v1/runner-nodes)
            computeRunnerMeshCard()

            // MARK: Runner environment (/settings/runner)
            if navigation.runnerRunId != nil {
                SettingsBanner(tone: .neutral, title: "Showing the environment recorded for run \(navigation.runnerRunId ?? "").") {
                    Button("View latest environments") {
                        navigation.runnerRunId = nil
                        selectedSnapshotRunId = ""
                    }
                }
            }

            if let env = envEntry?.data {
                let snapshot = env.snapshots.first(where: { $0.runId == selectedSnapshotRunId }) ?? env.snapshots.first
                SettingsCard("Runner environment snapshots", subtitle: "Shared tools, caches, and dependencies reported during workspace setup.") {
                    if let snapshot {
                        let report = snapshot.report
                        let live = env.runner.runners.contains(where: { $0.id == snapshot.runnerId })
                        if navigation.runnerRunId == nil && env.snapshots.count > 1 {
                            Picker("Snapshot", selection: $selectedSnapshotRunId) {
                                ForEach(env.snapshots, id: \.runId) { s in
                                    Text("\(s.projectName) · \(s.runnerId.isEmpty ? "Unknown runner" : s.runnerId) · \(reportStatusLabel(s.report.status))")
                                        .tag(s.runId)
                                }
                            }
                        }

                        HStack(alignment: .top) {
                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 6) {
                                    Text(snapshot.projectName).font(.headline)
                                    Text(snapshot.projectKey).font(.caption.monospaced()).foregroundStyle(.secondary)
                                    SettingsBadge(label: live ? "Runner online" : "Runner offline", tone: live ? .done : .neutral)
                                    SettingsBadge(label: reportStatusLabel(report.status), tone: reportStatusTone(report.status))
                                }
                                Text("\(snapshot.runnerId.isEmpty ? "Unknown runner" : snapshot.runnerId) · \(snapshot.backend)")
                                    .font(.caption.monospaced())
                                    .foregroundStyle(.secondary)
                                Text("Observed \(SettingsDateFormatter.absolute(snapshot.recordedAt))")
                                    .font(.caption)
                                    .foregroundStyle(.tertiary)
                            }
                            Spacer()
                            Button("\(snapshot.ticketKey) run log") {
                                aux.openInMainWindow("/runs/\(snapshot.runId)")
                            }
                        }

                        if report.status == .failed {
                            SettingsBanner(tone: .blocked, title: "Dependency setup failed", message: report.error ?? "Open the run log for details.")
                        } else if report.status == .unconfigured {
                            SettingsBanner(tone: .neutral, title: "No project dependency manifest", message: "Add \(report.manifest) to prepare project libraries automatically.")
                        }

                        Divider()
                        Text("Shared tools (\(report.tools.count))").font(.subheadline.weight(.medium))
                        if report.tools.isEmpty {
                            Text("Tool inventory not reported.").font(.caption).foregroundStyle(.secondary)
                        } else {
                            LazyVGrid(columns: [GridItem(.adaptive(minimum: 200), spacing: 8)], spacing: 6) {
                                ForEach(report.tools, id: \.name) { tool in
                                    HStack(spacing: 6) {
                                        Text(tool.name).font(.caption.monospaced().weight(.medium))
                                        if let ver = tool.version {
                                            Text(ver).font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                                        }
                                        Spacer()
                                        SettingsBadge(label: tool.available ? "OK" : "Missing", tone: tool.available ? .done : .blocked)
                                    }
                                    .padding(6)
                                    .background(Color(nsColor: .windowBackgroundColor), in: RoundedRectangle(cornerRadius: 6))
                                }
                            }
                        }

                        if !report.caches.isEmpty {
                            Divider()
                            Text("Dependency caches").font(.subheadline.weight(.medium))
                            ForEach(report.caches, id: \.name) { cache in
                                HStack(alignment: .top) {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(cache.name).font(.callout.weight(.medium))
                                        Text(cache.path).font(.caption2.monospaced()).foregroundStyle(.secondary)
                                    }
                                    Spacer()
                                    SettingsBadge(
                                        label: !cache.exists ? "Not created" : (cache.writable ? "Writable" : "Read-only"),
                                        tone: cache.exists && !cache.writable ? .human : .neutral
                                    )
                                }
                            }
                        }

                        if !report.packages.isEmpty {
                            Divider()
                            Text("Project dependencies (\(report.packages.count >= 200 ? "First 200" : "\(report.packages.count)"))")
                                .font(.subheadline.weight(.medium))
                            ForEach(Array(report.packages.prefix(40).enumerated()), id: \.offset) { _, pkg in
                                HStack {
                                    Text(pkg.name).font(.caption.monospaced())
                                    Spacer()
                                    Text("\(pkg.version) · \(pkg.ecosystem) · \(pkg.project)")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                        }
                    } else {
                        Text(navigation.runnerRunId != nil
                             ? "No environment recorded for this run."
                             : "No environment snapshots yet. Start a ticket run to report tools and dependencies here.")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    }
                }
            }

            // MARK: Test environments
            SettingsCard("Test environments", subtitle: "Services started alongside turns and Nix tools learned per repository.") {
                if let envs = testEnvEntry?.data?.environments {
                    if envs.isEmpty {
                        Text("None recorded yet. A run records one when its CI declares services or an agent installs Nix packages.")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(envs, id: \.repo) { env in
                            VStack(alignment: .leading, spacing: 8) {
                                HStack {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(env.repo).font(.callout.monospaced().weight(.medium))
                                        Text(testEnvProvenance(env))
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                    }
                                    Spacer()
                                    Button(editingRecipeRepo == env.repo ? "Cancel" : "Edit JSON") {
                                        if editingRecipeRepo == env.repo {
                                            editingRecipeRepo = nil
                                        } else {
                                            let enc = JSONEncoder()
                                            enc.outputFormatting = [.prettyPrinted, .sortedKeys]
                                            recipeDraft = (try? String(data: enc.encode(env.recipe), encoding: .utf8)) ?? "{}"
                                            recipeParseError = nil
                                            editingRecipeRepo = env.repo
                                        }
                                    }
                                    Button("Forget") { forgetTestEnv(env.repo) }
                                        .foregroundStyle(.red)
                                        .disabled(busy)
                                }

                                if editingRecipeRepo == env.repo {
                                    TextEditor(text: $recipeDraft)
                                        .font(.caption.monospaced())
                                        .frame(height: 160)
                                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color(nsColor: .separatorColor)))
                                        .onChange(of: recipeDraft) { _, text in
                                            do {
                                                _ = try JSONDecoder().decode(API.TestRecipe.self, from: Data(text.utf8))
                                                recipeParseError = nil
                                            } catch {
                                                recipeParseError = error.localizedDescription
                                            }
                                        }
                                    if let recipeParseError {
                                        Text(recipeParseError).font(.caption).foregroundStyle(.red)
                                    }
                                    HStack {
                                        Spacer()
                                        Button("Save Recipe") { saveTestEnv(repo: env.repo) }
                                            .buttonStyle(.borderedProminent)
                                            .disabled(busy || recipeParseError != nil)
                                    }
                                } else {
                                    let services = env.recipe.services ?? []
                                    let packages = env.recipe.nixPackages ?? []
                                    ForEach(services, id: \.name) { svc in
                                        HStack(spacing: 8) {
                                            SettingsBadge(label: svc.name, tone: .neutral)
                                            Text(svc.image).font(.caption.monospaced()).foregroundStyle(.secondary)
                                        }
                                    }
                                    if !packages.isEmpty {
                                        FlowLayout(spacing: 6) {
                                            ForEach(packages, id: \.self) { pkg in
                                                let cleanName = VMDepsDisplay.normalizeNixAttr(pkg) ?? pkg
                                                HStack(spacing: 4) {
                                                    Text(cleanName)
                                                        .font(.caption.monospaced())
                                                    Button {
                                                        removeRepoNixPackage(env: env, package: pkg)
                                                    } label: {
                                                        Image(systemName: "xmark")
                                                            .font(.system(size: 8, weight: .bold))
                                                    }
                                                    .buttonStyle(.plain)
                                                    .foregroundStyle(.secondary)
                                                    .disabled(busy)
                                                }
                                                .padding(.horizontal, 8)
                                                .padding(.vertical, 3)
                                                .background(Color(nsColor: .controlBackgroundColor), in: Capsule())
                                                .overlay(Capsule().strokeBorder(Color(nsColor: .separatorColor)))
                                            }
                                        }
                                    }
                                    if services.isEmpty && packages.isEmpty {
                                        Text("Runs start with the base image.").font(.caption).foregroundStyle(.secondary)
                                    }
                                    HStack(spacing: 6) {
                                        TextField(
                                            "Add repo nixpkgs attr (e.g. rustc)",
                                            text: Binding(
                                                get: { repoNewPkgDrafts[env.repo] ?? "" },
                                                set: { repoNewPkgDrafts[env.repo] = $0 }
                                            )
                                        )
                                        .textFieldStyle(.roundedBorder)
                                        .font(.caption.monospaced())
                                        .frame(maxWidth: 260)
                                        .onSubmit { addRepoNixPackage(env: env) }
                                        Button("+ Add") { addRepoNixPackage(env: env) }
                                            .controlSize(.small)
                                            .disabled(busy || (repoNewPkgDrafts[env.repo] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                                    }
                                }
                            }
                            .padding(.vertical, 4)
                            Divider()
                        }
                    }
                } else if testEnvEntry?.isFetching == true {
                    ProgressView().controlSize(.small)
                }
            }
        }
        .task(id: navigation.runnerRunId) {
            store?.load(API.getRunnerStatus())
            store?.load(API.getVMDepsConfig())
            store?.load(API.getRunnerStorage())
            store?.load(API.listChatModels())
            store?.load(envRequest)
            store?.load(API.listTestEnvironments())
            await loadRunnerMeshNodes()
        }
    }

    @ViewBuilder
    private func sharedNixCacheCard(vmDeps: API.VMDepsWorkspaceConfig) -> some View {
        let stats = vmDeps.cacheStats
        let totalBytes = max(stats.totalBytes, stats.buckets.reduce(0) { $0 + $1.bytes })

        SettingsCard(
            "Shared Nix Cache & Flake Pinning",
            subtitle: "Strictly downward host pull-through cache shared across every microVM, auto-pinned from Hydra (channels.nixos.org) with 30-day / 8 GB LRU eviction."
        ) {
            HStack(alignment: .center, spacing: 10) {
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(vmDeps.nixpkgsChannel)
                            .font(.callout.weight(.semibold))
                        Text(vmDeps.shortRev)
                            .font(.caption.monospaced().weight(.medium))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(Color(nsColor: .controlBackgroundColor), in: Capsule())
                        SettingsBadge(
                            label: vmDeps.autoUpdate
                                ? "Auto · \(VMDepsDisplay.cadenceLabel(days: vmDeps.refreshIntervalDays))"
                                : "Manual pin",
                            tone: vmDeps.autoUpdate ? .done : .neutral
                        )
                        SettingsBadge(label: "\(stats.nixClosures) closures", tone: .done)
                    }
                    Text(vmDeps.flakeRef)
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                    Text(VMDepsDisplay.pinStatusSummary(
                        autoUpdate: vmDeps.autoUpdate,
                        refreshIntervalDays: vmDeps.refreshIntervalDays,
                        pinnedAt: vmDeps.pinnedAt
                    ))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                }
                Spacer()
                Button("Check now") {
                    checkNixPinNow()
                }
                .disabled(busy)

                if let prevShort = vmDeps.previousShortRev, !prevShort.isEmpty {
                    Button("Roll back (\(prevShort))") {
                        rollbackNixPin()
                    }
                    .disabled(busy)
                }

                Menu("Prune") {
                    Button("Prune idle VM disks") { pruneStorage(target: "idle_vm_disks") }
                    Divider()
                    Button("Prune Nix store cache") { pruneCache(kind: "nix") }
                    Button("Prune Cargo crates cache") { pruneCache(kind: "crates") }
                    Button("Prune Rust build cache") { pruneCache(kind: "build") }
                    Button("Prune Git mirror cache") { pruneCache(kind: "git") }
                    Button("Prune OCI image cache") { pruneCache(kind: "oci") }
                    Button("Prune Go & npm caches") { pruneCache(kind: "gomod") }
                    Divider()
                    Button("Prune all caches", role: .destructive) { pruneCache(kind: "all") }
                }
                .menuStyle(.borderedButton)
                .fixedSize()
                .disabled(busy)
            }

            Divider()

            HStack(alignment: .center, spacing: 12) {
                Toggle("Auto-update from Hydra", isOn: Binding(
                    get: { vmDeps.autoUpdate },
                    set: { next in setNixAutoUpdate(next) }
                ))
                .toggleStyle(.switch)
                .controlSize(.small)
                .disabled(busy)

                if vmDeps.autoUpdate {
                    let standardCadences = [7, 14, 30]
                    Picker("Cadence", selection: Binding(
                        get: { vmDeps.refreshIntervalDays },
                        set: { days in setNixRefreshIntervalDays(days) }
                    )) {
                        Text("Weekly (7d)").tag(7)
                        Text("Bi-weekly (14d)").tag(14)
                        Text("Monthly (30d)").tag(30)
                        if !standardCadences.contains(vmDeps.refreshIntervalDays) {
                            Text(VMDepsDisplay.cadenceLabel(days: vmDeps.refreshIntervalDays))
                                .tag(vmDeps.refreshIntervalDays)
                        }
                    }
                    .pickerStyle(.menu)
                    .labelsHidden()
                    .frame(width: 140)
                    .disabled(busy)
                }

                Spacer()

                Button(editingPin ? "Close" : "Manual override\u{2026}") {
                    if editingPin {
                        editingPin = false
                    } else {
                        pinChannelDraft = vmDeps.nixpkgsChannel
                        pinRevDraft = vmDeps.nixpkgsRev
                        editingPin = true
                    }
                }
                .buttonStyle(.link)
                .font(.caption)
                .disabled(busy)
            }

            if editingPin {
                Divider()
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 8) {
                        TextField("Channel (e.g. nixos-unstable)", text: $pinChannelDraft)
                            .textFieldStyle(.roundedBorder)
                            .font(.caption.monospaced())
                            .frame(width: 180)
                        TextField("40-character nixpkgs commit SHA", text: $pinRevDraft)
                            .textFieldStyle(.roundedBorder)
                            .font(.caption.monospaced())
                        Button("Save Manual Pin") { saveNixPin() }
                            .buttonStyle(.borderedProminent)
                            .disabled(busy || pinRevDraft.trimmingCharacters(in: .whitespacesAndNewlines).count < 7)
                    }
                    Text("Saving a manual commit SHA pauses automatic Hydra updates and rewrites /etc/nix/registry.json on subsequent microVM turns and installs.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            Divider()

            // Segmented storage breakdown bar
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Text("Host cache breakdown")
                        .font(.subheadline.weight(.medium))
                    Spacer()
                    Text("\(VMDepsDisplay.formatBytes(totalBytes)) total · \(VMDepsDisplay.overallHitRate(buckets: stats.buckets)) overall hit rate")
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                }

                GeometryReader { geo in
                    let barWidth = max(geo.size.width, 1)
                    HStack(spacing: 2) {
                        if totalBytes > 0 {
                            ForEach(stats.buckets, id: \.kind) { bucket in
                                if bucket.bytes > 0 {
                                    let frac = max(Double(bucket.bytes) / Double(totalBytes), 0.04)
                                    RoundedRectangle(cornerRadius: 3)
                                        .fill(bucketColor(bucket.kind))
                                        .frame(width: max(barWidth * frac - 2, 6))
                                }
                            }
                        } else {
                            RoundedRectangle(cornerRadius: 3)
                                .fill(Color(nsColor: .separatorColor).opacity(0.35))
                        }
                    }
                }
                .frame(height: 10)

                LazyVGrid(columns: [GridItem(.adaptive(minimum: 155), spacing: 8)], spacing: 6) {
                    ForEach(stats.buckets, id: \.kind) { bucket in
                        HStack(spacing: 6) {
                            Circle()
                                .fill(bucketColor(bucket.kind))
                                .frame(width: 8, height: 8)
                            VStack(alignment: .leading, spacing: 1) {
                                Text(VMDepsDisplay.bucketLabel(bucket.kind))
                                    .font(.caption.weight(.medium))
                                Text("\(VMDepsDisplay.formatBytes(bucket.bytes)) · \(VMDepsDisplay.formatHitRate(hits: bucket.hits, misses: bucket.misses))")
                                    .font(.caption2.monospaced())
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                        }
                        .padding(6)
                        .background(Color(nsColor: .windowBackgroundColor), in: RoundedRectangle(cornerRadius: 6))
                    }
                }
            }

            if !vmDeps.recentJobs.isEmpty {
                Divider()
                VStack(alignment: .leading, spacing: 4) {
                    Text("Recent cache jobs")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(.secondary)
                    ForEach(vmDeps.recentJobs.prefix(4), id: \.id) { job in
                        HStack(spacing: 8) {
                            Text(VMDepsDisplay.jobDisplayTitle(op: job.op, target: job.target))
                                .font(.caption.monospaced())
                            Spacer()
                            if !job.error.isEmpty {
                                Text(job.error).font(.caption2).foregroundStyle(.red).lineLimit(1)
                            }
                            SettingsBadge(
                                label: job.status,
                                tone: job.status == "completed" ? .done : (job.status == "failed" ? .blocked : .neutral)
                            )
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func workspaceToolboxCard(vmDeps: API.VMDepsWorkspaceConfig) -> some View {
        SettingsCard(
            "Workspace Approved Toolbox",
            subtitle: "Pinned nixpkgs packages available zero-prompt across all coding personas and pre-warmed into the shared host Nix cache."
        ) {
            HStack(spacing: 8) {
                TextField("Add nixpkgs attr (e.g. rustc, cargo, ffmpeg, jq)", text: $newToolboxPkg)
                    .textFieldStyle(.roundedBorder)
                    .font(.caption.monospaced())
                    .onSubmit { addToolboxPackage() }
                Button("Add & Pre-warm") { addToolboxPackage() }
                    .buttonStyle(.borderedProminent)
                    .disabled(busy || newToolboxPkg.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }

            if vmDeps.approvedToolbox.isEmpty {
                Text("No workspace-wide packages yet. Clicking “Always allow” on an in-chat Nix approval card also adds packages here.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } else {
                FlowLayout(spacing: 6) {
                    ForEach(vmDeps.approvedToolbox, id: \.self) { pkg in
                        HStack(spacing: 5) {
                            Image(systemName: "checkmark.seal.fill")
                                .font(.system(size: 10))
                                .foregroundStyle(.green)
                            Text(pkg)
                                .font(.caption.monospaced().weight(.medium))
                            Button {
                                removeToolboxPackage(pkg)
                            } label: {
                                Image(systemName: "xmark")
                                    .font(.system(size: 9, weight: .bold))
                            }
                            .buttonStyle(.plain)
                            .foregroundStyle(.secondary)
                            .disabled(busy)
                        }
                        .padding(.horizontal, 9)
                        .padding(.vertical, 4)
                        .background(Color(nsColor: .controlBackgroundColor), in: Capsule())
                        .overlay(Capsule().strokeBorder(Color(nsColor: .separatorColor)))
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func runnerStorageCard(storage: API.RunnerStorageResponse) -> some View {
        SettingsCard(
            "Runner Disk Storage",
            subtitle: "Actual APFS physical allocation (st_blocks) vs apparent sparse size across runs, macOS sandbox, caches, and VM images."
        ) {
            HStack(alignment: .center, spacing: 10) {
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text("\(VMDepsDisplay.formatBytes(storage.totalPhysicalBytes)) physical")
                            .font(.callout.weight(.semibold))
                        Text("(\(VMDepsDisplay.formatBytes(storage.totalApparentBytes)) apparent)")
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                        if storage.runsBudgetBytes > 0 {
                            SettingsBadge(
                                label: storage.runsOverBudget
                                    ? "Over \(VMDepsDisplay.formatBytes(storage.runsBudgetBytes)) runs cap"
                                    : "Cap \(VMDepsDisplay.formatBytes(storage.runsBudgetBytes))",
                                tone: storage.runsOverBudget ? .blocked : .done
                            )
                        }
                    }
                }
                Spacer()
                Button("Prune idle VM disks") {
                    pruneStorage(target: "idle_vm_disks")
                }
                .disabled(busy)
            }

            if !storage.categories.isEmpty {
                Divider()
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 180), spacing: 8)], spacing: 6) {
                    ForEach(storage.categories, id: \.category) { cat in
                        VStack(alignment: .leading, spacing: 2) {
                            HStack {
                                Text(storageCategoryLabel(cat.category))
                                    .font(.caption.weight(.medium))
                                Spacer()
                                Text(VMDepsDisplay.formatBytes(cat.physicalBytes))
                                    .font(.caption.monospaced().weight(.medium))
                            }
                            Text("\(VMDepsDisplay.formatBytes(cat.apparentBytes)) apparent · \(cat.itemCount) items")
                                .font(.caption2.monospaced())
                                .foregroundStyle(.secondary)
                        }
                        .padding(6)
                        .background(Color(nsColor: .windowBackgroundColor), in: RoundedRectangle(cornerRadius: 6))
                    }
                }
            }
        }
    }

    private func storageCategoryLabel(_ category: String) -> String {
        switch category {
        case "runs": return "Runs (runs/)"
        case "mac_sandbox": return "macOS Sandbox"
        case "cache_pull_through": return "Pull-Through Caches"
        case "cache_build": return "Rust Build Cache"
        case "cache_git": return "Git Mirrors"
        case "vm_images": return "VM Images & Spares"
        default: return category
        }
    }

    private func bucketColor(_ kind: String) -> Color {
        switch kind {
        case "nix": return .blue
        case "oci": return .purple
        case "gomod": return .teal
        case "npm": return .orange
        case "crates": return .red
        case "build": return .indigo
        case "git": return .green
        default: return .secondary
        }
    }

    @ViewBuilder
    private func subagentTierRulesCard(status: API.RunnerStatus, groups: [API.ChatHarnessModels]?) -> some View {
        let enabled = status.subagentTierRouting ?? true
        let currentRules = status.subagentTierModels ?? [:]

        SettingsCard(
            "Subagent model tiers",
            subtitle: "Route subagents across reasoning effort or per-harness Deep / Standard / Fast model ladders."
        ) {
            Toggle(isOn: Binding(
                get: { enabled },
                set: { next in updateRunnerSettings(API.RunnerSettings(subagentTierRouting: next), message: "Updated subagent tier routing.") }
            )) {
                Text("Automatic subagent tier routing")
                Text(
                    enabled
                        ? "Personas pick fast, standard, or deep per subagent. By default each subagent scales reasoning effort on the parent’s model; configure optional per-harness ladders below to step across models, capped at the parent’s tier."
                        : "Subagent tier routing is off: helpers inherit the parent’s model and effort unchanged, and explorers use their default fast model. Chat’s Auto model picker is unaffected."
                )
            }
            .disabled(busy)

            if enabled {
                Divider()
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(SubagentTierRulesLogic.harnesses) { harness in
                        let entry = currentRules[harness.id]
                        let hasCustom = SubagentTierRulesLogic.hasCustomRules(entry)
                        let group = groups?.first(where: { $0.harness.rawValue == harness.id })
                        let rawModels = group?.models ?? []
                        let options = SubagentTierRulesLogic.selectableModels(rawModels)
                        let anyStale = SubagentTierRulesLogic.TierKey.allCases.contains {
                            SubagentTierRulesLogic.isStaleModel(SubagentTierRulesLogic.model(for: $0, in: entry), catalog: rawModels)
                        }

                        VStack(alignment: .leading, spacing: 8) {
                            HStack(spacing: 8) {
                                Text(harness.label).font(.callout.weight(.medium))
                                SettingsBadge(label: hasCustom ? "Custom ladder" : "Effort only", tone: hasCustom ? .done : .neutral)
                                Spacer()
                                if hasCustom {
                                    Button("Reset") {
                                        let next = SubagentTierRulesLogic.clearingHarness(in: currentRules, harness: harness.id)
                                        updateRunnerSettings(API.RunnerSettings(subagentTierModels: next), message: "Reset \(harness.label) subagent tiers.")
                                    }
                                    .buttonStyle(.borderless)
                                    .font(.caption)
                                    .disabled(busy)
                                }
                            }

                            HStack(spacing: 10) {
                                ForEach(SubagentTierRulesLogic.TierKey.allCases) { tier in
                                    let val = SubagentTierRulesLogic.model(for: tier, in: entry)
                                    let stale = SubagentTierRulesLogic.isStaleModel(val, catalog: rawModels)
                                    VStack(alignment: .leading, spacing: 4) {
                                        Text(tier.label)
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                        Picker(tier.label, selection: Binding(
                                            get: { val },
                                            set: { newVal in
                                                let next = SubagentTierRulesLogic.settingModel(
                                                    in: currentRules,
                                                    harness: harness.id,
                                                    tier: tier,
                                                    modelId: newVal
                                                )
                                                updateRunnerSettings(
                                                    API.RunnerSettings(subagentTierModels: next),
                                                    message: "Updated \(harness.label) \(tier.label.lowercased()) tier model."
                                                )
                                            }
                                        )) {
                                            Text("Parent model (effort only)").tag("")
                                            ForEach(options, id: \.id) { m in
                                                Text(m.label.isEmpty ? m.id : m.label).tag(m.id)
                                            }
                                            if stale {
                                                Text("\(val) (not in catalog)").tag(val)
                                            } else if group == nil && !val.isEmpty {
                                                Text(val).tag(val)
                                            }
                                        }
                                        .labelsHidden()
                                        .disabled(busy)
                                    }
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                }
                            }

                            if anyStale {
                                Text("Retired or unlisted models fall back safely to the parent model with scaled effort until updated.")
                                    .font(.caption)
                                    .foregroundStyle(.orange)
                            }
                            if group == nil || (group?.available == false && rawModels.isEmpty) {
                                Text(
                                    group?.checking == true
                                        ? "Checking available models…"
                                        : "Connect this harness in Secrets & Credentials to pick from its live model list."
                                )
                                .font(.caption)
                                .foregroundStyle(.secondary)
                            }
                        }
                        .padding(10)
                        .background(Color(nsColor: .windowBackgroundColor).opacity(0.6), in: RoundedRectangle(cornerRadius: 8))
                    }
                }
            }
        }
    }

    private func statBox(label: String, value: String, sub: String) -> some View {
        SettingsCard {
            Text(label).font(.caption).foregroundStyle(.secondary)
            Text(value).font(.title3.weight(.semibold))
            Text(sub).font(.caption2).foregroundStyle(.tertiary)
        }
    }

    private func reportStatusLabel(_ s: API.EnvironmentReport.Status) -> String {
        switch s {
        case .ready: return "Ready"
        case .failed: return "Setup failed"
        default: return "No manifest"
        }
    }

    private func reportStatusTone(_ s: API.EnvironmentReport.Status) -> SettingsBadgeTone {
        switch s {
        case .ready: return .done
        case .failed: return .blocked
        default: return .neutral
        }
    }

    private func testEnvProvenance(_ env: API.TestEnvironment) -> String {
        var base: String
        if let edited = env.editedAt { base = "Edited \(SettingsDateFormatter.absolute(edited))" }
        else if env.learnedFromRunId != nil { base = "Updated \(SettingsDateFormatter.absolute(env.updatedAt))" }
        else { base = "Inferred \(SettingsDateFormatter.absolute(env.createdAt))" }
        if !env.inferredFrom.isEmpty { base += " · read from \(env.inferredFrom.joined(separator: ", "))" }
        return base
    }

    private func updateHostFolderWorkspaces(_ enabled: Bool) {
        updateRunnerSettings(API.RunnerSettings(hostFolderWorkspaces: enabled), message: "Updated runner workspace setting.")
    }

    private func updateRunnerSettings(_ patch: API.RunnerSettings, message: String) {
        guard let store else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let updated = try await store.mutate(API.updateRunnerSettings(body: patch))
                store.setData(updated, for: API.getRunnerStatus())
                statusMessage = message
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func saveTestEnv(repo: String) {
        guard let store, let recipe = try? JSONDecoder().decode(API.TestRecipe.self, from: Data(recipeDraft.utf8)) else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.putTestEnvironment(body: API.TestEnvironmentInput(recipe: recipe, repo: repo)))
                editingRecipeRepo = nil
                await store.refetch(API.listTestEnvironments())
                statusMessage = "Saved test environment for \(repo)."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func forgetTestEnv(_ repo: String) {
        guard SettingsFilePanels.confirm(
            title: "Forget the test environment for \(repo)?",
            message: "The next run infers services and tools again.",
            confirmLabel: "Forget"
        ) else { return }
        guard let store else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.deleteTestEnvironment(repo: repo))
                await store.refetch(API.listTestEnvironments())
                statusMessage = "Forgot test environment for \(repo)."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func saveNixPin() {
        guard let store else { return }
        let ch = pinChannelDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        let rev = pinRevDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let updated = try await store.mutate(API.updateVMDepsConfig(
                    body: API.VMDepsWorkspaceConfigPatch(
                        nixpkgsChannel: ch.isEmpty ? nil : ch,
                        nixpkgsRev: rev
                    )
                ))
                store.setData(updated, for: API.getVMDepsConfig())
                editingPin = false
                statusMessage = "Pinned nixpkgs manually to \(updated.shortRev) (auto-update paused)."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func checkNixPinNow() {
        guard let store else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let res = try await store.mutate(API.refreshVMDepsPin())
                store.setData(res.config, for: API.getVMDepsConfig())
                if res.updated {
                    statusMessage = "Updated nixpkgs (\(res.config.nixpkgsChannel)) to \(res.config.shortRev)."
                } else {
                    statusMessage = "Already on the latest \(res.config.nixpkgsChannel) revision (\(res.config.shortRev))."
                }
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func rollbackNixPin() {
        guard let store else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let updated = try await store.mutate(API.rollbackVMDepsPin())
                store.setData(updated, for: API.getVMDepsConfig())
                statusMessage = "Rolled back nixpkgs to \(updated.shortRev) and paused auto-update."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func setNixAutoUpdate(_ enabled: Bool) {
        guard let store else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let updated = try await store.mutate(API.updateVMDepsConfig(
                    body: API.VMDepsWorkspaceConfigPatch(autoUpdate: enabled)
                ))
                store.setData(updated, for: API.getVMDepsConfig())
                statusMessage = enabled
                    ? "Enabled \(VMDepsDisplay.cadenceLabel(days: updated.refreshIntervalDays).lowercased()) Hydra auto-updates for \(updated.nixpkgsChannel)."
                    : "Paused automatic Hydra updates (keeping \(updated.shortRev))."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func setNixRefreshIntervalDays(_ days: Int) {
        guard let store else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let updated = try await store.mutate(API.updateVMDepsConfig(
                    body: API.VMDepsWorkspaceConfigPatch(refreshIntervalDays: days)
                ))
                store.setData(updated, for: API.getVMDepsConfig())
                statusMessage = "Set Hydra nixpkgs check cadence to \(VMDepsDisplay.cadenceLabel(days: updated.refreshIntervalDays).lowercased())."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func addToolboxPackage() {
        guard let store else { return }
        guard let clean = VMDepsDisplay.normalizeNixAttr(newToolboxPkg) else {
            errorMessage = "Invalid nixpkgs attribute name."
            return
        }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let updated = try await store.mutate(API.addVMDepsToolboxPackage(
                    body: API.VMDepsToolboxAddRequest(package: clean, prewarm: true)
                ))
                store.setData(updated, for: API.getVMDepsConfig())
                newToolboxPkg = ""
                statusMessage = "Added \(clean) to workspace toolbox and queued cache pre-warm."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func removeToolboxPackage(_ pkg: String) {
        guard let store else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let updated = try await store.mutate(API.removeVMDepsToolboxPackage(pkg: pkg))
                store.setData(updated, for: API.getVMDepsConfig())
                statusMessage = "Removed \(pkg) from workspace toolbox."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func pruneCache(kind: String) {
        guard let store else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.pruneVMDepsCache(body: API.VMDepsCachePruneRequest(kind: kind)))
                await store.refetch(API.getVMDepsConfig())
                await store.refetch(API.getRunnerStorage())
                statusMessage = "Queued host cache prune (\(kind))."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func pruneStorage(target: String) {
        guard let store else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.pruneRunnerStorage(body: API.RunnerStoragePruneRequest(target: target)))
                await store.refetch(API.getRunnerStorage())
                await store.refetch(API.getVMDepsConfig())
                statusMessage = "Queued runner storage prune (\(target))."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func addRepoNixPackage(env: API.TestEnvironment) {
        guard let store else { return }
        let raw = repoNewPkgDrafts[env.repo] ?? ""
        guard let clean = VMDepsDisplay.normalizeNixAttr(raw) else {
            errorMessage = "Invalid nixpkgs attribute name."
            return
        }
        var next = env.recipe
        var pkgs = next.nixPackages ?? []
        let installable = "nixpkgs#\(clean)"
        if !pkgs.contains(installable) && !pkgs.contains(clean) {
            pkgs.append(installable)
        }
        next.nixPackages = pkgs
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.putTestEnvironment(body: API.TestEnvironmentInput(recipe: next, repo: env.repo)))
                repoNewPkgDrafts[env.repo] = ""
                await store.refetch(API.listTestEnvironments())
                statusMessage = "Added \(clean) to \(env.repo) recipe."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func removeRepoNixPackage(env: API.TestEnvironment, package: String) {
        guard let store else { return }
        var next = env.recipe
        next.nixPackages = (next.nixPackages ?? []).filter { $0 != package }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.putTestEnvironment(body: API.TestEnvironmentInput(recipe: next, repo: env.repo)))
                await store.refetch(API.listTestEnvironments())
                statusMessage = "Removed \(package) from \(env.repo) recipe."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    // MARK: - Compute Runner Mesh Card & Operations

    @ViewBuilder
    private func computeRunnerMeshCard() -> some View {
        SettingsCard(
            "Compute Runner Mesh",
            subtitle: "Enrolled remote and contributed local compute nodes connected over outbound WebSockets and Tailscale."
        ) {
            Button(showingMintEnrollment ? "Close Enrollment" : "Mint Enrollment Code…") {
                showingMintEnrollment.toggle()
                copiedEnrollmentField = nil
            }
            .disabled(busy)
        } content: {
            if showingMintEnrollment {
                VStack(alignment: .leading, spacing: 10) {
                    HStack(spacing: 8) {
                        TextField("Optional node label (e.g. Studio Mac, Linux Build Box)", text: $enrollmentLabelDraft)
                            .textFieldStyle(.roundedBorder)
                            .font(.callout)
                            .onSubmit { mintRunnerEnrollmentCode() }
                        Button("Generate vre_ Code") {
                            mintRunnerEnrollmentCode()
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(busy)
                    }
                    Text("Single-use vre_ enrollment codes expire in 15 minutes and exchange for a revocable vrn_ node credential.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                .padding(10)
                .background(Color(nsColor: .windowBackgroundColor).opacity(0.65), in: RoundedRectangle(cornerRadius: 8))
            }

            if let minted = mintedEnrollment {
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 8) {
                        Label("One-time Enrollment Code", systemImage: "key.horizontal.fill")
                            .font(.callout.weight(.semibold))
                        if let exp = minted.expiresAt, !exp.isEmpty {
                            Text("Expires \(SettingsDateFormatter.relative(exp))")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button(copiedEnrollmentField == "token" ? "Copied Code" : "Copy Code") {
                            SettingsFilePanels.copyToPasteboard(minted.token)
                            copiedEnrollmentField = "token"
                        }
                        .controlSize(.small)
                        Button("Dismiss") {
                            mintedEnrollment = nil
                            copiedEnrollmentField = nil
                        }
                        .controlSize(.small)
                    }

                    Text(minted.token)
                        .font(.caption.monospaced().weight(.semibold))
                        .padding(.horizontal, 8)
                        .padding(.vertical, 5)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color(nsColor: .windowBackgroundColor), in: RoundedRectangle(cornerRadius: 6))
                        .textSelection(.enabled)

                    HStack(alignment: .center, spacing: 8) {
                        Text(minted.enrollCommand)
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 6)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Color(nsColor: .windowBackgroundColor), in: RoundedRectangle(cornerRadius: 6))
                            .textSelection(.enabled)

                        Button(copiedEnrollmentField == "cmd" ? "Copied" : "Copy Command") {
                            SettingsFilePanels.copyToPasteboard(minted.enrollCommand)
                            copiedEnrollmentField = "cmd"
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.small)
                    }
                }
                .padding(12)
                .background(Color.accentColor.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.accentColor.opacity(0.3)))
            }

            if let meshError {
                Text(meshError)
                    .font(.caption)
                    .foregroundStyle(.red)
            }

            if meshLoading && meshNodes.isEmpty {
                ProgressView("Loading enrolled compute nodes…")
                    .controlSize(.small)
            } else if meshNodes.isEmpty {
                Text("No enrolled compute runner nodes yet. Mint a one-time vre_ enrollment code to attach a remote Linux/macOS runner or contribute a laptop runner.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                ForEach(meshNodes) { node in
                    runnerMeshNodeRow(node)
                    if node.id != meshNodes.last?.id {
                        Divider()
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func runnerMeshNodeRow(_ node: RunnerMeshNodeItem) -> some View {
        let live = node.isLiveConnected
        let powerLabel = node.powerBadgeLabel
        let powerTone = node.powerBadgeTone

        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .top, spacing: 10) {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        Text(node.displayName)
                            .font(.callout.weight(.semibold))
                        if node.displayName != node.id {
                            Text(node.id)
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                        }
                        SettingsBadge(
                            label: live ? "Connected" : "Offline",
                            tone: live ? .done : .neutral
                        )
                        SettingsBadge(
                            label: node.adminStateLabel,
                            tone: node.adminStateTone
                        )
                        SettingsBadge(
                            label: node.osArchLabel,
                            tone: .neutral
                        )
                        SettingsBadge(
                            label: powerLabel,
                            tone: powerTone
                        )
                    }

                    HStack(spacing: 10) {
                        if !node.hostname.isEmpty {
                            Text(node.hostname)
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                        }
                        if !node.backends.isEmpty {
                            Text("Backends: \(node.backends.joined(separator: ", "))")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        if !node.version.isEmpty {
                            Text("v\(node.version)")
                                .font(.caption)
                                .foregroundStyle(.tertiary)
                        }
                        if let hb = node.lastHeartbeatAt, !hb.isEmpty {
                            Text("Heartbeat \(SettingsDateFormatter.relative(hb))")
                                .font(.caption2)
                                .foregroundStyle(.tertiary)
                        }
                    }

                    if !node.tailscaleAddrs.isEmpty {
                        HStack(spacing: 6) {
                            Image(systemName: "point.3.connected.trianglepath.dotted")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                            Text("Tailscale: \(node.tailscaleAddrs.joined(separator: ", "))")
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                                .textSelection(.enabled)
                        }
                    }
                }

                Spacer()

                VStack(alignment: .trailing, spacing: 4) {
                    Text("\(node.activeSlots) / \(node.slotLimit) slots")
                        .font(.callout.monospaced().weight(.medium))
                    Toggle(
                        "AC-Only",
                        isOn: Binding(
                            get: { node.acOnly },
                            set: { next in patchRunnerMeshNode(id: node.id, state: nil, acOnly: next) }
                        )
                    )
                    .toggleStyle(.switch)
                    .controlSize(.mini)
                    .font(.caption)
                    .disabled(busy)
                }
            }

            HStack(spacing: 8) {
                if node.state == "active" {
                    Button("Cordon") {
                        patchRunnerMeshNode(id: node.id, state: "cordoned", acOnly: nil)
                    }
                    .controlSize(.small)
                    .disabled(busy)
                } else {
                    Button("Resume") {
                        patchRunnerMeshNode(id: node.id, state: "active", acOnly: nil)
                    }
                    .controlSize(.small)
                    .disabled(busy)
                }

                if node.state != "draining" {
                    Button("Drain") {
                        patchRunnerMeshNode(id: node.id, state: "draining", acOnly: nil)
                    }
                    .controlSize(.small)
                    .disabled(busy)
                }

                Spacer()

                Button("Revoke", role: .destructive) {
                    revokeRunnerMeshNode(node)
                }
                .controlSize(.small)
                .disabled(busy)
            }
        }
        .padding(.vertical, 4)
    }

    private func loadRunnerMeshNodes() async {
        guard let client = aux.client() else { return }
        meshLoading = true
        defer { meshLoading = false }
        do {
            let data = try await client.request("GET", "/api/v1/runner-nodes", timeout: 15)
            let decoded = try JSONDecoder().decode(RunnerMeshListEnvelope.self, from: data)
            meshNodes = decoded.nodes
            meshError = nil
        } catch APIError.http(let status, _) where status == 404 {
            meshNodes = []
            meshError = nil
        } catch {
            meshError = settingsErrorText(error)
        }
    }

    private func mintRunnerEnrollmentCode() {
        guard let client = aux.client() else {
            errorMessage = "Vesper server is not connected."
            return
        }
        let cleanLabel = enrollmentLabelDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let reqBody = MintEnrollmentCodeRequest(label: cleanLabel)
                let bodyData = try JSONEncoder().encode(reqBody)
                let raw = try await client.request(
                    "POST",
                    "/api/v1/runner-nodes/enrollment-tokens",
                    body: bodyData,
                    timeout: 15
                )
                let parsed = try JSONDecoder().decode(MintedEnrollmentResponseEnvelope.self, from: raw)
                let serverURL = client.baseURL.absoluteString.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
                let cmd = parsed.enrollCommand
                    ?? "vesper runner enroll --server \(serverURL) --token \(parsed.token)"
                mintedEnrollment = MintedEnrollmentCodeInfo(
                    token: parsed.token,
                    expiresAt: parsed.expiresAt,
                    enrollCommand: cmd
                )
                enrollmentLabelDraft = ""
                showingMintEnrollment = false
                copiedEnrollmentField = nil
                statusMessage = "Minted one-time runner enrollment code."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func patchRunnerMeshNode(id: String, state: String?, acOnly: Bool?) {
        guard let client = aux.client() else { return }
        let escaped = id.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? id
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let patch = PatchRunnerMeshNodeRequest(state: state, acOnly: acOnly)
                let payload = try JSONEncoder().encode(patch)
                _ = try await client.request(
                    "PATCH",
                    "/api/v1/runner-nodes/\(escaped)",
                    body: payload,
                    timeout: 15
                )
                await loadRunnerMeshNodes()
                await store?.refetch(API.getRunnerStatus())
                if let state {
                    statusMessage = "Updated runner node \(id) state to \(state)."
                } else if let acOnly {
                    statusMessage = acOnly
                        ? "Enabled AC-only battery pause for \(id)."
                        : "Allowed battery execution for \(id)."
                }
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func revokeRunnerMeshNode(_ node: RunnerMeshNodeItem) {
        guard SettingsFilePanels.confirm(
            title: "Revoke compute runner “\(node.displayName)”?",
            message: "Its vrn_ bearer credential is immediately invalidated and active leases drain safely.",
            confirmLabel: "Revoke"
        ) else { return }
        guard let client = aux.client() else { return }
        let escaped = node.id.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? node.id
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await client.request(
                    "DELETE",
                    "/api/v1/runner-nodes/\(escaped)",
                    timeout: 15
                )
                await loadRunnerMeshNodes()
                await store?.refetch(API.getRunnerStatus())
                statusMessage = "Revoked runner node \(node.displayName)."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }
}

// MARK: - Compute Runner Mesh Wire DTOs

private struct MintEnrollmentCodeRequest: Encodable {
    let label: String
}

private struct PatchRunnerMeshNodeRequest: Encodable {
    let state: String?
    let acOnly: Bool?

    enum CodingKeys: String, CodingKey {
        case state
        case acOnly = "ac_only"
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        if let state {
            try container.encode(state, forKey: .state)
        }
        if let acOnly {
            try container.encode(acOnly, forKey: .acOnly)
        }
    }
}

private struct MintedEnrollmentCodeInfo {
    let token: String
    let expiresAt: String?
    let enrollCommand: String
}

private struct MintedEnrollmentResponseEnvelope: Decodable {
    let token: String
    let expiresAt: String?
    let enrollCommand: String?

    private enum CodingKeys: String, CodingKey {
        case token
        case enrollmentToken = "enrollment_token"
        case plaintextToken = "plaintext_token"
        case code
        case expiresAt = "expires_at"
        case enrollCommand = "enroll_command"
        case command
        case record
        case enrollment
    }

    private struct NestedRecord: Decodable {
        let expiresAt: String?
        enum CodingKeys: String, CodingKey {
            case expiresAt = "expires_at"
        }
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let resolvedToken = (try? c.decode(String.self, forKey: .token))
            ?? (try? c.decode(String.self, forKey: .enrollmentToken))
            ?? (try? c.decode(String.self, forKey: .plaintextToken))
            ?? (try? c.decode(String.self, forKey: .code))
            ?? ""
        guard !resolvedToken.isEmpty else {
            throw DecodingError.dataCorruptedError(
                forKey: .token,
                in: c,
                debugDescription: "Missing vre_ token in enrollment response"
            )
        }
        self.token = resolvedToken
        let nestedRecord = (try? c.decode(NestedRecord.self, forKey: .record))
            ?? (try? c.decode(NestedRecord.self, forKey: .enrollment))
        self.expiresAt = (try? c.decode(String.self, forKey: .expiresAt)) ?? nestedRecord?.expiresAt
        self.enrollCommand = (try? c.decode(String.self, forKey: .enrollCommand))
            ?? (try? c.decode(String.self, forKey: .command))
    }
}

private struct RunnerMeshListEnvelope: Decodable {
    let nodes: [RunnerMeshNodeItem]

    private enum CodingKeys: String, CodingKey {
        case nodes
        case runnerNodes = "runner_nodes"
    }

    init(from decoder: Decoder) throws {
        if let keyed = try? decoder.container(keyedBy: CodingKeys.self) {
            if let list = try? keyed.decode([RunnerMeshNodeItem].self, forKey: .nodes) {
                self.nodes = list
                return
            }
            if let list = try? keyed.decode([RunnerMeshNodeItem].self, forKey: .runnerNodes) {
                self.nodes = list
                return
            }
        }
        let single = try decoder.singleValueContainer()
        self.nodes = (try? single.decode([RunnerMeshNodeItem].self)) ?? []
    }
}

private struct RunnerMeshNodeItem: Decodable, Identifiable {
    let id: String
    let name: String
    let hostname: String
    let os: String
    let arch: String
    let backends: [String]
    let slotLimit: Int
    let activeSlots: Int
    let powerState: String
    let acOnly: Bool
    let state: String
    let tailscaleAddrs: [String]
    let version: String
    let lastHeartbeatAt: String?
    let explicitConnected: Bool?

    private enum CodingKeys: String, CodingKey {
        case id
        case nodeId = "node_id"
        case name
        case hostname
        case os
        case arch
        case backends
        case slotLimit = "slot_limit"
        case maxSlots = "max_slots"
        case activeSlots = "active_slots"
        case powerState = "power_state"
        case acOnly = "ac_only"
        case state
        case tailscaleAddrs = "tailscale_addrs"
        case tailscaleAddresses = "tailscale_addresses"
        case version
        case lastHeartbeatAt = "last_heartbeat_at"
        case connected
        case online
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let rawId = (try? c.decode(String.self, forKey: .id))
            ?? (try? c.decode(String.self, forKey: .nodeId))
            ?? UUID().uuidString
        self.id = rawId
        self.name = (try? c.decode(String.self, forKey: .name)) ?? rawId
        self.hostname = (try? c.decode(String.self, forKey: .hostname)) ?? ""
        self.os = (try? c.decode(String.self, forKey: .os)) ?? ""
        self.arch = (try? c.decode(String.self, forKey: .arch)) ?? ""
        self.backends = (try? c.decode([String].self, forKey: .backends)) ?? []
        self.slotLimit = (try? c.decode(Int.self, forKey: .slotLimit))
            ?? (try? c.decode(Int.self, forKey: .maxSlots))
            ?? 0
        self.activeSlots = (try? c.decode(Int.self, forKey: .activeSlots)) ?? 0
        self.powerState = (try? c.decode(String.self, forKey: .powerState)) ?? "unknown"
        self.acOnly = (try? c.decode(Bool.self, forKey: .acOnly)) ?? false
        self.state = (try? c.decode(String.self, forKey: .state)) ?? "active"
        self.tailscaleAddrs = (try? c.decode([String].self, forKey: .tailscaleAddrs))
            ?? (try? c.decode([String].self, forKey: .tailscaleAddresses))
            ?? []
        self.version = (try? c.decode(String.self, forKey: .version)) ?? ""
        self.lastHeartbeatAt = try? c.decode(String.self, forKey: .lastHeartbeatAt)
        self.explicitConnected = (try? c.decode(Bool.self, forKey: .connected))
            ?? (try? c.decode(Bool.self, forKey: .online))
    }

    var displayName: String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? id : trimmed
    }

    var osArchLabel: String {
        switch (os.isEmpty, arch.isEmpty) {
        case (false, false): return "\(os)/\(arch)"
        case (false, true): return os
        case (true, false): return arch
        case (true, true): return "host"
        }
    }

    var isLiveConnected: Bool {
        if let explicitConnected { return explicitConnected }
        guard let hb = SettingsDateFormatter.parse(lastHeartbeatAt) else { return false }
        return Date().timeIntervalSince(hb) <= 45
    }

    var adminStateLabel: String {
        switch state {
        case "cordoned": return "Cordoned"
        case "draining": return "Draining"
        default: return "Active"
        }
    }

    var adminStateTone: SettingsBadgeTone {
        switch state {
        case "cordoned": return .human
        case "draining": return .blocked
        default: return .done
        }
    }

    var powerBadgeLabel: String {
        switch powerState {
        case "ac":
            return acOnly ? "AC Power (AC-Only)" : "AC Power"
        case "battery":
            return acOnly ? "Battery (Paused)" : "Battery"
        default:
            return acOnly ? "Power Unknown (AC-Only)" : "Power Unknown"
        }
    }

    var powerBadgeTone: SettingsBadgeTone {
        switch powerState {
        case "ac": return .done
        case "battery": return acOnly ? .human : .neutral
        default: return .neutral
        }
    }
}

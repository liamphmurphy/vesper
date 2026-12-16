import SwiftUI
import VesperCore

struct SettingsRepositoriesPane: View {
    let aux: SettingsContext

    @State private var kind: API.RepositorySource.Kind = .repository
    @State private var sourceName = ""
    @State private var busy = false
    @State private var errorMessage: String?
    @State private var statusMessage: String?
    @State private var expandedRuleRepos: Set<String> = []

    private var store: QueryStore? { aux.store }

    var body: some View {
        let sourcesEntry = store?.entry(API.listRepositorySources())
        let presetsEntry = store?.entry(API.getRepositoryPresets())
        let policiesEntry = store?.entry(API.listRepositoryPushPolicies())
        let sources = sourcesEntry?.data ?? []
        let policies = policiesEntry?.data?.policies ?? []
        let owners = sources.filter { $0.kind == .organization }
        let repos = sources.filter { $0.kind == .repository }
        let savedOwnerNames = Set(owners.map { $0.name.lowercased() })

        SettingsScrollContainer {
            SettingsPaneHeader(
                "Repositories",
                subtitle: "GitHub owners and repositories surfaced in chat and workspace discovery. Saved lists aid discovery and never restrict access."
            )

            if let errorMessage {
                SettingsBanner(tone: .blocked, title: "Repository update failed", message: errorMessage)
            }
            if let statusMessage {
                SettingsBanner(tone: .done, title: statusMessage)
            }

            SettingsCard("Add repository source") {
                HStack(spacing: 10) {
                    Picker("Type", selection: $kind) {
                        Text("Repository (owner/name)").tag(API.RepositorySource.Kind.repository)
                        Text("GitHub owner / org").tag(API.RepositorySource.Kind.organization)
                    }
                    .frame(width: 210)

                    TextField(kind == .repository ? "e.g. octocat/hello-world" : "e.g. octocat or my-org", text: $sourceName)
                        .textFieldStyle(.roundedBorder)
                        .onSubmit { addSource(kind: kind, name: sourceName) }

                    Button("Add") {
                        addSource(kind: kind, name: sourceName)
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(busy || sourceName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }

            if let warning = presetsEntry?.data?.warning, !warning.isEmpty {
                SettingsBanner(tone: .human, title: "Partial GitHub discovery warning", message: warning)
            }

            if let ownerPresets = presetsEntry?.data?.owners, !ownerPresets.isEmpty {
                let unsaved = ownerPresets.filter { !savedOwnerNames.contains($0.login.lowercased()) }
                if !unsaved.isEmpty {
                    SettingsCard("Connected GitHub account & organizations", subtitle: "Quickly add discovered GitHub owners so their repositories appear in pickers.") {
                        ForEach(unsaved, id: \.login) { owner in
                            HStack {
                                Text(owner.login).font(.callout.monospaced())
                                SettingsBadge(label: owner.organization ? "Organization" : "Personal", tone: .neutral)
                                Spacer()
                                Button("Add") {
                                    addSource(kind: .organization, name: owner.login)
                                }
                                .disabled(busy)
                            }
                            Divider()
                        }
                    }
                }
            }

            if sourcesEntry?.hasData == true {
                SettingsCard("Saved GitHub owners (\(owners.count))") {
                    if owners.isEmpty {
                        Text("No GitHub owners saved.").font(.callout).foregroundStyle(.secondary)
                    } else {
                        ForEach(owners, id: \.name) { src in
                            HStack {
                                Text(src.name).font(.callout.monospaced())
                                Spacer()
                                Button("Remove") { removeSource(src) }
                                    .foregroundStyle(.red)
                                    .disabled(busy)
                            }
                            Divider()
                        }
                    }
                }

                SettingsCard("Saved repositories (\(repos.count))") {
                    if repos.isEmpty {
                        Text("No individual repositories saved.").font(.callout).foregroundStyle(.secondary)
                    } else {
                        ForEach(repos, id: \.name) { src in
                            HStack {
                                Text(src.name).font(.callout.monospaced())
                                Spacer()
                                Button("Remove") { removeSource(src) }
                                    .foregroundStyle(.red)
                                    .disabled(busy)
                            }
                            Divider()
                        }
                    }
                }
            } else if sourcesEntry?.isFetching == true {
                SettingsCard { ProgressView("Loading repository sources…") }
            } else {
                SettingsUnavailableCard(title: "Couldn't load repository sources", error: sourcesEntry?.error) {
                    Task { await store?.refetch(API.listRepositorySources()) }
                }
            }
            if !policies.isEmpty {
                SettingsCard(
                    "Push Policies & PR Gate Settings (\(policies.count))",
                    subtitle: "Per-repository Always allow auto-push, gate storage preference (in-repo .vesper/gates.yaml vs internal in Vesper with no repo files), and saved internal gate rules."
                ) {
                    ForEach(policies, id: \.repository) { pol in
                        HStack(alignment: .center, spacing: 10) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(pol.repository).font(.callout.monospaced()).lineLimit(1)
                                if let summary = gateOverrideSummary(pol.gateConfig, storage: pol.gateStorage) {
                                    Text(summary)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                            Picker("Gate storage", selection: Binding(
                                get: { pol.gateStorage ?? .unset },
                                set: { next in updatePushPolicy(pol, autoPush: pol.autoPush, gateStorage: next, clearGateConfig: false) }
                            )) {
                                Text("Ask first").tag(API.RepositoryGateStorage.unset)
                                Text("In repo").tag(API.RepositoryGateStorage.repo)
                                Text("Internal").tag(API.RepositoryGateStorage.`internal`)
                            }
                            .labelsHidden()
                            .pickerStyle(.menu)
                            .controlSize(.small)
                            .frame(width: 108)
                            .help("Where PR gate config lives for this repository")
                            .disabled(busy)
                            Toggle("Auto-push", isOn: Binding(
                                get: { pol.autoPush },
                                set: { next in updatePushPolicy(pol, autoPush: next, gateStorage: nil, clearGateConfig: false) }
                            ))
                            .toggleStyle(.switch)
                            .controlSize(.small)
                            .disabled(busy)
                            if let cfg = pol.gateConfig, PRGateConfigDisplay.hasInspectableRules(cfg) {
                                let open = expandedRuleRepos.contains(pol.repository)
                                Button(open ? "Hide" : "Inspect") {
                                    if open { expandedRuleRepos.remove(pol.repository) } else { expandedRuleRepos.insert(pol.repository) }
                                }
                                .buttonStyle(.borderless)
                            }
                            if pol.gateConfig != nil {
                                Button("Clear rules") {
                                    updatePushPolicy(pol, autoPush: pol.autoPush, gateStorage: nil, clearGateConfig: true)
                                }
                                .buttonStyle(.borderless)
                                .foregroundStyle(.red)
                                .disabled(busy)
                            }
                        }
                        if let cfg = pol.gateConfig, expandedRuleRepos.contains(pol.repository) {
                            PRGateRepoConfigRulesView(config: cfg)
                        }
                        Divider()
                    }
                }
            }
        }
        .task {
            store?.load(API.listRepositorySources())
            store?.load(API.getRepositoryPresets())
            store?.load(API.listRepositoryPushPolicies())
        }
    }

    private func gateOverrideSummary(_ cfg: API.RepositoryGateConfig?, storage: API.RepositoryGateStorage?) -> String? {
        guard let cfg else { return nil }
        var parts: [String] = []
        if let n = cfg.commands?.build?.count, n > 0 { parts.append("\(n) build") }
        if let n = cfg.commands?.lint?.count, n > 0 { parts.append("\(n) lint") }
        if let n = cfg.commands?.tests?.count, n > 0 { parts.append("\(n) test") }
        if let n = cfg.commands?.codegen?.count, n > 0 { parts.append("\(n) codegen") }
        if let n = cfg.forbiddenPatterns?.count, n > 0 { parts.append("\(n) pattern rule\(n == 1 ? "" : "s")") }
        guard !parts.isEmpty else { return nil }
        let prefix = storage == .`internal` ? "Internal gates: " : "Overrides: "
        return prefix + parts.joined(separator: " · ")
    }

    private func updatePushPolicy(_ policy: API.RepositoryPushPolicy, autoPush: Bool, gateStorage: API.RepositoryGateStorage?, clearGateConfig: Bool) {
        guard let store else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        Task {
            defer { busy = false }
            do {
                let nextCfg: API.RepositoryGateConfig? = clearGateConfig ? API.RepositoryGateConfig() : nil
                _ = try await store.mutate(API.setRepositoryPushPolicy(
                    body: API.RepositoryPushPolicy(autoPush: autoPush, gateConfig: nextCfg, gateStorage: gateStorage, repository: policy.repository)
                ))
                await store.refetch(API.listRepositoryPushPolicies())
                if clearGateConfig {
                    statusMessage = "Cleared saved gate rules for \(policy.repository)."
                } else if let gateStorage {
                    statusMessage = "Updated gate storage for \(policy.repository) to \(gateStorage.rawValue)."
                } else {
                    statusMessage = "Updated push policy for \(policy.repository)."
                }
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func addSource(kind: API.RepositorySource.Kind, name: String) {
        guard let store else { return }
        let clean = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.saveRepositorySource(body: API.RepositorySource(kind: kind, name: clean)))
                await store.refetch(API.listRepositorySources())
                if clean == sourceName.trimmingCharacters(in: .whitespacesAndNewlines) {
                    sourceName = ""
                }
                statusMessage = "Saved \(clean)."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func removeSource(_ src: API.RepositorySource) {
        guard let store else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.deleteRepositorySource(body: src))
                await store.refetch(API.listRepositorySources())
                statusMessage = "Removed \(src.name)."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }
}
struct PRGateRepoConfigRulesView: View {
    let config: API.RepositoryGateConfig

    var body: some View {
        let micro = CGFloat(11)
        let codeFont = Font.system(size: max(10, micro), design: .monospaced)
        let metaFont = Font.system(size: max(9.5, micro - 0.5), design: .monospaced)
        VStack(alignment: .leading, spacing: 5) {
            ForEach(PRGateConfigDisplay.commandRows(for: config)) { cmd in
                VStack(alignment: .leading, spacing: 1.5) {
                    HStack(spacing: 5) {
                        Text(cmd.category).font(.system(size: micro, weight: .semibold)).foregroundStyle(Color.accentColor)
                        Text(cmd.name).font(.system(size: micro, weight: .medium)).foregroundStyle(Color.primary)
                        if let dir = cmd.dir { Text("in \(dir)").font(metaFont).foregroundStyle(Color.secondary) }
                    }
                    Text(cmd.run).font(codeFont).foregroundStyle(Color.secondary).textSelection(.enabled)
                    if !cmd.whenChanged.isEmpty {
                        Text("when_changed: \(cmd.whenChanged.joined(separator: ", "))").font(metaFont).foregroundStyle(Color.secondary)
                    }
                }
            }
            ForEach(PRGateConfigDisplay.patternRows(for: config)) { rule in
                VStack(alignment: .leading, spacing: 1.5) {
                    HStack(spacing: 5) {
                        Text("Pattern").font(.system(size: micro, weight: .semibold))
                            .foregroundStyle(Color.orange)
                        Text(rule.name).font(.system(size: micro, weight: .medium)).foregroundStyle(Color.primary)
                    }
                    Text(rule.pattern).font(codeFont).foregroundStyle(Color.secondary).textSelection(.enabled)
                    if !rule.paths.isEmpty {
                        Text("paths: \(rule.paths.joined(separator: ", "))").font(metaFont).foregroundStyle(Color.secondary)
                    }
                }
            }
            if let g = config.testGlobs, !g.isEmpty { Text("test_globs: \(g.joined(separator: ", "))").font(metaFont).foregroundStyle(Color.secondary) }
            if let g = config.ignoreGlobs, !g.isEmpty { Text("ignore_globs: \(g.joined(separator: ", "))").font(metaFont).foregroundStyle(Color.secondary) }
        }
        .padding(7)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).stroke(Color.gray.opacity(0.75)))
    }
}

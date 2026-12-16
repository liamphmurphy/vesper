import SwiftUI
import VesperCore

// MARK: - Shared Connector & Plugin Display Helpers

enum ConnectorDisplay {
    static func effectiveKind(_ kind: API.ConnectorKind?) -> API.ConnectorKind {
        kind ?? .remoteHttp
    }

    static func isManagedStdio(_ kind: API.ConnectorKind?) -> Bool {
        let k = effectiveKind(kind)
        return k == .serverStdio || k == .desktopStdio
    }

    static func runtimeLabel(_ kind: API.ConnectorKind?) -> String {
        switch effectiveKind(kind) {
        case .desktopStdio: return "Desktop"
        case .serverStdio: return "Server"
        default: return "Remote"
        }
    }

    static func sourceLabel(_ sourceType: API.ConnectorSourceType?) -> String? {
        guard let sourceType else { return nil }
        switch sourceType {
        case .nixFlake: return "Nix flake"
        case .npxUvx: return "npx / uvx"
        case .localBinary: return "Local binary"
        case .scriptedBundle: return "Scripted"
        case .customApp: return "Custom app"
        case .empty: return nil
        default:
            return sourceType.rawValue.isEmpty ? nil : sourceType.rawValue
        }
    }

    static func proposalBadgeLabel(kind: API.ConnectorKind?, sourceType: API.ConnectorSourceType?) -> String {
        let k = effectiveKind(kind)
        switch k {
        case .desktopStdio:
            if let src = sourceLabel(sourceType) {
                return "Desktop \u{00B7} \(src)"
            }
            return "Desktop"
        case .serverStdio:
            if let src = sourceLabel(sourceType) {
                return "Server \u{00B7} \(src)"
            }
            return "Server \u{00B7} Stdio"
        default:
            return "Remote HTTP"
        }
    }

    static func statusSummary(_ conn: API.Connector) -> (label: String, tone: SettingsBadgeTone) {
        let kind = effectiveKind(conn.kind)
        if kind == .desktopStdio && conn.hostOnline == false {
            return ("Offline", .human)
        }
        if isManagedStdio(kind), let state = conn.runtimeState {
            switch state {
            case .running: return ("Running", .done)
            case .starting: return ("Starting", .human)
            case .stopped: return ("Stopped", .neutral)
            case .error: return ("Error", .blocked)
            case .offline: return ("Offline", .human)
            default: break
            }
        }
        switch conn.status {
        case .connected: return ("Connected", .done)
        case .needsSignIn: return ("Needs sign-in", .human)
        default: return ("Offline", .blocked)
        }
    }

    static func isDesktopHostOffline(_ conn: API.Connector) -> Bool {
        effectiveKind(conn.kind) == .desktopStdio && (conn.hostOnline == false || conn.runtimeState == .offline)
    }

    static func hostSubtitle(_ conn: API.Connector) -> String {
        let host = (conn.hostName?.isEmpty == false) ? conn.hostName! : "Desktop host"
        if conn.hostOnline == true {
            return "\(host) \u{00B7} Online"
        }
        return "\(host) \u{00B7} Offline"
    }

    static func launchSpecSummaryLine(
        sourceType: API.ConnectorSourceType?,
        spec: API.ConnectorLaunchSpec?
    ) -> String? {
        guard let spec else { return nil }
        let args = (spec.args ?? []).joined(separator: " ")
        switch sourceType {
        case .nixFlake:
            if let flake = spec.flakeRef?.value, !flake.isEmpty {
                return args.isEmpty ? "nix run \(flake)" : "nix run \(flake) -- \(args)"
            }
        case .npxUvx:
            if let pkg = spec.packageSpec?.value, !pkg.isEmpty {
                let runner = (spec.command?.trimmingCharacters(in: .whitespacesAndNewlines) == "uvx") ? "uvx" : "npx -y"
                return args.isEmpty ? "\(runner) \(pkg)" : "\(runner) \(pkg) \(args)"
            }
        default:
            break
        }
        let cmd = (spec.command ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        if !cmd.isEmpty {
            return args.isEmpty ? cmd : "\(cmd) \(args)"
        }
        if let flake = spec.flakeRef?.value, !flake.isEmpty {
            return "nix run \(flake)"
        }
        if let pkg = spec.packageSpec?.value, !pkg.isEmpty {
            return pkg
        }
        return nil
    }
}

// MARK: - Settings Pane

struct SettingsConnectorsPane: View {
    let aux: SettingsContext

    @State private var selectedId: String?
    @State private var showingAddSheet = false
    @State private var logsTarget: ConnectorLogsTarget?
    @State private var bundleVersions: [API.ConnectorBundleVersion] = []
    @State private var loadingVersions = false
    @State private var versionsError: String?
    @State private var busy = false
    @State private var errorMessage: String?
    @State private var statusMessage: String?

    private var store: QueryStore? { aux.store }

    var body: some View {
        let entry = store?.entry(API.listConnectors())
        let personas = store?.entry(API.listPersonas()).data?.personas ?? []
        let spaces = store?.entry(API.listChatSpaces()).data?.spaces ?? []
        let hosts = store?.entry(API.listDesktopPluginHosts()).data?.hosts ?? []
        let connectors = entry?.data?.connectors ?? []
        let presets = entry?.data?.presets ?? []
        let selected = connectors.first(where: { $0.id == selectedId }) ?? connectors.first

        VStack(spacing: 0) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Connectors & Plugins").font(.title2.weight(.semibold))
                    Text("Remote HTTP connectors, server-managed stdio plugins, and host desktop plugins.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button("Add Connector / Plugin\u{2026}") { showingAddSheet = true }
                    .buttonStyle(.borderedProminent)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)

            Divider()

            if let errorMessage {
                SettingsBanner(tone: .blocked, title: "Connector error", message: errorMessage).padding(16)
            }
            if let statusMessage {
                SettingsBanner(tone: .done, title: statusMessage).padding(16)
            }

            if entry?.hasData == true {
                if connectors.isEmpty {
                    SettingsScrollContainer {
                        SettingsCard("No connectors or plugins yet") {
                            Text("Connect Linear, Notion, Sentry, any remote HTTP MCP server, or install managed stdio and host desktop plugins.")
                                .font(.callout)
                                .foregroundStyle(.secondary)
                            if !presets.isEmpty {
                                Text("Available presets: \(presets.map(\.name).joined(separator: ", "))")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            Button("Add Connector / Plugin\u{2026}") { showingAddSheet = true }
                                .buttonStyle(.borderedProminent)
                        }
                    }
                } else {
                    HSplitView {
                        List(connectors, id: \.id, selection: Binding(
                            get: { selected?.id },
                            set: { selectedId = $0 }
                        )) { conn in
                            let summary = ConnectorDisplay.statusSummary(conn)
                            let isDesktop = ConnectorDisplay.effectiveKind(conn.kind) == .desktopStdio
                            HStack(spacing: 8) {
                                VStack(alignment: .leading, spacing: 3) {
                                    HStack(spacing: 6) {
                                        Text(conn.name)
                                            .font(.callout.weight(.medium))
                                            .lineLimit(1)
                                        SettingsBadge(label: ConnectorDisplay.runtimeLabel(conn.kind), tone: .neutral)
                                    }
                                    if isDesktop {
                                        Text("\(ConnectorDisplay.hostSubtitle(conn)) \u{00B7} \(conn.tools.count) tools")
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                            .lineLimit(1)
                                    } else {
                                        Text("\(conn.tools.count) tools \u{00B7} \(conn.slug)")
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                            .lineLimit(1)
                                    }
                                }
                                Spacer(minLength: 4)
                                SettingsBadge(label: summary.label, tone: summary.tone)
                            }
                            .padding(.vertical, 2)
                            .tag(conn.id)
                        }
                        .frame(minWidth: 230, idealWidth: 265, maxWidth: 310)

                        if let conn = selected {
                            ScrollView {
                                connectorDetail(conn, personas: personas, spaces: spaces)
                                    .padding(20)
                            }
                            .task(id: "\(conn.id):\(conn.bundleVersion ?? 0)") {
                                await loadVersionsIfNeeded(for: conn)
                            }
                        }
                    }
                }
            } else if entry?.isFetching == true {
                ProgressView("Loading connectors\u{2026}").frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                SettingsUnavailableCard(title: "Couldn't load connectors", error: entry?.error) {
                    Task { await store?.refetch(API.listConnectors()) }
                }
                .padding(24)
            }
        }
        .task {
            store?.load(API.listConnectors())
            store?.load(API.listPersonas())
            store?.load(API.listChatSpaces())
            store?.load(API.listDesktopPluginHosts())
        }
        .sheet(isPresented: $showingAddSheet) {
            AddConnectorSheet(aux: aux, presets: presets, spaces: spaces, hosts: hosts) { authorizeUrl in
                showingAddSheet = false
                Task { await store?.refetch(API.listConnectors()) }
                if let authorizeUrl, let url = URL(string: authorizeUrl) {
                    aux.openExternal(url)
                }
            }
        }
        .sheet(item: $logsTarget) { target in
            ConnectorLogsSheet(client: aux.client(), connectorId: target.id, connectorName: target.name)
        }
    }

    // MARK: - Detail View

    private func connectorDetail(
        _ conn: API.Connector,
        personas: [API.Persona],
        spaces: [API.ChatSpace]
    ) -> some View {
        let kind = ConnectorDisplay.effectiveKind(conn.kind)
        let isManaged = ConnectorDisplay.isManagedStdio(kind)
        let summary = ConnectorDisplay.statusSummary(conn)

        return VStack(alignment: .leading, spacing: 16) {
            SettingsCard {
                VStack(alignment: .leading, spacing: 10) {
                    HStack(alignment: .top) {
                        VStack(alignment: .leading, spacing: 4) {
                            HStack(spacing: 8) {
                                Text(conn.name).font(.title3.weight(.semibold))
                                SettingsBadge(label: ConnectorDisplay.runtimeLabel(kind), tone: .neutral)
                                if let srcLabel = ConnectorDisplay.sourceLabel(conn.sourceType) {
                                    SettingsBadge(label: srcLabel, tone: .neutral)
                                }
                                SettingsBadge(label: summary.label, tone: summary.tone)
                            }
                            if kind == .remoteHttp {
                                Text(conn.url).font(.caption.monospaced()).foregroundStyle(.secondary)
                            } else if kind == .serverStdio {
                                Text("Server-managed stdio plugin \u{00B7} \(conn.slug)")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            } else if kind == .desktopStdio {
                                Text("Host desktop plugin \u{00B7} \(conn.slug)")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            if !conn.lastError.isEmpty {
                                Text(conn.lastError).font(.callout).foregroundStyle(.red)
                            }
                        }
                        Spacer()
                        HStack(spacing: 8) {
                            if isManaged {
                                Button("Logs") { logsTarget = ConnectorLogsTarget(id: conn.id, name: conn.name) }
                                    .disabled(busy)
                                Button("Stop") { stopConnector(conn) }
                                    .disabled(busy || conn.runtimeState == .stopped)
                                Button("Restart") { restartConnector(conn) }
                                    .disabled(busy)
                            }
                            if kind == .remoteHttp && conn.authKind == .oauth {
                                Button(conn.status == .needsSignIn ? "Sign in" : "Re-authorize") {
                                    authorize(conn)
                                }
                                .disabled(busy)
                            }
                            Button("Test") { testConnector(conn) }
                                .disabled(busy)
                            Button("Delete") { deleteConnector(conn) }
                                .foregroundStyle(.red)
                                .disabled(busy)
                        }
                    }

                    if kind == .desktopStdio {
                        let online = conn.hostOnline == true
                        let host = (conn.hostName?.isEmpty == false) ? conn.hostName! : "Desktop host"
                        SettingsBanner(
                            tone: online ? .done : .human,
                            title: online ? "Host tunnel connected: \(host)" : "\(host) offline \u{00B7} host tools paused",
                            message: online
                                ? "Tool calls route over the live desktop WebSocket tunnel."
                                : "Open Vesper on \(host) to reconnect and resume desktop plugin tools."
                        )
                    } else if kind == .serverStdio {
                        let stateLabel = summary.label
                        let srcText = ConnectorDisplay.sourceLabel(conn.sourceType) ?? "stdio"
                        HStack(spacing: 6) {
                            Image(systemName: "server.rack")
                                .foregroundStyle(.secondary)
                            Text("Runtime: \(stateLabel) \u{00B7} Source: \(srcText)")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                }
            }

            if isManaged, let spec = conn.launchSpec {
                launchSpecCard(spec: spec, sourceType: conn.sourceType)
            }

            SettingsCard(
                "Space Bindings",
                subtitle: "Limit this connector to specific spaces. Leave all unchecked to make it available in all spaces."
            ) {
                if spaces.isEmpty {
                    Text("No spaces created yet.").font(.callout).foregroundStyle(.secondary)
                } else {
                    let currentIds = conn.spaceIds ?? []
                    if currentIds.isEmpty {
                        Text("Available in all spaces")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 160))], alignment: .leading, spacing: 6) {
                        ForEach(spaces, id: \.id) { space in
                            let bound = currentIds.contains(space.id)
                            Toggle(space.name, isOn: Binding(
                                get: { bound },
                                set: { on in
                                    var next = currentIds
                                    if on {
                                        if !next.contains(space.id) { next.append(space.id) }
                                    } else {
                                        next.removeAll { $0 == space.id }
                                    }
                                    patch(conn, API.ConnectorPatch(revision: conn.revision, spaceIds: next))
                                }
                            ))
                            .toggleStyle(.checkbox)
                            .disabled(busy)
                        }
                    }
                }
            }

            SettingsCard("Persona Access", subtitle: "Personas allowed to invoke tools from this connector.") {
                if personas.isEmpty {
                    Text("No personas found.").foregroundStyle(.secondary)
                } else {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 150))], alignment: .leading, spacing: 6) {
                        ForEach(personas, id: \.id) { p in
                            let allowed = conn.personaIds.contains(p.id)
                            Toggle(p.name, isOn: Binding(
                                get: { allowed },
                                set: { on in
                                    var next = conn.personaIds
                                    if on { if !next.contains(p.id) { next.append(p.id) } }
                                    else { next.removeAll { $0 == p.id } }
                                    patch(conn, API.ConnectorPatch(personaIds: next, revision: conn.revision))
                                }
                            ))
                            .toggleStyle(.checkbox)
                        }
                    }
                }
            }

            SettingsCard("Tool Policies (\(conn.tools.count))", subtitle: "Allow tools automatically, ask first, or disable them.") {
                if conn.tools.isEmpty {
                    Text("No tools discovered yet. Run Test to refresh.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(conn.tools, id: \.name) { tool in
                        HStack(alignment: .top, spacing: 10) {
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 6) {
                                    Text(tool.name).font(.callout.monospaced().weight(.medium))
                                    if tool.write {
                                        SettingsBadge(label: "Write", tone: .human)
                                    }
                                }
                                if !tool.description.isEmpty {
                                    Text(tool.description).font(.caption).foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                            Picker("Policy", selection: Binding(
                                get: { API.ConnectorPatch.PoliciesValue(rawValue: tool.policy.rawValue) },
                                set: { nextPolicy in
                                    patch(conn, API.ConnectorPatch(policies: [tool.name: nextPolicy], revision: conn.revision))
                                }
                            )) {
                                Text("Allow").tag(API.ConnectorPatch.PoliciesValue.allow)
                                Text("Ask").tag(API.ConnectorPatch.PoliciesValue.ask)
                                Text("Off").tag(API.ConnectorPatch.PoliciesValue.off)
                            }
                            .frame(width: 110)
                        }
                        Divider()
                    }
                }
            }

            if let currentVersion = conn.bundleVersion, currentVersion > 0 {
                bundleVersionsCard(conn: conn, currentVersion: currentVersion)
            }
        }
    }

    private func launchSpecCard(
        spec: API.ConnectorLaunchSpec,
        sourceType: API.ConnectorSourceType?
    ) -> some View {
        SettingsCard("Launch Specification", subtitle: "How this managed stdio plugin starts and stops.") {
            VStack(alignment: .leading, spacing: 6) {
                if let srcLabel = ConnectorDisplay.sourceLabel(sourceType) {
                    specRow("Source", value: srcLabel, monospaced: false)
                }
                if let flake = spec.flakeRef?.value, !flake.isEmpty {
                    specRow("Flake Ref", value: flake, monospaced: true)
                }
                if let pkg = spec.packageSpec?.value, !pkg.isEmpty {
                    specRow("Package", value: pkg, monospaced: true)
                }
                if let cmd = spec.command, !cmd.isEmpty {
                    specRow("Command", value: cmd, monospaced: true)
                }
                if let args = spec.args, !args.isEmpty {
                    specRow("Arguments", value: args.joined(separator: " "), monospaced: true)
                }
                if let wd = spec.workingDir?.value, !wd.isEmpty {
                    specRow("Working Dir", value: wd, monospaced: true)
                }
                if let env = spec.env, !env.isEmpty {
                    specRow("Environment", value: "\(env.count) variable\(env.count == 1 ? "" : "s")", monospaced: false)
                }
                let idle = spec.idleTimeoutSec?.value ?? 300
                specRow("Idle Auto-Stop", value: "\(idle)s", monospaced: false)
            }
        }
    }

    private func specRow(_ label: String, value: String, monospaced: Bool) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text(label)
                .font(.caption)
                .foregroundStyle(.secondary)
                .frame(width: 96, alignment: .leading)
            Text(value)
                .font(monospaced ? .caption.monospaced() : .caption)
                .textSelection(.enabled)
        }
    }

    private func bundleVersionsCard(conn: API.Connector, currentVersion: Int) -> some View {
        SettingsCard(
            "Version & Bundle Rollback",
            subtitle: "Immutable content-addressed versions for this persona-built plugin."
        ) {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    SettingsBadge(label: "Active v\(currentVersion)", tone: .done)
                    if let sha = conn.bundleSha256, !sha.isEmpty {
                        Text("sha256: \(String(sha.prefix(16)))\u{2026}")
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                    }
                    Spacer()
                    if loadingVersions {
                        ProgressView().controlSize(.small)
                    }
                }

                if let versionsError {
                    Text(versionsError).font(.caption).foregroundStyle(.red)
                }

                if bundleVersions.isEmpty && !loadingVersions {
                    Text("No version history available.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(bundleVersions, id: \.id) { ver in
                        HStack(spacing: 10) {
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 6) {
                                    Text("v\(ver.version)").font(.callout.weight(.medium))
                                    if ver.version == currentVersion {
                                        SettingsBadge(label: "Current", tone: .done)
                                    }
                                    Text("sha256: \(String(ver.sha256.prefix(12)))")
                                        .font(.caption.monospaced())
                                        .foregroundStyle(.secondary)
                                }
                                Text("\(ver.files.count) file\(ver.files.count == 1 ? "" : "s") \u{00B7} \(APIDate.shortAgo(ver.createdAt))")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                            if ver.version != currentVersion {
                                Button("Rollback") {
                                    rollbackConnector(conn, to: ver.version)
                                }
                                .controlSize(.small)
                                .disabled(busy)
                            }
                        }
                        if ver.id != bundleVersions.last?.id {
                            Divider()
                        }
                    }
                }
            }
        }
    }

    // MARK: - Actions

    private func loadVersionsIfNeeded(for conn: API.Connector) async {
        guard (conn.bundleVersion ?? 0) > 0, let client = aux.client() else {
            bundleVersions = []
            versionsError = nil
            return
        }
        loadingVersions = true
        versionsError = nil
        defer { loadingVersions = false }
        do {
            let resp = try await client.send(API.listConnectorVersions(id: conn.id))
            bundleVersions = resp.versions.sorted { $0.version > $1.version }
        } catch {
            versionsError = settingsErrorText(error)
        }
    }

    private func patch(_ conn: API.Connector, _ body: API.ConnectorPatch) {
        guard let store else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.updateConnector(id: conn.id, body: body))
                await store.refetch(API.listConnectors())
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func testConnector(_ conn: API.Connector) {
        guard let client = aux.client() else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        Task {
            defer { busy = false }
            do {
                let tested = try await client.send(API.testConnector(id: conn.id))
                await store?.refetch(API.listConnectors())
                statusMessage = tested.status == .connected ? "\(tested.name) is connected (\(tested.tools.count) tools)." : tested.lastError
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func stopConnector(_ conn: API.Connector) {
        guard let client = aux.client() else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        Task {
            defer { busy = false }
            do {
                let res = try await client.send(API.stopConnector(id: conn.id))
                await store?.refetch(API.listConnectors())
                statusMessage = "\(res.connector.name) stopped (\(res.runtimeState.rawValue))."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func restartConnector(_ conn: API.Connector) {
        guard let client = aux.client() else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        Task {
            defer { busy = false }
            do {
                let res = try await client.send(API.restartConnector(id: conn.id))
                await store?.refetch(API.listConnectors())
                statusMessage = "\(res.connector.name) restarted (\(res.runtimeState.rawValue))."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func rollbackConnector(_ conn: API.Connector, to version: Int) {
        guard SettingsFilePanels.confirm(
            title: "Rollback \(conn.name) to v\(version)?",
            message: "The active bundle will switch back to v\(version) and restart the plugin process.",
            confirmLabel: "Rollback"
        ) else { return }
        guard let client = aux.client() else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        Task {
            defer { busy = false }
            do {
                let updated = try await client.send(
                    API.rollbackConnector(id: conn.id, body: API.RollbackConnectorRequest(version: version))
                )
                await store?.refetch(API.listConnectors())
                await loadVersionsIfNeeded(for: updated)
                statusMessage = "Rolled back \(updated.name) to v\(version)."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func authorize(_ conn: API.Connector) {
        guard let client = aux.client() else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let res = try await client.send(API.authorizeConnector(id: conn.id))
                if let urlStr = res.authorizeUrl, let url = URL(string: urlStr) {
                    aux.openExternal(url)
                }
                await store?.refetch(API.listConnectors())
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func deleteConnector(_ conn: API.Connector) {
        let targetDesc = ConnectorDisplay.isManagedStdio(conn.kind) ? conn.slug : conn.url
        guard SettingsFilePanels.confirm(
            title: "Remove \(conn.name)?",
            message: "Personas will no longer have access to tools from \(targetDesc).",
            confirmLabel: "Delete"
        ) else { return }
        guard let store else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.deleteConnector(id: conn.id))
                selectedId = nil
                await store.refetch(API.listConnectors())
                statusMessage = "Removed \(conn.name)."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }
}

struct ConnectorLogsTarget: Identifiable {
    let id: String
    let name: String
}

// MARK: - Logs Sheet

struct ConnectorLogsSheet: View {
    let client: APIClient?
    let connectorId: String
    let connectorName: String

    @Environment(\.dismiss) private var dismiss
    @State private var response: API.ConnectorLogsResponse?
    @State private var loading = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("\(connectorName) Logs")
                        .font(.title3.weight(.semibold))
                    if let response {
                        HStack(spacing: 8) {
                            Text("State: \(response.runtimeState.rawValue)")
                            if let pid = response.pid {
                                Text("\u{00B7} PID \(pid)")
                            }
                            if let host = response.hostName, !host.isEmpty {
                                Text("\u{00B7} \(host) (\(response.hostOnline ? "Online" : "Offline"))")
                            }
                        }
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    }
                }
                Spacer()
                Button(loading ? "Refreshing\u{2026}" : "Refresh") {
                    Task { await fetchLogs() }
                }
                .disabled(loading)
                Button("Done") { dismiss() }
                    .keyboardShortcut(.cancelAction)
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.callout)
                    .foregroundStyle(.red)
            }

            ScrollView([.vertical, .horizontal]) {
                if let lines = response?.lines, !lines.isEmpty {
                    LazyVStack(alignment: .leading, spacing: 2) {
                        ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                            Text("[\(line.ts)] [\(line.stream)] \(line.message)")
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(line.stream == "stderr" ? Color.orange : Color.primary)
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                    .padding(10)
                } else if loading {
                    ProgressView("Loading logs\u{2026}")
                        .frame(maxWidth: .infinity, minHeight: 220)
                } else {
                    Text("No log lines captured yet.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, minHeight: 220)
                }
            }
            .background(Color(nsColor: .textBackgroundColor), in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color(nsColor: .separatorColor), lineWidth: 0.5))
        }
        .padding(18)
        .frame(width: 660, height: 440)
        .task {
            await fetchLogs()
        }
    }

    private func fetchLogs() async {
        guard let client else {
            errorMessage = "Not connected to Vesper server."
            return
        }
        loading = true
        errorMessage = nil
        defer { loading = false }
        do {
            response = try await client.send(API.getConnectorLogs(id: connectorId))
        } catch {
            errorMessage = settingsErrorText(error)
        }
    }
}

// MARK: - Add Connector / Managed Plugin Sheet

private struct AddConnectorSheet: View {
    let aux: SettingsContext
    let presets: [API.ConnectorPreset]
    let spaces: [API.ChatSpace]
    let hosts: [API.DesktopPluginHost]
    let onDone: (String?) -> Void

    @State private var kind: API.ConnectorKind = .remoteHttp
    @State private var selectedPresetId = ""
    @State private var name = ""
    @State private var url = ""
    @State private var authKind: API.NewConnector.AuthKind = .none
    @State private var token = ""
    @State private var oauthClientId = ""
    @State private var oauthClientSecret = ""
    @State private var oauthScopes = ""

    // Managed stdio fields
    @State private var sourceType: API.ConnectorSourceType = .nixFlake
    @State private var flakeRef = ""
    @State private var packageSpec = ""
    @State private var command = ""
    @State private var argsText = ""
    @State private var workingDir = ""
    @State private var envText = ""
    @State private var idleTimeoutSec = 300
    @State private var selectedSpaceIds: Set<String> = []
    @State private var selectedHostDeviceId = ""

    @State private var probeResult: API.ConnectorProbe?
    @State private var probing = false
    @State private var saving = false
    @State private var error: String?

    private var isManaged: Bool {
        kind == .desktopStdio || kind == .serverStdio
    }

    private var canProbe: Bool {
        if !isManaged {
            return !url.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        switch sourceType {
        case .nixFlake:
            return !flakeRef.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        case .npxUvx:
            return !packageSpec.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                || !command.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        default:
            return !command.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
    }

    private var canCreate: Bool {
        !saving
            && !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && canProbe
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Add Connector / Managed Plugin").font(.title3.weight(.semibold))

            Picker("Type", selection: $kind) {
                Text("Remote HTTP").tag(API.ConnectorKind.remoteHttp)
                Text("Desktop Plugin").tag(API.ConnectorKind.desktopStdio)
                Text("Server Stdio").tag(API.ConnectorKind.serverStdio)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .onChange(of: kind) { _, _ in
                probeResult = nil
                error = nil
            }

            Form {
                if !isManaged {
                    remoteHttpFields
                } else {
                    managedStdioFields
                }

                if let probeResult {
                    Text(probeResult.reachable
                         ? "Reachable \u{00B7} \(probeResult.tools) tools \u{00B7} \(probeResult.needsAuth ? "auth required" : "ready")"
                         : (probeResult.error ?? "Not reachable"))
                        .font(.caption)
                        .foregroundStyle(probeResult.reachable ? Color.green : Color.red)
                }

                if !spaces.isEmpty {
                    Section("Space Attachment (optional)") {
                        LazyVGrid(columns: [GridItem(.adaptive(minimum: 150))], alignment: .leading, spacing: 6) {
                            ForEach(spaces, id: \.id) { space in
                                Toggle(space.name, isOn: Binding(
                                    get: { selectedSpaceIds.contains(space.id) },
                                    set: { on in
                                        if on { selectedSpaceIds.insert(space.id) }
                                        else { selectedSpaceIds.remove(space.id) }
                                    }
                                ))
                                .toggleStyle(.checkbox)
                            }
                        }
                    }
                }
            }
            .formStyle(.grouped)

            if let error {
                Text(error).font(.callout).foregroundStyle(.red)
            }

            HStack {
                if isManaged {
                    Button(probing ? "Probing\u{2026}" : "Probe Tools") { probe() }
                        .disabled(probing || !canProbe)
                }
                Spacer()
                Button("Cancel") { onDone(nil) }
                Button(saving ? "Adding\u{2026}" : (isManaged ? "Add Plugin" : "Add Connector")) { create() }
                    .buttonStyle(.borderedProminent)
                    .disabled(!canCreate)
            }
        }
        .padding(20)
        .frame(width: 580, height: isManaged ? 640 : 500)
        .onAppear {
            if selectedHostDeviceId.isEmpty, let onlineHost = hosts.first(where: \.online) ?? hosts.first {
                selectedHostDeviceId = onlineHost.deviceId
            }
        }
    }

    @ViewBuilder
    private var remoteHttpFields: some View {
        if !presets.isEmpty {
            Picker("Preset", selection: $selectedPresetId) {
                Text("Custom URL").tag("")
                ForEach(presets, id: \.id) { preset in
                    Text(preset.name).tag(preset.id)
                }
            }
            .onChange(of: selectedPresetId) { _, id in
                if let p = presets.first(where: { $0.id == id }) {
                    name = p.name
                    url = p.url
                    authKind = API.NewConnector.AuthKind(rawValue: p.authKind.rawValue)
                    oauthScopes = p.defaultScopes.joined(separator: " ")
                }
            }
        }

        TextField("Name", text: $name)
        HStack {
            TextField("MCP Server URL (https://...)", text: $url)
            Button(probing ? "Checking\u{2026}" : "Probe") { probe() }
                .disabled(probing || url.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }

        Picker("Authentication", selection: $authKind) {
            Text("None").tag(API.NewConnector.AuthKind.none)
            Text("Bearer Token").tag(API.NewConnector.AuthKind.token)
            Text("OAuth").tag(API.NewConnector.AuthKind.oauth)
        }

        if authKind == .token {
            SecureField("API Token", text: $token)
        } else if authKind == .oauth {
            TextField("OAuth Client ID (optional for DCR)", text: $oauthClientId)
            SecureField("OAuth Client Secret (optional)", text: $oauthClientSecret)
            TextField("Scopes (space or comma separated)", text: $oauthScopes)
        }
    }

    @ViewBuilder
    private var managedStdioFields: some View {
        TextField("Plugin Name", text: $name)

        if kind == .desktopStdio && !hosts.isEmpty {
            Picker("Host Machine", selection: $selectedHostDeviceId) {
                Text("Auto (this Mac)").tag("")
                ForEach(hosts, id: \.deviceId) { host in
                    Text("\(host.hostName) (\(host.online ? "Online" : "Offline"))").tag(host.deviceId)
                }
            }
        }

        Picker("Install Source", selection: $sourceType) {
            Text("Nix flake").tag(API.ConnectorSourceType.nixFlake)
            Text("npx / uvx").tag(API.ConnectorSourceType.npxUvx)
            Text("Local binary").tag(API.ConnectorSourceType.localBinary)
        }

        if sourceType == .nixFlake {
            TextField("Flake Ref (e.g. github:org/mcp-tool)", text: $flakeRef)
        } else if sourceType == .npxUvx {
            TextField("Package Spec (e.g. @modelcontextprotocol/server-filesystem)", text: $packageSpec)
            TextField("Runner override (optional: npx or uvx)", text: $command)
        } else {
            TextField("Command (e.g. /usr/local/bin/my-mcp or xcodebuild-mcp)", text: $command)
        }

        VStack(alignment: .leading, spacing: 4) {
            TextField("Arguments (space or newline separated)", text: $argsText)
            HStack(spacing: 6) {
                Button("+ ${WORKTREE_LOCAL_PATH}") {
                    appendWorktreePlaceholder(to: &argsText, separator: " ")
                }
                .buttonStyle(.bordered)
                .controlSize(.mini)
                Text("Insert active worktree path variable into args")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
        }

        VStack(alignment: .leading, spacing: 4) {
            TextField("Working Dir (optional)", text: $workingDir)
            HStack(spacing: 6) {
                Button("+ ${WORKTREE_LOCAL_PATH}") {
                    appendWorktreePlaceholder(to: &workingDir, separator: "")
                }
                .buttonStyle(.bordered)
                .controlSize(.mini)
                Text("Run plugin in the active synced worktree folder")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
        }

        VStack(alignment: .leading, spacing: 4) {
            Text("Environment (KEY=VALUE, one per line)")
                .font(.caption)
                .foregroundStyle(.secondary)
            TextEditor(text: $envText)
                .font(.system(size: 11.5, design: .monospaced))
                .frame(height: 54)
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(Color(nsColor: .separatorColor), lineWidth: 0.5))
        }

        Stepper("Idle auto-stop timeout: \(idleTimeoutSec)s", value: $idleTimeoutSec, in: 30...3600, step: 30)
    }

    private func appendWorktreePlaceholder(to field: inout String, separator: String) {
        let token = "${WORKTREE_LOCAL_PATH}"
        let trimmed = field.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            field = token
        } else if separator.isEmpty {
            field = token
        } else {
            field = "\(trimmed)\(separator)\(token)"
        }
    }

    private func buildLaunchSpec() -> API.ConnectorLaunchSpec {
        let parsedArgs = argsText
            .split(whereSeparator: { $0 == "\n" || $0 == " " || $0 == "\t" })
            .map(String.init)
            .filter { !$0.isEmpty }
        var parsedEnv: [String: String] = [:]
        for line in envText.split(separator: "\n") {
            let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty, let eq = trimmed.firstIndex(of: "=") else { continue }
            let key = String(trimmed[..<eq]).trimmingCharacters(in: .whitespaces)
            let value = String(trimmed[trimmed.index(after: eq)...])
            if !key.isEmpty {
                parsedEnv[key] = value
            }
        }
        let trimmedFlake = flakeRef.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedPkg = packageSpec.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedCmd = command.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedDir = workingDir.trimmingCharacters(in: .whitespacesAndNewlines)

        return API.ConnectorLaunchSpec(
            args: parsedArgs.isEmpty ? nil : parsedArgs,
            command: trimmedCmd.isEmpty ? nil : trimmedCmd,
            env: parsedEnv.isEmpty ? nil : parsedEnv,
            flakeRef: trimmedFlake.isEmpty ? nil : .value(trimmedFlake),
            idleTimeoutSec: .value(idleTimeoutSec),
            packageSpec: trimmedPkg.isEmpty ? nil : .value(trimmedPkg),
            requestedCapabilities: nil,
            workingDir: trimmedDir.isEmpty ? nil : .value(trimmedDir)
        )
    }

    private func resolvedHostSelection() -> (deviceId: String?, hostName: String?) {
        guard kind == .desktopStdio else { return (nil, nil) }
        if !selectedHostDeviceId.isEmpty,
           let host = hosts.first(where: { $0.deviceId == selectedHostDeviceId }) {
            return (host.deviceId, host.hostName)
        }
        if let sup = aux.app?.desktopPluginSupervisor {
            return (sup.deviceId, sup.hostName)
        }
        return (nil, nil)
    }

    private func probe() {
        guard let client = aux.client() else { return }
        probing = true
        error = nil
        let req: API.ConnectorProbeRequest
        if !isManaged {
            let target = url.trimmingCharacters(in: .whitespacesAndNewlines)
            req = API.ConnectorProbeRequest(
                kind: .remoteHttp,
                token: token.isEmpty ? nil : token,
                url: target
            )
        } else {
            let host = resolvedHostSelection()
            req = API.ConnectorProbeRequest(
                hostDeviceId: host.deviceId,
                kind: kind,
                launchSpec: buildLaunchSpec(),
                sourceType: sourceType
            )
        }
        Task {
            defer { probing = false }
            do {
                let res = try await client.send(API.probeConnector(body: req))
                probeResult = res
                if !isManaged && res.needsAuth && authKind == .none {
                    authKind = .oauth
                }
            } catch {
                self.error = settingsErrorText(error)
            }
        }
    }

    private func create() {
        guard let store = aux.store else { return }
        saving = true
        error = nil
        let sortedSpaceIds = selectedSpaceIds.isEmpty ? nil : selectedSpaceIds.sorted()
        let body: API.NewConnector
        if !isManaged {
            let scopes = shSetApiSecretSplitScopes(raw: oauthScopes)
            body = API.NewConnector(
                authKind: authKind,
                kind: .remoteHttp,
                name: name.trimmingCharacters(in: .whitespacesAndNewlines),
                oauthClientId: oauthClientId.isEmpty ? nil : oauthClientId,
                oauthClientSecret: oauthClientSecret.isEmpty ? nil : oauthClientSecret,
                oauthScopes: scopes.isEmpty ? nil : scopes,
                spaceIds: sortedSpaceIds,
                token: authKind == .token ? token : nil,
                url: url.trimmingCharacters(in: .whitespacesAndNewlines)
            )
        } else {
            let host = resolvedHostSelection()
            body = API.NewConnector(
                authKind: API.NewConnector.AuthKind.none,
                hostDeviceId: host.deviceId,
                hostName: host.hostName,
                kind: kind,
                launchSpec: buildLaunchSpec(),
                name: name.trimmingCharacters(in: .whitespacesAndNewlines),
                sourceType: sourceType,
                spaceIds: sortedSpaceIds
            )
        }
        Task {
            defer { saving = false }
            do {
                let created = try await store.mutate(API.createConnector(body: body))
                onDone(created.authorizeUrl)
            } catch {
                self.error = settingsErrorText(error)
            }
        }
    }
}

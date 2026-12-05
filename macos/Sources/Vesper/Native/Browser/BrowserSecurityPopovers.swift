import AppKit
import SwiftUI
import UniformTypeIdentifiers
import VesperCore

// MARK: - Keychain AutoFill & Vault Popover

struct BrowserAutofillPopoverView: View {
    let store: BrowserStore
    let tab: BrowserTabSession
    @Binding var isPresented: Bool

    init(store: BrowserStore, tab: BrowserTabSession, isPresented: Binding<Bool>) {
        self.store = store
        self.tab = tab
        self._isPresented = isPresented
    }

    @State private var search = ""
    @State private var isAdding = false
    @State private var newUsername = ""
    @State private var newPassword = ""
    @State private var pwLength: Double = 20
    @State private var includeSymbols = true

    var body: some View {
        let host = BrowserPageGuard.normalizeHost(tab.urlString) ?? ""
        let secureOrigin = BrowserAutofillLogic.canAutofill(
            urlString: tab.urlString,
            hasOnlySecureContent: tab.hasOnlySecureContent
        )
        let matching = store.autofill.matchingCredentials(for: tab.urlString)
        let allCreds = store.autofill.credentials.filter {
            let needle = search.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            guard !needle.isEmpty else { return true }
            return $0.host.lowercased().contains(needle) || $0.username.lowercased().contains(needle)
        }

        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Label("Keychain AutoFill (\(store.currentRuntime.name))", systemImage: "key.fill")
                        .font(.system(size: 12.5, weight: .semibold))
                    Spacer()
                    Button {
                        withAnimation(.easeInOut(duration: 0.14)) { isAdding.toggle() }
                    } label: {
                        Image(systemName: isAdding ? "xmark" : "plus")
                    }
                    .controlSize(.small)
                    .hoverTooltip("Add login for this site")
                }

                if !secureOrigin {
                    Text("AutoFill is restricted to secure HTTPS (no mixed content) and localhost pages.")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                } else if !matching.isEmpty {
                    Text("For \(host)")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(.secondary)
                    ForEach(matching) { cred in
                        HStack(spacing: 8) {
                            VStack(alignment: .leading, spacing: 1) {
                                Text(cred.username)
                                    .font(.system(size: 12, weight: .medium))
                                    .lineLimit(1)
                                Text(cred.host)
                                    .font(.system(size: 10))
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                            Button("Fill") {
                                isPresented = false
                                Task { await store.fillCredential(cred, into: tab) }
                            }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.small)
                        }
                        .padding(7)
                        .background(RoundedRectangle(cornerRadius: 7).fill(Color.accentColor.opacity(0.08)))
                    }
                } else {
                    Text("No saved logins for \(host.isEmpty ? "this page" : host).")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                }

                if isAdding, !host.isEmpty {
                    Divider()
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Add Keychain login for \(host)")
                            .font(.system(size: 11, weight: .semibold))
                        TextField("Username or email", text: $newUsername)
                            .textFieldStyle(.roundedBorder)
                            .font(.system(size: 12))
                        SecureField("Password", text: $newPassword)
                            .textFieldStyle(.roundedBorder)
                            .font(.system(size: 12))
                        HStack {
                            Button("Generate") {
                                newPassword = BrowserAutofillLogic.generateStrongPassword(
                                    length: Int(pwLength),
                                    includeSymbols: includeSymbols
                                )
                            }
                            .controlSize(.small)
                            Spacer()
                            Button("Save to Keychain") {
                                if store.autofill.saveCredential(host: host, username: newUsername, password: newPassword) {
                                    newUsername = ""
                                    newPassword = ""
                                    isAdding = false
                                }
                            }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.small)
                            .disabled(newUsername.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || newPassword.isEmpty)
                        }
                    }
                }

                Divider()

                // Strong Password Generator
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Text("Strong Password Generator")
                            .font(.system(size: 11.5, weight: .semibold))
                        Spacer()
                        Text("\(Int(pwLength)) chars")
                            .font(.system(size: 10.5).monospacedDigit())
                            .foregroundStyle(.secondary)
                    }
                    HStack(spacing: 8) {
                        Slider(value: $pwLength, in: 12...36, step: 2)
                        Toggle("Symbols", isOn: $includeSymbols)
                            .font(.system(size: 11))
                    }
                    Button {
                        isPresented = false
                        Task {
                            await store.generateAndFillPassword(
                                for: tab,
                                length: Int(pwLength),
                                includeSymbols: includeSymbols
                            )
                        }
                    } label: {
                        Label("Generate, Fill & Copy Password", systemImage: "wand.and.stars")
                            .frame(maxWidth: .infinity)
                    }
                    .controlSize(.small)
                }

                if !store.autofill.credentials.isEmpty {
                    Divider()
                    Text("Saved Logins (\(store.autofill.credentials.count))")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(.secondary)
                    if store.autofill.credentials.count > 4 {
                        TextField("Filter saved logins…", text: $search)
                            .textFieldStyle(.roundedBorder)
                            .font(.system(size: 11.5))
                    }
                    ForEach(allCreds.prefix(12)) { cred in
                        HStack(spacing: 6) {
                            VStack(alignment: .leading, spacing: 1) {
                                Text(cred.host)
                                    .font(.system(size: 11.5, weight: .medium))
                                    .lineLimit(1)
                                Text(cred.username)
                                    .font(.system(size: 10.5))
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                            Spacer()
                            Button {
                                Task { await store.copyCredentialPassword(cred) }
                            } label: {
                                Image(systemName: "doc.on.doc")
                                    .font(.system(size: 10.5))
                            }
                            .buttonStyle(.plain)
                            .hoverTooltip("Copy password")

                            Button(role: .destructive) {
                                _ = store.autofill.deleteCredential(id: cred.id)
                            } label: {
                                Image(systemName: "trash")
                                    .font(.system(size: 10.5))
                                    .foregroundStyle(.secondary)
                            }
                            .buttonStyle(.plain)
                            .hoverTooltip("Remove from Keychain")
                        }
                        .padding(.vertical, 2)
                    }
                }

                Divider()

                Toggle("Require Touch ID to fill or copy passwords", isOn: Binding(
                    get: { store.securityConfig.requireTouchIDForAutofill },
                    set: {
                        store.securityConfig.requireTouchIDForAutofill = $0
                        store.scheduleSave()
                    }
                ))
                .font(.system(size: 11))

                Button {
                    let panel = NSOpenPanel()
                    panel.allowedContentTypes = [.commaSeparatedText, .plainText]
                    panel.allowsMultipleSelection = false
                    panel.canChooseDirectories = false
                    if panel.runModal() == .OK, let url = panel.url {
                        store.importApplePasswordsCSV(from: url)
                    }
                } label: {
                    Label("Import Apple Passwords CSV…", systemImage: "square.and.arrow.down")
                        .frame(maxWidth: .infinity)
                }
                .controlSize(.small)
            }
            .padding(14)
        }
        .frame(width: 320)
        .frame(maxHeight: 460)
    }
}

// MARK: - WebExtensions Manager Popover

struct BrowserExtensionsPopoverView: View {
    let store: BrowserStore
    let windowProvider: () -> NSWindow?

    init(store: BrowserStore, windowProvider: @escaping () -> NSWindow?) {
        self.store = store
        self.windowProvider = windowProvider
    }

    @State private var installError: String?

    var body: some View {
        let host = store.extensionHost
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Label("WebExtensions (\(store.currentRuntime.name))", systemImage: "puzzlepiece.extension")
                        .font(.system(size: 13, weight: .semibold))
                    Spacer()
                }

                Text("Load MV3 / MV2 WebExtensions via native WebKit (`WKWebExtensionController`). Extensions are isolated per profile.")
                    .font(.system(size: 10.5))
                    .foregroundStyle(.secondary)

                HStack(spacing: 8) {
                    Button {
                        pickAndInstall(allowDirectories: true, copyManaged: false)
                    } label: {
                        Label("Load Unpacked…", systemImage: "folder")
                    }
                    .controlSize(.small)

                    Button {
                        pickAndInstall(allowDirectories: false, copyManaged: true)
                    } label: {
                        Label("Install .zip / .appex…", systemImage: "plus.app")
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                }

                if let err = installError ?? host.lastError {
                    Text(err)
                        .font(.system(size: 11))
                        .foregroundStyle(.red)
                }

                Divider()

                if host.toolbarItems.isEmpty {
                    Text("No extensions installed in this profile yet.")
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                        .padding(.vertical, 8)
                } else {
                    ForEach(host.toolbarItems) { item in
                        VStack(alignment: .leading, spacing: 6) {
                            HStack(spacing: 8) {
                                if let icon = item.icon {
                                    Image(nsImage: icon)
                                        .resizable()
                                        .aspectRatio(contentMode: .fit)
                                        .frame(width: 22, height: 22)
                                        .clipShape(RoundedRectangle(cornerRadius: 5))
                                } else {
                                    Image(systemName: "puzzlepiece.extension.fill")
                                        .font(.system(size: 16))
                                        .foregroundStyle(.secondary)
                                        .frame(width: 22, height: 22)
                                }
                                VStack(alignment: .leading, spacing: 1) {
                                    HStack(spacing: 4) {
                                        Text(item.displayName)
                                            .font(.system(size: 12, weight: .semibold))
                                            .lineLimit(1)
                                        if !item.version.isEmpty {
                                            Text("v\(item.version)")
                                                .font(.system(size: 10))
                                                .foregroundStyle(.secondary)
                                        }
                                    }
                                    if !item.description.isEmpty {
                                        Text(item.description)
                                            .font(.system(size: 10.5))
                                            .foregroundStyle(.secondary)
                                            .lineLimit(2)
                                    }
                                }
                                Spacer()
                                Toggle("", isOn: Binding(
                                    get: { item.isEnabled },
                                    set: { next in
                                        Task { await host.setEnabled(next, for: item.id) }
                                    }
                                ))
                                .labelsHidden()
                                .toggleStyle(.switch)
                                .controlSize(.mini)
                            }

                            HStack(spacing: 8) {
                                if item.isLoaded {
                                    Button("Run Action") {
                                        host.performAction(for: item.id)
                                    }
                                    .controlSize(.mini)
                                }
                                if item.hasOptionsPage {
                                    Button("Options") {
                                        host.openOptionsPage(for: item.id)
                                    }
                                    .controlSize(.mini)
                                }
                                if item.isLoaded {
                                    Button(item.grantedHosts.isEmpty ? "Grant Site Access" : "Revoke Site Access") {
                                        if item.grantedHosts.isEmpty {
                                            host.grantAllRequestedAccess(for: item.id)
                                        } else {
                                            host.revokeAllHostAccess(for: item.id)
                                        }
                                    }
                                    .controlSize(.mini)
                                }
                                Spacer()
                                Button("Remove", role: .destructive) {
                                    host.removeExtension(id: item.id)
                                }
                                .controlSize(.mini)
                            }

                            Toggle("Allow in Private Tabs", isOn: Binding(
                                get: { item.allowInPrivate },
                                set: { host.setAllowInPrivate($0, for: item.id) }
                            ))
                            .font(.system(size: 10.5))

                            if !item.errors.isEmpty {
                                Text(item.errors.joined(separator: "\n"))
                                    .font(.system(size: 10))
                                    .foregroundStyle(.red)
                                    .lineLimit(3)
                            }
                        }
                        .padding(8)
                        .background(RoundedRectangle(cornerRadius: 8).fill(Color.primary.opacity(0.04)))
                    }
                }
            }
            .padding(14)
        }
        .frame(width: 360)
        .frame(maxHeight: 480)
    }

    private func pickAndInstall(allowDirectories: Bool, copyManaged: Bool) {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = allowDirectories
        panel.canChooseFiles = !allowDirectories
        panel.allowsMultipleSelection = false
        panel.prompt = allowDirectories ? "Load Extension" : "Install Extension"
        if !allowDirectories {
            var types: [UTType] = [.zip]
            if let appex = UTType(filenameExtension: "appex") { types.append(appex) }
            panel.allowedContentTypes = types
        }

        Task { @MainActor in
            let response: NSApplication.ModalResponse
            if let window = windowProvider() {
                response = await panel.beginSheetModal(for: window)
            } else {
                response = panel.runModal()
            }
            guard response == .OK, let url = panel.url else { return }
            let result = await store.extensionHost.installExtension(from: url, copyIntoManagedStorage: copyManaged)
            switch result {
            case .success(let rec):
                installError = nil
                store.showToast("Installed extension \(rec.displayName)", tone: .success)
            case .failure(let err):
                installError = err.localizedDescription
            }
        }
    }
}

// MARK: - Site Security, Certificate Inspector & Per-Site Permissions Popover

struct BrowserSiteSecurityPopover: View {
    let store: BrowserStore
    let tab: BrowserTabSession
    @Binding var isPresented: Bool

    var body: some View {
        let host = BrowserPageGuard.normalizeHost(tab.urlString) ?? ""
        let sec = tab.connectionSecurity
        let idn = tab.hostSecurityDisplay

        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 8) {
                    Image(systemName: sec.isWarning || idn.isSuspiciousIDN ? "exclamationmark.triangle.fill" : "lock.fill")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(sec.isWarning || idn.isSuspiciousIDN ? .orange : .green)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(sec.label)
                            .font(.system(size: 12.5, weight: .semibold))
                        if !host.isEmpty {
                            Text(idn.isSuspiciousIDN ? idn.displayHost : host)
                                .font(.system(size: 10.5).monospaced())
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                    }
                    Spacer()
                }

                if let warning = idn.warningReason {
                    HStack(alignment: .top, spacing: 6) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(.orange)
                        Text(warning)
                            .font(.system(size: 10.5))
                            .foregroundStyle(.orange)
                    }
                    .padding(7)
                    .background(RoundedRectangle(cornerRadius: 6).fill(Color.orange.opacity(0.12)))
                }

                if let cert = tab.certificateSummary {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("TLS Certificate")
                            .font(.system(size: 10.5, weight: .semibold))
                            .foregroundStyle(.secondary)
                        Text("Issued to: \(cert.subject)")
                            .font(.system(size: 11))
                            .lineLimit(1)
                        if !cert.issuer.isEmpty {
                            Text("Issued by: \(cert.issuer)")
                                .font(.system(size: 10.5))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                        if let until = cert.validUntil {
                            Text("Expires \(until.formatted(date: .abbreviated, time: .omitted)) · \(cert.chainCount) cert\(cert.chainCount == 1 ? "" : "s") in chain")
                                .font(.system(size: 10))
                                .foregroundStyle(.secondary)
                        }
                        Button("Show System Certificate…") {
                            isPresented = false
                            tab.showSystemCertificatePanel()
                        }
                        .controlSize(.small)
                        .padding(.top, 2)
                    }
                    .padding(8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 7).fill(Color.primary.opacity(0.04)))
                }

                if !host.isEmpty {
                    Divider()

                    VStack(alignment: .leading, spacing: 6) {
                        Text("Site Controls (\(host))")
                            .font(.system(size: 10.5, weight: .semibold))
                            .foregroundStyle(.secondary)

                        Toggle("Lockdown Mode for this site", isOn: Binding(
                            get: { store.isLockdownActive(for: tab.urlString) },
                            set: { _ in store.toggleLockdown(forHost: host) }
                        ))
                        .font(.system(size: 11.5))

                        Toggle("Allow JavaScript", isOn: Binding(
                            get: { store.isJavaScriptAllowed(for: tab.urlString) },
                            set: { _ in store.toggleJavaScript(forHost: host) }
                        ))
                        .font(.system(size: 11.5))
                    }

                    Divider()

                    VStack(alignment: .leading, spacing: 6) {
                        Text("Permissions")
                            .font(.system(size: 10.5, weight: .semibold))
                            .foregroundStyle(.secondary)

                        ForEach(BrowserPermissionKind.allCases) { kind in
                            HStack {
                                Label(kind.label, systemImage: kind.icon)
                                    .font(.system(size: 11.5))
                                Spacer()
                                Picker("", selection: Binding(
                                    get: { store.sitePermission(forHost: host, kind: kind) },
                                    set: { store.setSitePermission(host: host, kind: kind, setting: $0) }
                                )) {
                                    ForEach(BrowserPermissionSetting.allCases) { opt in
                                        Text(opt.label).tag(opt)
                                    }
                                }
                                .labelsHidden()
                                .frame(width: 82)
                                .controlSize(.small)
                            }
                        }
                    }
                }
            }
            .padding(14)
        }
        .frame(width: 316)
        .frame(maxHeight: 430)
    }
}

// MARK: - Wipr / uBlock-Grade Shield, Filter Lists & Browser Controls Popover

struct BrowserShieldPopover: View {
    enum Tab: String, CaseIterable, Identifiable {
        case overview = "Protection"
        case security = "Security"
        case lists = "Lists"
        case custom = "Custom"
        var id: String { rawValue }
    }

    let store: BrowserStore
    let tab: BrowserTabSession?
    @Binding var isPresented: Bool

    init(store: BrowserStore, tab: BrowserTabSession?, isPresented: Binding<Bool>) {
        self.store = store
        self.tab = tab
        self._isPresented = isPresented
    }

    @State private var selectedTab: Tab = .overview
    @State private var customListName = ""
    @State private var customListURL = ""
    @State private var customListCategory: BrowserAdBlockCategory = .ads
    @State private var addListError: String?
    @State private var customRulesDraft = ""
    @State private var didSeedDraft = false
    @State private var proxyMode: BrowserProxyMode = .none
    @State private var proxyHost = ""
    @State private var proxyPort = "1080"
    @State private var proxyApplyPrivate = true

    private var currentHost: String? {
        tab.flatMap { BrowserPageGuard.normalizeHost($0.urlString) }
    }

    private var isProtectedOnCurrentPage: Bool {
        store.isAdBlockActive(for: tab?.urlString ?? "")
    }

    var body: some View {
        let engine = store.adBlockEngine
        VStack(alignment: .leading, spacing: 10) {
            // Header + Live Engine Summary
            HStack(alignment: .center, spacing: 8) {
                Image(systemName: isProtectedOnCurrentPage ? "shield.lefthalf.filled" : "shield.slash")
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(isProtectedOnCurrentPage ? Color.accentColor : Color.secondary)

                VStack(alignment: .leading, spacing: 1) {
                    Text(statusTitle)
                        .font(.system(size: 13, weight: .semibold))
                        .lineLimit(1)
                    Text(statusSubtitle(engine: engine))
                        .font(.system(size: 10.5))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }

                Spacer()

                if engine.isCompiling || engine.isUpdating {
                    ProgressView()
                        .controlSize(.small)
                }
            }

            Picker("", selection: $selectedTab) {
                ForEach(Tab.allCases) { item in
                    Text(item.rawValue).tag(item)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .controlSize(.small)

            Divider()

            switch selectedTab {
            case .overview:
                overviewSection(engine: engine)
            case .security:
                securitySection()
            case .lists:
                filterListsSection(engine: engine)
            case .custom:
                customRulesSection()
            }
        }
        .padding(14)
        .frame(width: 356)
        .onAppear {
            if !didSeedDraft {
                customRulesDraft = store.adBlockConfig.customRules
                let p = store.currentRuntime.proxyConfig
                proxyMode = p.mode
                proxyHost = p.host
                proxyPort = String(p.port)
                proxyApplyPrivate = p.applyToPrivateTabs
                didSeedDraft = true
            }
        }
    }

    @ViewBuilder
    private func securitySection() -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 9) {
                Text("WebKit Hardening")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(.secondary)

                Text("Known-host HTTPS upgrades and Fraudulent Website Warnings are always on.")
                    .font(.system(size: 10))
                    .foregroundStyle(.secondary)

                Toggle("Strict HTTPS-Only Mode", isOn: Binding(
                    get: { store.securityConfig.httpsOnlyMode },
                    set: {
                        store.securityConfig.httpsOnlyMode = $0
                        store.scheduleSave()
                    }
                ))
                .font(.system(size: 11.5))

                Toggle("Lockdown Mode (Global Default)", isOn: Binding(
                    get: { store.securityConfig.lockdownModeEnabled },
                    set: {
                        store.securityConfig.lockdownModeEnabled = $0
                        store.scheduleSave()
                        tab?.reload()
                    }
                ))
                .font(.system(size: 11.5))

                Toggle("Strip URL Tracking Parameters", isOn: Binding(
                    get: { store.securityConfig.stripTrackingParameters },
                    set: {
                        store.securityConfig.stripTrackingParameters = $0
                        store.scheduleSave()
                    }
                ))
                .font(.system(size: 11.5))

                Toggle("Confirm Downloads & Warn on Installers", isOn: Binding(
                    get: { store.securityConfig.confirmDownloads },
                    set: {
                        store.securityConfig.confirmDownloads = $0
                        store.scheduleSave()
                    }
                ))
                .font(.system(size: 11.5))

                Toggle("Block Top-Level data: Pages", isOn: Binding(
                    get: { store.securityConfig.blockTopLevelDataNavigations },
                    set: {
                        store.securityConfig.blockTopLevelDataNavigations = $0
                        store.scheduleSave()
                    }
                ))
                .font(.system(size: 11.5))

                Toggle("Require Touch ID for Keychain AutoFill", isOn: Binding(
                    get: { store.securityConfig.requireTouchIDForAutofill },
                    set: {
                        store.securityConfig.requireTouchIDForAutofill = $0
                        store.scheduleSave()
                    }
                ))
                .font(.system(size: 11.5))

                Divider()

                VStack(alignment: .leading, spacing: 6) {
                    Text("Profile Proxy (\(store.currentRuntime.name))")
                        .font(.system(size: 10.5, weight: .semibold))
                        .foregroundStyle(.secondary)

                    Picker("Proxy Type", selection: $proxyMode) {
                        ForEach(BrowserProxyMode.allCases) { mode in
                            Text(mode.label).tag(mode)
                        }
                    }
                    .controlSize(.small)

                    if proxyMode != .none {
                        HStack(spacing: 6) {
                            TextField("Host (e.g. 127.0.0.1)", text: $proxyHost)
                                .textFieldStyle(.roundedBorder)
                                .font(.system(size: 11))
                            TextField("Port", text: $proxyPort)
                                .textFieldStyle(.roundedBorder)
                                .font(.system(size: 11))
                                .frame(width: 68)
                        }
                        Toggle("Also route Private Tabs through this proxy", isOn: $proxyApplyPrivate)
                            .font(.system(size: 10.5))
                    }

                    HStack {
                        Spacer()
                        Button("Apply Proxy") {
                            let port = Int(proxyPort.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 1080
                            let cfg = BrowserProxyConfig(
                                mode: proxyMode,
                                host: proxyHost.trimmingCharacters(in: .whitespacesAndNewlines),
                                port: min(65535, max(1, port)),
                                applyToPrivateTabs: proxyApplyPrivate
                            )
                            store.updateProxyConfig(cfg)
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.small)
                    }
                }
            }
        }
        .frame(maxHeight: 420)
    }

    private var statusTitle: String {
        if !store.adBlockEnabled { return "Ad-Blocking Off" }
        if let host = currentHost {
            return isProtectedOnCurrentPage ? "Shields Up · \(host)" : "Shields Paused · \(host)"
        }
        return "Shields Up"
    }

    private func statusSubtitle(engine: BrowserAdBlockEngine) -> String {
        if engine.isUpdating { return "Updating upstream filter lists…" }
        if engine.isCompiling { return "Compiling WebKit rule lists…" }
        if !store.adBlockEnabled { return "Turn on to block ads, trackers, and annoyances" }
        let rules = engine.stats.totalActiveRules
        let hits = tab?.adBlockInterventionsCount ?? 0
        if hits > 0 {
            return "\(rules) active rules (\(engine.compiledChunkCount) lists) · \(hits) scriptlet/cosmetic hits"
        }
        return "\(rules) active rules across \(engine.compiledChunkCount) WebKit lists"
    }

    // MARK: Overview Tab

    @ViewBuilder
    private func overviewSection(engine: BrowserAdBlockEngine) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 9) {
                Toggle("Block Ads, Trackers & Annoyances", isOn: Binding(
                    get: { store.adBlockEnabled },
                    set: { store.setAdBlockEnabled($0) }
                ))
                .font(.system(size: 12, weight: .medium))

                if let host = currentHost, store.adBlockEnabled {
                    Toggle("Protect \(host)", isOn: Binding(
                        get: { isProtectedOnCurrentPage },
                        set: { _ in store.toggleAdBlock(forHost: host) }
                    ))
                    .font(.system(size: 12))
                }

                if store.adBlockEnabled {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Protection Layers")
                            .font(.system(size: 10.5, weight: .semibold))
                            .foregroundStyle(.secondary)
                            .padding(.top, 2)

                        ForEach(BrowserAdBlockCategory.allCases) { category in
                            Toggle(isOn: Binding(
                                get: { store.adBlockConfig.isCategoryEnabled(category) },
                                set: { store.setAdBlockCategory(category, enabled: $0) }
                            )) {
                                HStack(spacing: 6) {
                                    Image(systemName: category.icon)
                                        .font(.system(size: 10.5))
                                        .foregroundStyle(.secondary)
                                        .frame(width: 14)
                                    VStack(alignment: .leading, spacing: 0.5) {
                                        Text(category.label)
                                            .font(.system(size: 11.5))
                                        Text(category.summary)
                                            .font(.system(size: 10))
                                            .foregroundStyle(.secondary)
                                            .lineLimit(1)
                                    }
                                }
                            }
                            .toggleStyle(.checkbox)
                        }

                        Toggle(isOn: Binding(
                            get: { store.adBlockConfig.youtubeAdShieldEnabled },
                            set: { store.setYouTubeAdShieldEnabled($0) }
                        )) {
                            HStack(spacing: 6) {
                                Image(systemName: "play.rectangle.fill")
                                    .font(.system(size: 10.5))
                                    .foregroundStyle(.secondary)
                                    .frame(width: 14)
                                VStack(alignment: .leading, spacing: 0.5) {
                                    Text("YouTube Ad Shield")
                                        .font(.system(size: 11.5))
                                    Text("Prunes playerAds JSON, dismisses enforcement & skips residual ads")
                                        .font(.system(size: 10))
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                }
                            }
                        }
                        .toggleStyle(.checkbox)
                    }
                    .padding(8)
                    .background(RoundedRectangle(cornerRadius: 8).fill(Color.primary.opacity(0.04)))

                    if let err = engine.lastError {
                        Text(err)
                            .font(.system(size: 10))
                            .foregroundStyle(.orange)
                            .lineLimit(2)
                    }
                }

                Divider()

                Toggle("Offer Keychain Password AutoFill", isOn: Binding(
                    get: { store.autofillEnabled },
                    set: {
                        store.autofillEnabled = $0
                        store.scheduleSave()
                    }
                ))
                .font(.system(size: 12))

                Toggle("Open Vesper links in Browser", isOn: Binding(
                    get: { store.openExternalLinksInBrowser },
                    set: {
                        store.openExternalLinksInBrowser = $0
                        store.scheduleSave()
                    }
                ))
                .font(.system(size: 12))
                Text("Hold ⌥ while clicking any link to open it in Safari.")
                    .font(.system(size: 10))
                    .foregroundStyle(.secondary)

                Divider()

                VStack(alignment: .leading, spacing: 6) {
                    Text("Display & Compact Layout")
                        .font(.system(size: 10.5, weight: .semibold))
                        .foregroundStyle(.secondary)

                    HStack {
                        Text("Default page zoom")
                            .font(.system(size: 12))
                        Spacer()
                        Picker("", selection: Binding(
                            get: { store.layoutConfig.defaultZoom },
                            set: { store.setDefaultZoom($0) }
                        )) {
                            ForEach(BrowserLayoutConfig.presetZooms, id: \.self) { level in
                                Text("\(Int((level * 100).rounded()))%").tag(level)
                            }
                        }
                        .labelsHidden()
                        .controlSize(.small)
                        .frame(width: 90)
                    }

                    Toggle("Auto-hide address bar", isOn: Binding(
                        get: { store.layoutConfig.autoHideOmnibox },
                        set: { store.setAutoHideOmnibox($0) }
                    ))
                    .font(.system(size: 12))

                    Toggle("Hover-peek sidebar when collapsed", isOn: Binding(
                        get: { store.layoutConfig.hoverPeekSidebar },
                        set: { store.setHoverPeekSidebar($0) }
                    ))
                    .font(.system(size: 12))

                    Toggle("Focus Mode (⌘⇧F)", isOn: Binding(
                        get: { store.isFocusMode },
                        set: { if store.isFocusMode != $0 { store.toggleFocusMode() } }
                    ))
                    .font(.system(size: 12))
                }

                Divider()

                HStack {
                    Text("Search engine")
                        .font(.system(size: 12))
                    Spacer()
                    Picker("", selection: Binding(
                        get: { store.searchEngine },
                        set: {
                            store.searchEngine = $0
                            store.scheduleSave()
                        }
                    )) {
                        ForEach(BrowserSearchEngine.allCases) { engine in
                            Text(engine.label).tag(engine)
                        }
                    }
                    .labelsHidden()
                    .frame(width: 130)
                    .controlSize(.small)
                }

                Divider()

                HStack {
                    Button("Clear \(store.currentRuntime.name) Cookies & Cache", role: .destructive) {
                        isPresented = false
                        Task { await store.clearBrowsingData() }
                    }
                    .controlSize(.small)
                    Spacer()
                }
            }
        }
        .frame(maxHeight: 420)
    }

    // MARK: Filter Lists Tab

    @ViewBuilder
    private func filterListsSection(engine: BrowserAdBlockEngine) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Toggle("Auto-update daily", isOn: Binding(
                    get: { store.adBlockConfig.autoUpdateEnabled },
                    set: { store.setAdBlockAutoUpdateEnabled($0) }
                ))
                .font(.system(size: 11.5))

                Spacer()

                Button {
                    Task { await store.refreshAdBlockLists(silent: false) }
                } label: {
                    Label(engine.isUpdating ? "Updating…" : "Update Lists", systemImage: "arrow.triangle.2.circlepath")
                        .font(.system(size: 11))
                }
                .controlSize(.small)
                .disabled(engine.isUpdating)
            }

            if let updated = store.adBlockConfig.lastUpdatedAt {
                Text("Last upstream refresh \(updated.formatted(.relative(presentation: .named))) · Bundled starter lists always active.")
                    .font(.system(size: 10))
                    .foregroundStyle(.secondary)
            } else {
                Text("Using bundled offline starter lists. Click Update Lists to pull full EasyList, EasyPrivacy, Fanboy & uBlock lists.")
                    .font(.system(size: 10))
                    .foregroundStyle(.secondary)
            }

            ScrollView {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(store.adBlockConfig.subscriptions) { sub in
                        HStack(alignment: .top, spacing: 6) {
                            Toggle("", isOn: Binding(
                                get: { sub.isEnabled },
                                set: { store.setFilterListEnabled(id: sub.id, enabled: $0) }
                            ))
                            .labelsHidden()
                            .toggleStyle(.checkbox)
                            .padding(.top, 1)

                            VStack(alignment: .leading, spacing: 1.5) {
                                HStack(spacing: 5) {
                                    Text(sub.name)
                                        .font(.system(size: 11.5, weight: .medium))
                                        .lineLimit(1)
                                    Text(sub.category.rawValue)
                                        .font(.system(size: 9.5))
                                        .foregroundStyle(.secondary)
                                        .padding(.horizontal, 4)
                                        .padding(.vertical, 0.5)
                                        .background(Capsule().fill(Color.primary.opacity(0.06)))
                                }
                                if let err = sub.lastError, !err.isEmpty {
                                    Text(err)
                                        .font(.system(size: 10))
                                        .foregroundStyle(.red)
                                        .lineLimit(1)
                                } else if sub.ruleCount > 0 {
                                    Text("\(sub.ruleCount.formatted()) lines cached")
                                        .font(.system(size: 10))
                                        .foregroundStyle(.secondary)
                                } else {
                                    Text(sub.url)
                                        .font(.system(size: 9.5))
                                        .foregroundStyle(.tertiary)
                                        .lineLimit(1)
                                        .truncationMode(.middle)
                                }
                            }

                            Spacer(minLength: 4)

                            if !sub.isBuiltIn {
                                Button(role: .destructive) {
                                    store.removeCustomFilterList(id: sub.id)
                                } label: {
                                    Image(systemName: "trash")
                                        .font(.system(size: 10.5))
                                }
                                .buttonStyle(.plain)
                                .foregroundStyle(.secondary)
                            }
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 5)
                        .background(RoundedRectangle(cornerRadius: 6).fill(Color.primary.opacity(0.035)))
                    }
                }
            }
            .frame(maxHeight: 215)

            Divider()

            VStack(alignment: .leading, spacing: 5) {
                Text("Add Custom Filter List (ABP / uBO / Hosts)")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(.secondary)
                HStack(spacing: 6) {
                    TextField("Name (optional)", text: $customListName)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 11))
                    Picker("", selection: $customListCategory) {
                        ForEach(BrowserAdBlockCategory.allCases) { cat in
                            Text(cat.label).tag(cat)
                        }
                    }
                    .labelsHidden()
                    .frame(width: 118)
                    .controlSize(.small)
                }
                HStack(spacing: 6) {
                    TextField("https://example.com/filters.txt", text: $customListURL)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 11))
                    Button("Add") {
                        let err = store.addCustomFilterList(
                            name: customListName,
                            urlString: customListURL,
                            category: customListCategory
                        )
                        addListError = err
                        if err == nil {
                            customListName = ""
                            customListURL = ""
                        }
                    }
                    .controlSize(.small)
                    .disabled(customListURL.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
                if let addListError {
                    Text(addListError)
                        .font(.system(size: 10))
                        .foregroundStyle(.red)
                }
            }
        }
    }

    // MARK: Custom Rules Tab

    @ViewBuilder
    private func customRulesSection() -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Supports ABP/uBO network rules, CSS hiding (`##.ad`), extended CSS (`:has-text()`, `:upward()`, `:style()`), and scriptlets (`##+js(...)`).")
                .font(.system(size: 10))
                .foregroundStyle(.secondary)

            TextEditor(text: $customRulesDraft)
                .font(.system(size: 11, design: .monospaced))
                .frame(height: 190)
                .overlay(
                    RoundedRectangle(cornerRadius: 6)
                        .stroke(Color.primary.opacity(0.14), lineWidth: 1)
                )

            HStack {
                Button("Clear", role: .destructive) {
                    customRulesDraft = ""
                    store.updateCustomAdBlockRules("")
                }
                .controlSize(.small)
                .disabled(customRulesDraft.isEmpty && store.adBlockConfig.customRules.isEmpty)

                Spacer()

                Button("Apply Rules") {
                    store.updateCustomAdBlockRules(customRulesDraft)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
                .disabled(customRulesDraft == store.adBlockConfig.customRules)
            }
        }
    }
}

// MARK: - Auto Dark Mode Popover (Noir / Dark Reader Style)

struct BrowserDarkModePopover: View {
    let store: BrowserStore
    let tab: BrowserTabSession

    private var currentHost: String? {
        BrowserPageGuard.normalizeHost(tab.urlString)
    }

    private var siteOverride: BrowserDarkModeSiteOverride {
        store.darkModeSiteOverride(for: tab.urlString)
    }

    private var statusBadge: (label: String, color: Color) {
        switch tab.darkModeStatus {
        case .applied:
            return ("Active", .accentColor)
        case .skippedNative:
            return ("Native Dark", .green)
        case .inactive:
            if siteOverride == .off {
                return ("Off for Site", .secondary)
            }
            return ("Off", .secondary)
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 11) {
            // Header + Live Page Status
            HStack(alignment: .center, spacing: 8) {
                Image(systemName: tab.darkModeStatus == .applied ? "moon.stars.fill" : "moon.stars")
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(tab.darkModeStatus == .applied ? Color.accentColor : Color.secondary)

                VStack(alignment: .leading, spacing: 1) {
                    Text("Auto Dark Mode")
                        .font(.system(size: 13, weight: .semibold))
                    Text(currentHost ?? "Current page")
                        .font(.system(size: 10.5))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }

                Spacer()

                Text(statusBadge.label)
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(statusBadge.color)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(Capsule().fill(statusBadge.color.opacity(0.14)))
            }

            if let host = currentHost {
                VStack(alignment: .leading, spacing: 4) {
                    Text("This Site")
                        .font(.system(size: 10.5, weight: .semibold))
                        .foregroundStyle(.secondary)

                    Picker("", selection: Binding(
                        get: { siteOverride },
                        set: { store.setDarkModeSiteOverride($0, forHost: host) }
                    )) {
                        ForEach(BrowserDarkModeSiteOverride.allCases) { option in
                            Text(option.label).tag(option)
                        }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .controlSize(.small)

                    if tab.darkModeStatus == .skippedNative && siteOverride == .inherit {
                        Text("Skipped because this site already renders in dark mode. Choose Force Dark to override.")
                            .font(.system(size: 10))
                            .foregroundStyle(.secondary)
                    }
                }

                Divider()
            }

            // Global Mode
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text("Global Mode")
                        .font(.system(size: 10.5, weight: .semibold))
                        .foregroundStyle(.secondary)
                    Spacer()
                    Text(store.darkModeConfig.mode.summary)
                        .font(.system(size: 10))
                        .foregroundStyle(.tertiary)
                }

                Picker("", selection: Binding(
                    get: { store.darkModeConfig.mode },
                    set: { store.setDarkModeMode($0) }
                )) {
                    ForEach(BrowserDarkModeMode.allCases) { mode in
                        Text(mode.label).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .controlSize(.small)
            }

            // Theme Swatches
            VStack(alignment: .leading, spacing: 5) {
                Text("Theme")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(.secondary)

                HStack(spacing: 6) {
                    ForEach(BrowserDarkModeTheme.allCases) { item in
                        let selected = store.darkModeConfig.theme == item
                        Button {
                            store.setDarkModeTheme(item)
                        } label: {
                            VStack(spacing: 4) {
                                RoundedRectangle(cornerRadius: 5)
                                    .fill(Color(hex: item.backgroundHex) ?? .black)
                                    .frame(height: 22)
                                    .overlay(
                                        RoundedRectangle(cornerRadius: 5)
                                            .stroke(
                                                selected ? Color.accentColor : (Color(hex: item.swatchBorderHex) ?? .gray),
                                                lineWidth: selected ? 1.8 : 1
                                            )
                                    )
                                Text(item.label)
                                    .font(.system(size: 10, weight: selected ? .semibold : .regular))
                                    .foregroundStyle(selected ? .primary : .secondary)
                            }
                            .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.plain)
                    }
                }
            }

            Divider()

            // Smart Options
            VStack(alignment: .leading, spacing: 6) {
                Toggle("Respect Native Dark Mode", isOn: Binding(
                    get: { store.darkModeConfig.respectNativeDarkMode },
                    set: { store.setDarkModeRespectNative($0) }
                ))
                .font(.system(size: 11.5))

                Toggle("Dim Images & Media", isOn: Binding(
                    get: { store.darkModeConfig.dimImages },
                    set: { store.setDarkModeDimImages($0) }
                ))
                .font(.system(size: 11.5))
            }

            // Brightness & Contrast Fine-Tuning
            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text("Fine-Tune")
                        .font(.system(size: 10.5, weight: .semibold))
                        .foregroundStyle(.secondary)
                    Spacer()
                    if store.darkModeConfig.hasCustomAdjustments {
                        Button("Reset") {
                            store.resetDarkModeAdjustments()
                        }
                        .buttonStyle(.plain)
                        .font(.system(size: 10.5, weight: .medium))
                        .foregroundStyle(Color.accentColor)
                    }
                }

                HStack(spacing: 8) {
                    Text("Brightness")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .frame(width: 64, alignment: .leading)
                    Slider(
                        value: Binding(
                            get: { store.darkModeConfig.brightness },
                            set: { store.setDarkModeBrightness($0) }
                        ),
                        in: BrowserDarkModeConfig.minBrightness...BrowserDarkModeConfig.maxBrightness,
                        step: 0.05
                    )
                    .controlSize(.small)
                    Text("\(Int((store.darkModeConfig.brightness * 100).rounded()))%")
                        .font(.system(size: 10.5).monospacedDigit())
                        .foregroundStyle(.secondary)
                        .frame(width: 34, alignment: .trailing)
                }

                HStack(spacing: 8) {
                    Text("Contrast")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .frame(width: 64, alignment: .leading)
                    Slider(
                        value: Binding(
                            get: { store.darkModeConfig.contrast },
                            set: { store.setDarkModeContrast($0) }
                        ),
                        in: BrowserDarkModeConfig.minContrast...BrowserDarkModeConfig.maxContrast,
                        step: 0.05
                    )
                    .controlSize(.small)
                    Text("\(Int((store.darkModeConfig.contrast * 100).rounded()))%")
                        .font(.system(size: 10.5).monospacedDigit())
                        .foregroundStyle(.secondary)
                        .frame(width: 34, alignment: .trailing)
                }
            }
        }
        .padding(14)
        .frame(width: 304)
    }
}

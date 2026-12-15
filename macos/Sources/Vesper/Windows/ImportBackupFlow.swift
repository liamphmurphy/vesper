import AppKit
import Observation
import SwiftUI
import UniformTypeIdentifiers
import VesperCore

/// File › Import Backup…: pick a .zip or .vesper.enc, inspect it with `vesper app-import -inspect`,
/// prompt for the backup password if encrypted, ask which secrets key to use (or to drop the
/// secrets), then stop the stack, run the import into the data directory and start the stack again.
/// Progress and errors show in a sheet (desktop main.ts `vesper:import-backup`, stack.ts).
@MainActor
final class ImportBackupFlow {
    private weak var aux: AuxWindows?
    private var window: NSWindow?
    private var parent: NSWindow?
    private var model: ImportModel?

    init(aux: AuxWindows) { self.aux = aux }

    func start() {
        guard let aux, let app = aux.app else { return }
        if window != nil { window?.makeKeyAndOrderFront(nil); return }
        // A remote server profile imports through the server's migrate API; otherwise the local stack is needed.
        let remote = app.isUsingRemoteProfile ? app.connection : nil
        let stack = app.stack
        if remote == nil, stack == nil {
            Self.alert("Import isn't available here", "Importing a backup needs the local Vesper stack, which isn't running in this session.")
            return
        }
        guard let resources = BundledResources.locate().flatMap({ BundledResources.resolve(baseDir: $0) }) else {
            Self.alert("Import isn't available", "The bundled Vesper runtime isn't available in this build.")
            return
        }
        NSApp.activate()
        let open = NSOpenPanel()
        open.title = "Import Vesper Backup"
        open.message = "Choose a Vesper backup (.zip or .vesper.enc) to restore."
        open.prompt = "Choose"
        open.allowedContentTypes = [UTType.zip, UTType(filenameExtension: "enc")].compactMap { $0 }
        open.canChooseDirectories = false
        open.allowsMultipleSelection = false
        guard open.runModal() == .OK, let url = open.url else { return }
        present(archive: url, resources: resources, stack: stack, aux: aux, app: app, remote: remote)
    }

    /// Starts the flow on a known archive (the debug hook uses this to skip the open panel).
    func present(archive: URL, resources: BundledResources, stack: StackController?, aux: AuxWindows, app: AppModel, remote: Connection? = nil) {
        let model = ImportModel(archive: archive, resources: resources, stack: stack, app: app, aux: aux, remote: remote)
        model.finish = { [weak self] in self?.dismiss() }
        self.model = model
        let sheet = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 480, height: 360), styleMask: [.titled], backing: .buffered, defer: false)
        sheet.title = "Import Vesper Backup"
        sheet.isReleasedWhenClosed = false
        sheet.contentViewController = NSHostingController(rootView: ImportBackupView(model: model))
        window = sheet
        if let parent = NSApp.keyWindow ?? NSApp.mainWindow, parent.isVisible {
            self.parent = parent
            parent.beginSheet(sheet)
        } else {
            sheet.center()
            sheet.makeKeyAndOrderFront(nil)
        }
        Task { await model.inspect() }
    }

    /// VESPER_DEBUG only: waits for the review step, picks "import without secrets" and presses Import.
    func debugRun() {
        Task {
            for _ in 0..<60 where model?.phase != .review { try? await Task.sleep(for: .milliseconds(500)) }
            model?.choice = .drop
            await model?.runImport()
        }
    }

    private func dismiss() {
        guard let window else { return }
        if let parent, parent.sheets.contains(window) { parent.endSheet(window) }
        window.orderOut(nil)
        self.window = nil
        parent = nil
        model = nil
        // Close, Done and Cancel call this from inside the sheet's own SwiftUI action; freeing its
        // hosting controller or the sheet there is a use-after-free. Let them go on the next
        // main-queue turn.
        DispatchQueue.main.async { window.contentViewController = nil }
    }

    static func alert(_ title: String, _ detail: String) {
        NSApp.activate()
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = detail
        alert.runModal()
    }
}

@MainActor
@Observable
final class ImportModel {
    enum Phase: Equatable { case inspecting, password, review, working(String), failed(String), done }
    enum SecretsChoice { case useKey, drop }

    let archive: URL
    var phase: Phase = .inspecting
    var inspection: BackupInspection?
    var backupPassword = ""
    var passwordError: String?
    var choice: SecretsChoice = .useKey
    var keyText = ""
    var keyError: String?
    var handoverPassphrase = ""
    var handoverPassphraseConfirm = ""
    @ObservationIgnored var finish: () -> Void = {}
    @ObservationIgnored private let resources: BundledResources
    @ObservationIgnored private let stack: StackController?
    @ObservationIgnored private let remote: Connection?
    @ObservationIgnored private let dataDirectory: URL
    @ObservationIgnored private weak var app: AppModel?
    @ObservationIgnored private weak var aux: AuxWindows?

    /// Matches `MIN_PASSPHRASE_CHARS` in `vesper-dev`'s secrets envelope.
    static let minHandoverPassphraseLength = 12
    private static let archivePasswordEnv = "VESPER_IMPORT_BACKUP_PASSWORD"
    private static let archiveKeyEnv = "VESPER_IMPORT_ARCHIVE_KEY"
    private static let handoverPassphraseEnv = "VESPER_MIGRATE_HANDOVER_PASSPHRASE"

    init(archive: URL, resources: BundledResources, stack: StackController?, app: AppModel, aux: AuxWindows, remote: Connection? = nil) {
        self.archive = archive
        self.resources = resources
        self.stack = stack
        self.remote = remote
        self.dataDirectory = stack?.dataDirectory ?? app.dataDirectory
        self.app = app
        self.aux = aux
    }

    var isRemoteImport: Bool { remote != nil }

    /// Remote imports hand the archive's secrets key to the server inside a passphrase envelope.
    var needsHandoverPassphrase: Bool {
        isRemoteImport && inspection?.hasEncryptedSecrets == true && !(needsKeyChoice && choice == .drop)
    }

    var handoverPassphraseProblem: String? {
        guard needsHandoverPassphrase else { return nil }
        if handoverPassphrase.trimmingCharacters(in: .whitespacesAndNewlines).count < Self.minHandoverPassphraseLength {
            return "Use a passphrase of at least \(Self.minHandoverPassphraseLength) characters."
        }
        if handoverPassphrase != handoverPassphraseConfirm { return "The passphrases don't match." }
        return nil
    }

    var canImport: Bool { importPlan.canStartImport && handoverPassphraseProblem == nil }

    /// Whether the person has to say what to do with the archive's secrets.
    var needsKeyChoice: Bool {
        shImportNeedsKeyChoice(
            hasEncryptedSecrets: inspection?.hasEncryptedSecrets ?? false,
            matchesCurrentKey: inspection?.matchesCurrentKey ?? false
        )
    }

    var importPlan: ShImportPlan {
        shImportPlan(
            hasEncryptedSecrets: inspection?.hasEncryptedSecrets ?? false,
            matchesCurrentKey: inspection?.matchesCurrentKey ?? false,
            choice: choice == .useKey ? .useKey : .drop,
            keyText: keyText,
            isScratch: scratch
        )
    }

    private var scratch: Bool { AuxWindows.isScratchRun }

    private func apply(_ transition: ShImportTransition) {
        passwordError = transition.passwordError
        keyError = transition.keyError
        switch transition.phase {
        case .inspecting: phase = .inspecting
        case .password: phase = .password
        case .review: phase = .review
        case .working(let message): phase = .working(message)
        case .failed(let message): phase = .failed(message)
        case .done: phase = .done
        }
    }

    private func summary(for insp: BackupInspection) -> ShImportInspectionSummary {
        ShImportInspectionSummary(
            needsPassword: insp.needsPassword,
            hasEncryptedSecrets: insp.hasEncryptedSecrets,
            matchesCurrentKey: insp.matchesCurrentKey
        )
    }

    /// The key this Mac's stack uses (what `matchesCurrentKey` is measured against).
    private func currentKey() -> String? {
        let env = ProcessInfo.processInfo.environment
        if scratch { return env["VESPER_SCRATCH_SECRETS_KEY"] }
        return try? SecretsKeyStore(dataDirectory: dataDirectory).load()
    }

    func inspect() async {
        do {
            let pw = backupPassword.isEmpty ? nil : backupPassword
            let insp = try await BackupImport.inspect(
                vesperBin: resources.vesperBin, archive: archive.path, currentKey: currentKey(), backupPassword: pw
            )
            if !insp.needsPassword { inspection = insp }
            apply(shImportTransition(event: .inspectSucceeded(summary: summary(for: insp))))
        } catch {
            apply(shImportTransition(event: .inspectFailed(error: error.localizedDescription)))
        }
    }

    func unlock() async {
        let start = shImportTransition(event: .unlockRequested(password: backupPassword))
        apply(start)
        guard start.shouldRunUnlock else { return }
        do {
            let insp = try await BackupImport.inspect(
                vesperBin: resources.vesperBin, archive: archive.path, currentKey: currentKey(), backupPassword: backupPassword
            )
            if !insp.needsPassword { inspection = insp }
            apply(shImportTransition(event: .unlockSucceeded(summary: summary(for: insp))))
        } catch {
            apply(shImportTransition(event: .unlockFailed(error: error.localizedDescription)))
        }
    }

    func runImport() async {
        guard let app, inspection != nil else { return }
        keyError = nil
        let pw = backupPassword.isEmpty ? nil : backupPassword
        let plan = importPlan
        var key: String?
        if plan.needsKeyValidation {
            do { key = try SecretsKeyStore.validate(keyText) } catch {
                apply(shImportTransition(event: .keyValidationFailed))
                return
            }
            apply(shImportTransition(event: .keyCheckStarted))
            let check = try? await BackupImport.inspect(
                vesperBin: resources.vesperBin, archive: archive.path, currentKey: key, backupPassword: pw
            )
            guard check?.matchesCurrentKey == true else {
                apply(shImportTransition(event: .keyMismatch))
                return
            }
        } else if plan.useCurrentKey {
            key = currentKey()
        }
        if let remote {
            await runRemoteImport(remote: remote, key: key, dropSecrets: plan.dropSecrets, backupPassword: pw, app: app)
            return
        }
        guard let stack else { return }
        if await aux?.hasActiveRuns() == true, !confirmActiveRuns() { phase = .review; return }

        apply(shImportTransition(event: .stepStopping))
        await stack.stop()
        apply(shImportTransition(event: .stepImporting))
        do {
            try await BackupImport.run(
                vesperBin: resources.vesperBin, postgresBinDir: resources.postgresBinDir,
                dataDirectory: stack.dataDirectory.path, archive: archive.path, secretsKey: key, dropSecrets: plan.dropSecrets,
                backupPassword: pw
            )
        } catch {
            apply(shImportTransition(event: .stepRestarting))
            await stack.start()
            apply(shImportTransition(event: .importFailed(error: error.localizedDescription)))
            return
        }
        if let key, plan.saveKeyToKeychain {
            // The imported data is sealed with this key; the stack reads it from the Keychain on start.
            do { _ = try SecretsKeyStore(dataDirectory: stack.dataDirectory).save(key) } catch {
                apply(shImportTransition(event: .keychainSaveFailed(error: error.localizedDescription)))
                return
            }
        }
        apply(shImportTransition(event: .stepStarting))
        app.settings.reload()
        await stack.start()
        apply(shImportTransition(event: .importCompleted))
    }

    /// Streams the archive to the active remote server through `vesper migrate --from-archive`
    /// (the same begin/tables/handover/commit API as Move Instance). Credentials travel in the
    /// subprocess environment only, never argv; the local stack is left running.
    private func runRemoteImport(remote: Connection, key: String?, dropSecrets: Bool, backupPassword: String?, app: AppModel) async {
        var env = ProcessInfo.processInfo.environment
        env["VESPER_MIGRATE_TOKEN"] = remote.sessionToken
        var args = ["migrate", "--to", remote.baseURL.absoluteString, "--from-archive", archive.path, "--replace"]
        if let backupPassword {
            env[Self.archivePasswordEnv] = backupPassword
            args += ["--archive-password-env", Self.archivePasswordEnv]
        }
        if dropSecrets {
            args.append("--drop-secrets")
        } else if inspection?.hasEncryptedSecrets == true {
            guard let key else {
                apply(shImportTransition(event: .importFailed(error: "This backup's secrets key isn't available. Enter it, or import without secrets.")))
                return
            }
            env[Self.archiveKeyEnv] = key
            env[Self.handoverPassphraseEnv] = handoverPassphrase.trimmingCharacters(in: .whitespacesAndNewlines)
            args += ["--archive-key-env", Self.archiveKeyEnv, "--passphrase-env", Self.handoverPassphraseEnv]
        }
        apply(shImportTransition(event: .stepImporting))
        do {
            let out = try await ProcessRunner.run(executable: resources.vesperBin, arguments: args, environment: env, timeout: 60 * 60)
            guard out.status == 0 else {
                let message = shSetBackupImportExtractCliError(stdout: out.stdout, stderr: out.stderr, fallback: "The import failed (exit \(out.status)).")
                apply(shImportTransition(event: .importFailed(error: message)))
                return
            }
        } catch {
            apply(shImportTransition(event: .importFailed(error: error.localizedDescription)))
            return
        }
        app.settings.reload()
        apply(shImportTransition(event: .importCompleted))
    }

    private func confirmActiveRuns() -> Bool {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = "Runs are still working."
        alert.informativeText = "Importing a backup stops the local Vesper stack and replaces the current database and files."
        alert.addButton(withTitle: "Cancel")
        alert.addButton(withTitle: "Import Anyway")
        return alert.runModal() == .alertSecondButtonReturn
    }
}

struct ImportBackupView: View {
    @Bindable var model: ImportModel

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            switch model.phase {
            case .inspecting:
                progress("Reading the backup…")
            case .password:
                passwordPrompt
            case .review:
                review
            case .working(let text):
                progress(text)
            case .failed(let message):
                VStack(alignment: .leading, spacing: 10) {
                    Label("The import didn't finish", systemImage: "exclamationmark.triangle.fill").font(.headline).foregroundStyle(.orange)
                    Text(message).textSelection(.enabled).foregroundStyle(.secondary)
                    Spacer()
                    HStack { Spacer(); Button("Close") { model.finish() }.keyboardShortcut(.defaultAction) }
                }
            case .done:
                VStack(alignment: .leading, spacing: 10) {
                    Label("Backup imported", systemImage: "checkmark.circle.fill").font(.headline).foregroundStyle(.green)
                    Text("Vesper is running with the imported data.").foregroundStyle(.secondary)
                    Spacer()
                    HStack { Spacer(); Button("Done") { model.finish() }.keyboardShortcut(.defaultAction) }
                }
            }
        }
        .padding(24)
        .frame(width: 480, height: 360)
    }

    private func progress(_ text: String) -> some View {
        VStack(spacing: 12) {
            Spacer()
            ProgressView()
            Text(text).foregroundStyle(.secondary).multilineTextAlignment(.center)
            Spacer()
        }
        .frame(maxWidth: .infinity)
    }

    private var passwordPrompt: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Unlock \(model.archive.lastPathComponent)?").font(.headline).lineLimit(2)
            Text("This backup is encrypted with a backup password. Enter it to read the backup and review what will be imported.")
                .font(.callout).foregroundStyle(.secondary)
            SecureField("Backup password", text: $model.backupPassword)
                .onSubmit { Task { await model.unlock() } }
            if let e = model.passwordError {
                Text(e).foregroundStyle(.red).font(.callout)
            }
            Spacer()
            HStack {
                Spacer()
                Button("Cancel") { model.finish() }.keyboardShortcut(.cancelAction)
                Button("Unlock") { Task { await model.unlock() } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(model.backupPassword.isEmpty)
            }
        }
    }

    private var review: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Import \(model.archive.lastPathComponent)?").font(.headline).lineLimit(2)
            if let i = model.inspection {
                Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 4) {
                    row("Exported", i.exportedAt)
                    row("Vesper", i.appVersion.isEmpty ? "unknown" : i.appVersion)
                    row("Contents", "\(i.tableCount) tables, \(i.totalRows) rows, \(i.objectCount) files")
                }
                .font(.callout)
            }
            Text(model.isRemoteImport
                 ? "This replaces the database and files on your remote Vesper server with the backup. This Mac's local data isn't touched."
                 : "This stops Vesper and replaces the current database and files with the backup, then starts Vesper again.")
                .font(.callout).foregroundStyle(.secondary)
            if model.needsKeyChoice {
                GroupBox {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("This backup's secrets are sealed with the key of the Mac it was made on.")
                            .font(.callout)
                        Picker("Secrets", selection: $model.choice) {
                            Text("Use that Mac's secrets key").tag(ImportModel.SecretsChoice.useKey)
                            Text("Import without secrets").tag(ImportModel.SecretsChoice.drop)
                        }
                        .pickerStyle(.radioGroup)
                        .labelsHidden()
                        if model.choice == .useKey {
                            SecureField("Secrets key (base64)", text: $model.keyText)
                        } else {
                            Text("Stored secrets (API keys, connector credentials) are cleared; you enter them again.")
                                .font(.callout).foregroundStyle(.secondary)
                        }
                        if let e = model.keyError { Text(e).foregroundStyle(.red).font(.callout) }
                    }
                }
            } else if model.inspection?.hasEncryptedSecrets == true {
                Label("Its secrets match this Mac's key.", systemImage: "checkmark.seal").font(.callout).foregroundStyle(.secondary)
            }
            if model.needsHandoverPassphrase {
                GroupBox {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("The secrets key is sent sealed in an encrypted envelope. Set the same passphrase as VESPER_MIGRATE_PASSPHRASE on the server.")
                            .font(.callout)
                        SecureField("Secrets passphrase", text: $model.handoverPassphrase)
                        SecureField("Confirm passphrase", text: $model.handoverPassphraseConfirm)
                        if let e = model.handoverPassphraseProblem,
                           !model.handoverPassphrase.isEmpty || !model.handoverPassphraseConfirm.isEmpty {
                            Text(e).foregroundStyle(.red).font(.callout)
                        }
                    }
                }
            }
            Spacer()
            HStack {
                Spacer()
                Button("Cancel") { model.finish() }.keyboardShortcut(.cancelAction)
                Button("Import") { Task { await model.runImport() } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(!model.canImport)
            }
        }
    }

    private func row(_ label: String, _ value: String) -> some View {
        GridRow {
            Text(label).foregroundStyle(.secondary)
            Text(value).textSelection(.enabled)
        }
    }
}

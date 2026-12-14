#if os(macOS)
import Foundation
import VesperClient

// Port of the backup inspect/import helpers in desktop/src/stack.ts. The bundled `vesper` binary does
// the work (`vesper app-import`, `rust/bins/vesper/src/commands.rs`); this builds its arguments and
// environment and reads what it prints.

/// What `vesper app-import -inspect` prints about a backup archive.
extension BackupInspection {
    public var hasEncryptedSecrets: Bool { !(secretsKeyFingerprint ?? "").isEmpty }
}

public struct BackupImportError: Error, Equatable, Sendable, LocalizedError {
    public var message: String
    public init(_ message: String) { self.message = message }
    public var errorDescription: String? { message }
}

public enum BackupImport {
    // MARK: Running

    typealias Output = ProcessRunner.Output

    static func run(executable: URL, arguments: [String], environment: [String: String], timeout: TimeInterval) async throws -> Output {
        try await ProcessRunner.run(executable: executable, arguments: arguments, environment: environment, timeout: timeout)
    }

    /// Asks the bundled binary what the archive carries.
    public static func inspect(
        vesperBin: URL, archive: String, currentKey: String?, backupPassword: String? = nil,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) async throws -> BackupInspection {
        let out = try await run(
            executable: vesperBin, arguments: shSetBackupImportInspectArgs(archive: archive),
            environment: shSetBackupImportInspectEnv(base: environment, currentKey: currentKey, backupPassword: backupPassword), timeout: 30
        )
        guard out.status == 0 else {
            throw BackupImportError(shSetBackupImportExtractCliError(stdout: out.stdout, stderr: out.stderr, fallback: "Vesper couldn't read that archive."))
        }
        guard let insp = try? JSONDecoder().decode(BackupInspection.self, from: Data(out.stdout.utf8)) else {
            throw BackupImportError("Vesper couldn't read that archive.")
        }
        return insp
    }

    /// Runs the import into `dataDirectory`. The stack must already be stopped.
    public static func run(
        vesperBin: URL, postgresBinDir: URL, dataDirectory: String, archive: String, secretsKey: String?, dropSecrets: Bool,
        backupPassword: String? = nil, environment: [String: String] = ProcessInfo.processInfo.environment
    ) async throws {
        let out = try await run(
            executable: vesperBin,
            arguments: shSetBackupImportArgs(dataDirectory: dataDirectory, archive: archive, dropSecrets: dropSecrets),
            environment: shSetBackupImportEnv(
                base: environment, postgresBinDir: postgresBinDir.path, secretsKey: secretsKey, dropSecrets: dropSecrets,
                backupPassword: backupPassword
            ),
            timeout: 15 * 60
        )
        guard out.status == 0 else {
            throw BackupImportError(shSetBackupImportExtractCliError(stdout: out.stdout, stderr: out.stderr, fallback: "The import failed (exit \(out.status))."))
        }
    }
}
#endif

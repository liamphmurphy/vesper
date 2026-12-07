import Foundation
import VesperClient

// Port of desktop/src/workspace-open.ts. Open a run's or chat's host-folder workspace in Finder, a
// terminal or an editor. The folder comes from the web page, so it's only opened when it resolves
// inside a runner's host workspaces directory.
// Pure path containment and command-building logic is backed by Rust (`shell/nav/workspace_open.rs`).

public enum OpenTarget: String, Sendable, CaseIterable { case finder, terminal, editor }

public struct OpenCommand: Sendable, Equatable {
    public var file: String
    public var args: [String]
}

public enum WorkspaceOpen {
    /// Whether `realDir` (already realpath'd) is strictly inside one of the (realpath'd) workspace
    /// roots. The roots themselves don't count.
    public static func isInsideRoots(_ realDir: String, roots: [String]) -> Bool {
        shNavWorkspaceIsInsideRoots(realDir: realDir, roots: roots)
    }

    /// `realpath(3)` of a folder that exists, or nil.
    public static func realPath(_ path: String) -> String? {
        guard let p = realpath(path, nil) else { return nil }
        defer { free(p) }
        return String(cString: p)
    }

    /// Resolves `folder` and the runner's roots with realpath and checks containment.
    public static func isAllowedWorkspace(_ folder: String, rootDirs: [String]) -> String? {
        guard folder.hasPrefix("/"), folder.utf16.count <= 2048, let real = realPath(folder) else { return nil }
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: real, isDirectory: &isDir), isDir.boolValue else { return nil }
        let roots = rootDirs.filter { $0.hasPrefix("/") }.compactMap(realPath)
        return isInsideRoots(real, roots: roots) ? real : nil
    }

    /// Escapes a string for an AppleScript double-quoted literal.
    public static func appleScriptString(_ s: String) -> String {
        shNavAppleScriptString(input: s)
    }

    public static func shQuote(_ s: String) -> String {
        shNavShQuote(input: s)
    }

    /// The process to run for a target. Finder is nil (the caller opens the folder with NSWorkspace).
    /// A terminal-kind editor runs its command in Terminal via AppleScript `do script`: the folder
    /// is shell-quoted, the whole line is an AppleScript string literal, and the command itself was
    /// validated as plain words.
    public static func openCommand(_ target: OpenTarget, dir: String, workspaces ws: NativeSettings.Workspaces) throws -> OpenCommand? {
        guard dir.hasPrefix("/") else { throw WorkspaceOpenError.relativePath }
        let raw = shNavWorkspaceOpenCommand(
            target: target.rawValue,
            dir: dir,
            terminalApp: ws.terminalApp,
            terminalAppValid: isValidAppName(ws.terminalApp),
            editorIsApp: ws.editor.kind == .app,
            editorApp: ws.editor.app,
            editorAppValid: isValidAppName(ws.editor.app),
            editorCommand: ws.editor.command,
            editorCommandValid: isValidTerminalCommand(ws.editor.command)
        )
        return raw.map { OpenCommand(file: $0.file, args: $0.args) }
    }
}

public enum WorkspaceOpenError: Error { case relativePath }

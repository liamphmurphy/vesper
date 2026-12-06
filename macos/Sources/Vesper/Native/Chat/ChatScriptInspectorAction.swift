import SwiftUI
import VesperCore

private struct ChatOpenScriptInspectorKey: EnvironmentKey {
    static let defaultValue: (@MainActor (_ scriptId: String) -> Void)? = nil
}

private struct ChatOpenCodeFileKey: EnvironmentKey {
    static let defaultValue: (@MainActor (_ reference: WorkspaceFileReference) -> Bool)? = nil
}

extension EnvironmentValues {
    /// Opens the Turn Inspector on one `run_script` call: "Open in Inspector" on a finished
    /// script step. Nil where no inspector is available (e.g. a detached transcript).
    var chatOpenScriptInspector: (@MainActor (_ scriptId: String) -> Void)? {
        get { self[ChatOpenScriptInspectorKey.self] }
        set { self[ChatOpenScriptInspectorKey.self] = newValue }
    }

    /// Opens a workspace file reference (`path:line`) inside the chat's Code Inspector.
    /// Returns true when the chat has a code workspace to inspect, false to fall back.
    var chatOpenCodeFile: (@MainActor (_ reference: WorkspaceFileReference) -> Bool)? {
        get { self[ChatOpenCodeFileKey.self] }
        set { self[ChatOpenCodeFileKey.self] = newValue }
    }
}

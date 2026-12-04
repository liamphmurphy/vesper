import SwiftUI

private struct ChatOpenScriptInspectorKey: EnvironmentKey {
    static let defaultValue: (@MainActor (_ scriptId: String) -> Void)? = nil
}

extension EnvironmentValues {
    /// Opens the Turn Inspector on one `run_script` call: "Open in Inspector" on a finished
    /// script step. Nil where no inspector is available (e.g. a detached transcript).
    var chatOpenScriptInspector: (@MainActor (_ scriptId: String) -> Void)? {
        get { self[ChatOpenScriptInspectorKey.self] }
        set { self[ChatOpenScriptInspectorKey.self] = newValue }
    }
}

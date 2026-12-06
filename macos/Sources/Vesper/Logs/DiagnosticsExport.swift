import AppKit
import UniformTypeIdentifiers
import VesperCore

/// Help › Export Diagnostics…: saves every stored MetricKit report as one JSON file.
@MainActor
enum DiagnosticsExport {
    static func run(store: DiagnosticsStore) {
        guard !store.reports().isEmpty else {
            showEmpty(store: store)
            return
        }
        let panel = NSSavePanel()
        panel.nameFieldStringValue = store.exportFileName()
        panel.allowedContentTypes = [.json]
        panel.canCreateDirectories = true
        panel.begin { response in
            guard response == .OK, let destination = panel.url else { return }
            do {
                try store.exportArchive(to: destination)
                NSWorkspace.shared.activateFileViewerSelecting([destination])
            } catch {
                NSAlert(error: error).runModal()
            }
        }
    }

    /// MetricKit delivers at most daily, so a fresh install has nothing yet: say so and show where
    /// reports will land.
    private static func showEmpty(store: DiagnosticsStore) {
        let alert = NSAlert()
        alert.messageText = "No Diagnostics Yet"
        alert.informativeText = "macOS hasn\u{2019}t delivered any crash or diagnostic reports to Vesper. "
            + "They arrive at most once a day, and a crash is reported on the next launch."
        alert.addButton(withTitle: "Show Folder")
        alert.addButton(withTitle: "OK")
        guard alert.runModal() == .alertFirstButtonReturn else { return }
        try? FileManager.default.createDirectory(at: store.directory, withIntermediateDirectories: true)
        NSWorkspace.shared.activateFileViewerSelecting([store.directory])
    }
}

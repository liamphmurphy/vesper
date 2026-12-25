import SwiftUI
import VesperCore

/// The companion's MetricKit subscriber; started from `CompanionAppDelegate` at launch.
enum CompanionDiagnostics {
    static let collector = MetricKitCollector(store: DiagnosticsStore(directory: DiagnosticsStore.containerDirectory()))
}

/// More › Diagnostics: how many crash and metric reports iOS has delivered, and a share sheet for
/// all of them as one JSON file.
struct DiagnosticsView: View {
    @State private var count = 0
    @State private var exportURL: URL?
    @State private var exportError: String?

    private var store: DiagnosticsStore { CompanionDiagnostics.collector.store }

    var body: some View {
        List {
            Section {
                LabeledContent("Captured reports", value: "\(count)")
                if let exportURL {
                    ShareLink(item: exportURL) { Label("Share Diagnostics", systemImage: "square.and.arrow.up") }
                }
            } footer: {
                Text(exportError ?? "iOS delivers crash and performance reports at most once a day; a crash shows up after the next launch.")
            }
        }
        .duskScreen()
        .navigationTitle("Diagnostics")
        .task { await reload() }
        .refreshable { await reload() }
    }

    private func reload() async {
        let store = store
        let result = await Task.detached(priority: .userInitiated) {
            Result { (store.reports().count, try store.exportToTemporaryFile()) }
        }.value
        switch result {
        case let .success((reports, url)):
            count = reports
            exportURL = url
            exportError = nil
        case let .failure(error):
            exportURL = nil
            exportError = "Couldn\u{2019}t prepare the export: \(error.localizedDescription)"
        }
    }
}

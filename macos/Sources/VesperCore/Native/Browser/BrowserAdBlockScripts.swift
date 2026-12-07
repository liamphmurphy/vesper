import Foundation
import VesperClient

// MARK: - Phase B: Page-World Scriptlet, YouTube Ad Shield & Extended CSS Runtime (Rust-backed)

public enum BrowserAdBlockScripts {
    public static let metricsHandlerName = "vesperAdBlockMetrics"

    public static let metricsBridgeScriptSource: String = brAdblockMetricsBridgeSource()

    public static func makePageRuntimeSource(for bundle: BrowserAdvancedBlockingBundle) -> String? {
        guard !bundle.isEmpty else { return nil }
        return brAdblockMakePageRuntimeSource(bundle: bundle)
    }
}

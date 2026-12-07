import Foundation
import VesperClient

// MARK: - Phase B: Page-World Scriptlet, YouTube Ad Shield & Extended CSS Runtime (Rust-backed)

/// Builds the `.atDocumentStart` JavaScript runtime injected into `WKContentWorld.page` for:
/// 1. uBO/AdGuard scriptlets (`set-constant`, `abort-on-property-read/write`, `abort-current-inline-script`,
///    `json-prune`, `json-prune-fetch-response`, `json-prune-xhr-response`, `no-setTimeout-if`,
///    `no-setInterval-if`, `no-fetch-if`, `no-xhr-if`, `prevent-addEventListener`, `nowoif`,
///    `remove-attr`, `remove-class`, `click-element`).
/// 2. Dedicated YouTube Ad Shield (strips `adPlacements`/`playerAds`/`adSlots` from
///    `ytInitialPlayerResponse` and `/youtubei/v1/player`, dismisses enforcement overlays,
///    and fast-forwards/skips any residual ad segments across SPA transitions).
/// 3. Procedural / Extended CSS (`:has-text()`, `:-abp-contains()`, `:upward()`, `:matches-css()`,
///    `:matches-path()`, `:remove()`) and `:style(...)` injection.
public enum BrowserAdBlockScripts {
    public static let metricsHandlerName = "vesperAdBlockMetrics"

    private struct MakeRuntimeReq: Encodable {
        let bundle: BrowserAdvancedBlockingBundle
    }

    private struct OptSourceResp: Decodable {
        let source: String?
    }

    private struct SourceResp: Decodable {
        let source: String
    }

    /// Lightweight bridge injected into `WKContentWorld.defaultClient` (invisible to page scripts)
    /// that forwards page-world intervention ticks to Swift for the Shield popover telemetry.
    public static let metricsBridgeScriptSource: String = {
        let json = brAdblockCall(op: "scripts.metrics_bridge_source", inputJson: "{}")
        return RustBridge.decode(SourceResp.self, from: json, fallback: SourceResp(source: "")).source
    }()

    /// Generates the complete `.atDocumentStart` page-world runtime for a compiled advanced bundle.
    /// Returns `nil` when there are no active scriptlets, extended CSS rules, styles, or YouTube shield.
    public static func makePageRuntimeSource(for bundle: BrowserAdvancedBlockingBundle) -> String? {
        guard !bundle.isEmpty else { return nil }
        let json = brAdblockCall(
            op: "scripts.make_page_runtime_source",
            inputJson: RustBridge.encode(MakeRuntimeReq(bundle: bundle))
        )
        return RustBridge.decode(OptSourceResp.self, from: json)?.source
    }
}

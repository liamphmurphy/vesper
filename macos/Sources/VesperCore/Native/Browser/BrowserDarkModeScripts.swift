import Foundation
import VesperClient

// MARK: - Auto Dark Mode WebKit Engine (Isolated `.defaultClient` World)

/// Builds the `.atDocumentStart` JavaScript runtime and live-update calls for Vesper's
/// Noir/Dark Reader-style Auto Dark Mode. Delegates script generation to Rust (`domains/browser/core/dark_mode.rs`).
public enum BrowserDarkModeScripts {
    public static let handlerName = "vesperDarkMode"

    private struct ScriptReq: Encodable {
        let state: BrowserDarkModeEffectiveState
    }

    private struct StringResp: Decodable {
        let value: String
    }

    /// Generates the `.atDocumentStart` runtime script for `WKContentWorld.defaultClient`.
    public static func makeUserScriptSource(for state: BrowserDarkModeEffectiveState) -> String {
        let json = brCoreCall(
            op: "dark_mode.make_user_script_source",
            inputJson: RustBridge.encode(ScriptReq(state: state))
        )
        return RustBridge.decode(StringResp.self, from: json)?.value ?? ""
    }

    /// Generates an in-place JS evaluation snippet for `WKContentWorld.defaultClient`
    /// that updates an already-loaded page immediately without reloading.
    public static func makeLiveUpdateJS(for state: BrowserDarkModeEffectiveState) -> String {
        let json = brCoreCall(
            op: "dark_mode.make_live_update_js",
            inputJson: RustBridge.encode(ScriptReq(state: state))
        )
        return RustBridge.decode(StringResp.self, from: json)?.value ?? ""
    }
}

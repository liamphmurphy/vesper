import Foundation
import VesperClient

/// Ports of lib/chat-app.ts: an ```app fence's sandbox. The web runs the document in an iframe with
/// `sandbox="allow-scripts"`; natively it runs in a WKWebView with no bridge, a non-persistent data
/// store, a content rule list and a navigation policy that keep it off the network the same way.
/// Keep `csp` in step with `APP_CSP`.
public enum ChatApp {
    /// CDNs an app may load scripts and styles from (`APP_CDNS`). Nothing else on the network is reachable.
    public static let cdns = emAppCdns()

    /// The app's Content-Security-Policy (`APP_CSP`): no fetch, XHR, WebSocket, form posts or remote
    /// images, so an app can't send what the person types anywhere; inline code and the CDNs are allowed
    /// so apps can use libraries like Chart.js.
    public static let csp = emAppCsp()

    /// `APP_MIN_HEIGHT` / `APP_MAX_HEIGHT`: the frame grows to fit its content up to 720px.
    public static let minHeight: Double = 120
    public static let maxHeight: Double = 720

    /// A WebKit content rule list (JSON) that blocks every load except the CDNs and inline `data:`,
    /// `blob:` and `about:` URLs: a second wall behind the CSP, which a page can't loosen and which also
    /// covers what CSP doesn't (prefetches, pings, a navigation the policy below somehow misses).
    public static var contentRuleList: String {
        emAppContentRuleList()
    }

    /// Whether the app's web view may follow a navigation: only the document the shell loads
    /// (`about:blank`, as `loadHTMLString(_:baseURL: nil)` gives it). Links, `location = …`, form
    /// submissions and frames all stay where they are, so typed text can't leave by a URL either; the
    /// web's sandboxed iframe can't navigate the page out from under the chat for the same reason.
    public static func allowsNavigation(to url: URL?, isMainFrame: Bool, isUserInitiatedLink: Bool) -> Bool {
        emAppAllowsNavigation(url: url?.absoluteString, isMainFrame: isMainFrame, isUserInitiatedLink: isUserInitiatedLink)
    }
}

import Foundation
import VesperClient

// MARK: - Auto Dark Mode WebKit Engine (Isolated `.defaultClient` World)

public enum BrowserDarkModeScripts {
    public static let handlerName = "vesperDarkMode"

    public static func makeUserScriptSource(for state: BrowserDarkModeEffectiveState) -> String {
        brDarkModeMakeUserScriptSource(state: state)
    }

    public static func makeLiveUpdateJS(for state: BrowserDarkModeEffectiveState) -> String {
        brDarkModeMakeLiveUpdateJs(state: state)
    }
}

import Foundation
import VesperClient

// Port of desktop/src/login.ts. SMAppService.mainApp registers the app as a login item; a login
// launch can't be told from the arguments, so the app reads the launch Apple event (see AuxWindows).

public enum LoginItemStatus: String, Sendable {
    case enabled, notRegistered, requiresApproval, notFound, unknown

    fileprivate var rust: ShBrLoginItemStatus {
        switch self {
        case .enabled: .enabled
        case .notRegistered: .notRegistered
        case .requiresApproval: .requiresApproval
        case .notFound: .notFound
        case .unknown: .unknown
        }
    }
}

public enum Login {
    /// Whether this launch should start without a window. Needs the menu bar icon, or the person
    /// would have no way to reach the app.
    public static func shouldStartHidden(_ login: NativeSettings.Login, trayEnabled: Bool, launchedAtLogin: Bool) -> Bool {
        shBrLoginShouldStartHidden(
            openAtLogin: login.openAtLogin,
            startHidden: login.startHidden,
            trayEnabled: trayEnabled,
            launchedAtLogin: launchedAtLogin
        )
    }

    /// A sentence for Settings explaining the login item's state, or nil when nothing needs saying.
    public static func statusMessage(wanted: Bool, status: LoginItemStatus) -> String? {
        shBrLoginStatusMessage(wanted: wanted, status: status.rust)
    }
}

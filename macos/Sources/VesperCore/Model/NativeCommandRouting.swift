import Foundation
import VesperClient

/// Which shell commands belong to the screen a tab shows: its toolbar, title menu and inspector, and
/// the sidebar's navigator when the screen publishes its own (`navigatorId`). While a native screen
/// shows, these go to it instead of the page; everything else (navigation, the page's navigator, the
/// rail, appearance) still goes to the page.
/// Backed by the Rust core (`shell/nav/command_routing.rs`).
public enum NativeCommandRouting {
}

extension NativeCommand {
    var shNavInput: ShNavCommandInput {
        switch self {
        case .navAction(let nav, let actionId, let itemId, let menuItemId):
            return ShNavCommandInput(kind: "navAction", navId: nav, targetId: actionId, value: itemId, menuItemId: menuItemId, newTab: false)
        case .navPicker(let nav, let pickerId, let value):
            return ShNavCommandInput(kind: "navPicker", navId: nav, targetId: pickerId, value: value, menuItemId: nil, newTab: false)
        case .navFilter(let nav, let filterId, let value, _):
            return ShNavCommandInput(kind: "navFilter", navId: nav, targetId: filterId, value: value, menuItemId: nil, newTab: false)
        case .navSearch(let nav, let searchId, let value):
            return ShNavCommandInput(kind: "navSearch", navId: nav, targetId: searchId, value: value, menuItemId: nil, newTab: false)
        case .navActivate(let nav, let itemId, let newTab):
            return ShNavCommandInput(kind: "navActivate", navId: nav, targetId: itemId, value: nil, menuItemId: nil, newTab: newTab)
        default:
            return ShNavCommandInput(kind: "other", navId: "", targetId: "", value: nil, menuItemId: nil, newTab: false)
        }
    }
}

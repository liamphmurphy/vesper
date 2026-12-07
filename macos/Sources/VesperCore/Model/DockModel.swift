import Foundation
import VesperClient

// Port of desktop/src/dock-model.ts: the Dock icon's menu and progress as data.

public struct PersonaSummary: Sendable, Equatable {
    public var id: String
    public var name: String
    public init(id: String, name: String) {
        self.id = id
        self.name = name
    }
}

public struct DockMenuInput: Sendable {
    public var items: [InboxItem]
    public var personas: [PersonaSummary]
    /// Offer Screenshot to Chat.
    public var screenshot: Bool
    public var maxItems: Int
    public var maxPersonas: Int
    public init(items: [InboxItem] = [], personas: [PersonaSummary] = [], screenshot: Bool = true, maxItems: Int = 5, maxPersonas: Int = 6) {
        self.items = items
        self.personas = personas
        self.screenshot = screenshot
        self.maxItems = maxItems
        self.maxPersonas = maxPersonas
    }
}

public enum DockModel {
    /// The web app's "new chat" page, with a persona when it's a valid id.
    public static func newChatHref(personaId: String? = nil) -> String {
        shSetDockNewChatHref(personaId: personaId)
    }

    public static func buildDockMenu(_ input: DockMenuInput) -> [TrayMenuItem] {
        let ffiInput = ShSetDockMenuInput(
            items: input.items.map(\.shSetFFI),
            personas: input.personas.map { ShSetPersonaSummary(id: $0.id, name: $0.name) },
            screenshot: input.screenshot,
            maxItems: Int64(input.maxItems),
            maxPersonas: Int64(input.maxPersonas)
        )
        return shSetDockBuildMenu(input: ffiInput).map(TrayMenuItem.init(ffi:))
    }

    /// Dock progress: the run image download's fraction, or -1 for none.
    public static func dockProgress(_ health: StackHealth) -> Double {
        shSetDockProgress(
            phase: health.phase.rawValue,
            downloadedBytes: health.downloadedBytes,
            totalBytes: health.totalBytes
        )
    }

    public enum ShowHide: Equatable, Sendable { case show, hide }

    /// Hide Vesper when it's the active app with a window showing, otherwise bring it forward.
    public static func showHideAction(appFocused: Bool, visibleWindows: Int) -> ShowHide {
        shSetDockShowHideAction(appFocused: appFocused, visibleWindows: Int64(visibleWindows)) == "hide" ? .hide : .show
    }
}

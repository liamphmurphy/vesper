import Foundation
import VesperClient

// Port of desktop/src/dock-model.ts: the Dock icon's menu and progress as data.

public typealias PersonaSummary = ShSetPersonaSummary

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
    public static func buildDockMenu(_ input: DockMenuInput) -> [TrayMenuItem] {
        let ffiInput = ShSetDockMenuInput(
            items: input.items.map(\.shSetFFI),
            personas: input.personas,
            screenshot: input.screenshot,
            maxItems: Int64(input.maxItems),
            maxPersonas: Int64(input.maxPersonas)
        )
        return shSetDockBuildMenu(input: ffiInput)
    }
}

import Foundation
import VesperClient

/// Pure visibility and tab-routing helpers for the native macOS inspector split item.
/// Backed by the Rust core (`shell/nav/inspector.rs`).
public enum InspectorLogic {
    public static let defaultCompanionModelId = "companion"
    public static let defaultCompanionTabId = "chat"

    /// Default companion inspector (`WorkChat` tab) shown on native screens that don't publish
    /// a custom `InspectorModel` of their own.
    public static func defaultCompanion(open: Bool, path: String?) -> InspectorModel {
        InspectorModel(
            id: defaultCompanionModelId,
            open: open,
            activeTabId: defaultCompanionTabId,
            tabs: [InspectorTab(id: defaultCompanionTabId, label: "Chat", icon: "msg", kind: .companion)],
            companion: CompanionContext(path: path)
        )
    }

    /// Resolves the inspector shown for a tab: a native screen uses its own `InspectorModel` when
    /// it publishes one, else the native default companion; web screens keep `pageInspector`.
    public static func effectiveInspector(
        nativeActive: Bool,
        nativeInspector: InspectorModel?,
        pageInspector: InspectorModel?,
        defaultCompanionOpen: Bool,
        path: String?
    ) -> InspectorModel? {
        if nativeActive {
            return nativeInspector ?? defaultCompanion(open: defaultCompanionOpen, path: path)
        }
        return pageInspector
    }

    private static func rustTabs(_ model: InspectorModel?) -> [ShNavInspectorTabRef] {
        (model?.tabs ?? []).map { ShNavInspectorTabRef(id: $0.id, kind: $0.kind.rawValue) }
    }

    /// The active tab in `model`, falling back to its first tab when `activeTabId` isn't present.
    public static func activeTab(in model: InspectorModel?) -> InspectorTab? {
        guard let model,
              let idx = shNavInspectorActiveTabIndex(tabs: rustTabs(model), activeTabId: model.activeTabId) else {
            return nil
        }
        let i = Int(idx)
        return i < model.tabs.count ? model.tabs[i] : nil
    }

    /// True when the window's native inspector split pane should be expanded.
    public static func shouldShowNativeInspector(model: InspectorModel?, poppedOut: Bool = false) -> Bool {
        shNavInspectorShouldShowNative(
            hasModel: model != nil,
            open: model?.open ?? false,
            poppedOut: poppedOut,
            tabs: rustTabs(model),
            activeTabId: model?.activeTabId
        )
    }

    /// True when toggling the inspector (toolbar button, menu, `⌘\`, or rail button) should
    /// animate the native `NSSplitViewItem` directly rather than delegating to the web dock.
    public static func handlesToggleNatively(model: InspectorModel?, poppedOut: Bool = false) -> Bool {
        shNavInspectorHandlesToggleNatively(
            hasModel: model != nil,
            poppedOut: poppedOut,
            tabs: rustTabs(model),
            activeTabId: model?.activeTabId
        )
    }

    /// True when `tabId` exists in `model` and is rendered inside the native inspector (`native`, `companion`, or `panel`).
    public static func isNativeTab(_ tabId: String, in model: InspectorModel?) -> Bool {
        shNavInspectorIsNativeTab(tabId: tabId, tabs: rustTabs(model))
    }

    public struct InspectorThickness: Equatable, Sendable {
        public let min: Double
        public let max: Double
        public let preferred: Double

        public init(min: Double, max: Double, preferred: Double) {
            self.min = min; self.max = max; self.preferred = preferred
        }
    }

    public static func thickness(for width: InspectorWidth?) -> InspectorThickness {
        let raw = shNavInspectorThickness(width: width?.rawValue)
        return InspectorThickness(min: raw.min, max: raw.max, preferred: raw.preferred)
    }

    public static func popoutSize(for width: InspectorWidth?) -> (width: Double, height: Double) {
        let raw = shNavInspectorPopoutSize(width: width?.rawValue)
        return (raw.width, raw.height)
    }

    /// Computes a desired inspector width clamped to `[spec.min, spec.max]` while preserving `minContentWidth` for the main pane.
    public static func desiredWidth(for width: InspectorWidth?, availableWidth: Double, minContentWidth: Double = 380) -> Double {
        shNavInspectorDesiredWidth(
            width: width?.rawValue,
            availableWidth: availableWidth,
            minContentWidth: minContentWidth
        )
    }

    /// The `NSSplitView` divider index separating main content from the trailing inspector.
    public static func inspectorDividerIndex(hasSidebar: Bool) -> Int {
        Int(shNavInspectorDividerIndex(hasSidebar: hasSidebar))
    }

    /// Extracts the dock tab id from a `dock.tab:<id>` rail button identifier.
    public static func railDockTabId(from railItemId: String) -> String? {
        shNavInspectorRailDockTabId(railItemId: railItemId)
    }

    /// Encodes a `/inspector-panel` spec with deterministic sorted-key JSON so `InspectorModel` equality stays stable.
    public static func makePanelSpec(kind: String, key: String, props: [String: JSONValue]) -> InspectorPanelSpec {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let json: String
        if let data = try? encoder.encode(JSONValue.object(props)),
           let encoded = String(data: data, encoding: .utf8) {
            json = encoded
        } else {
            json = "{}"
        }
        return InspectorPanelSpec(kind: kind, key: key, propsJson: json)
    }
}

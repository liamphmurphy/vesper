import Foundation
import VesperClient

/// Pure visibility and tab-routing helpers for the native macOS inspector split item.
/// Backed by the Rust core (`shell/nav/inspector.rs`).
public enum InspectorLogic {
    public static let defaultCompanionTabId = "chat"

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

    public typealias InspectorThickness = ShNavInspectorThickness

    public static func thickness(for width: InspectorWidth?) -> InspectorThickness {
        shNavInspectorThickness(width: width?.rawValue)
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

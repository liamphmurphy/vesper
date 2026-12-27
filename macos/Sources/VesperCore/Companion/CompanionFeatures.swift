import Foundation

/// Optional features a workspace turns off in Settings → Workspace → Features, as the phone reads
/// them. Like the Mac (`rust/vesper-gpui/src/shell/features.rs`), only an explicit `enabled: false`
/// hides a screen: until `GET /features` answers, or against a server without the switch,
/// everything shows, so a slow or older server never hides one.
public enum CompanionFeatures {
    public static let request = API.listFeatures()

    public static func isOn(_ key: API.WorkspaceFeatureKey, in features: API.WorkspaceFeatures?) -> Bool {
        features?.features.first { $0.key == key }?.enabled ?? true
    }
}

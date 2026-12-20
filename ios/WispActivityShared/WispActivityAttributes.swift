import ActivityKit
import Foundation

struct WispActivityAttributes: ActivityAttributes {
    struct ContentState: Codable, Hashable {
        let checking: Int
        let needsYou: Int

        var label: String {
            if needsYou > 0 { return "\(needsYou) need review" }
            return checking == 1 ? "1 Wisp checking" : "\(checking) Wisps checking"
        }
    }

    static let url = URL(string: "vesper://wisps")
}

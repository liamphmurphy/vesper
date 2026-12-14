import Foundation
import VesperClient

/// Pure filename and index clamping helpers for native Quick Look previews.
/// Backed by the Rust core (`shell/nav/quick_look.rs`).
public enum QuickLookLogic: Sendable {
    public static func clampIndex(_ index: Int?, count: Int) -> Int {
        Int(shNavQuicklookClampIndex(index: index.map(Int64.init), count: Int64(count)))
    }
}

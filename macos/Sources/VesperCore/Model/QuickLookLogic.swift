import Foundation
import VesperClient

/// Pure filename and index clamping helpers for native Quick Look previews.
/// Backed by the Rust core (`shell/nav/quick_look.rs`).
public enum QuickLookLogic: Sendable {
    public static func clampIndex(_ index: Int?, count: Int) -> Int {
        Int(shNavQuicklookClampIndex(index: index.map(Int64.init), count: Int64(count)))
    }

    /// Produces a safe local filename for a downloaded preview item, ensuring a valid extension
    /// when a MIME type or fallback extension is known. A URL leaf of `content` (the API's
    /// generic file route) says nothing about the file, so the title wins over it.
    public static func safeFilename(
        filename: String?,
        fallbackTitle: String,
        urlPathComponent: String?,
        preferredExtension: String?
    ) -> String {
        shNavQuicklookSafeFilename(
            filename: filename,
            fallbackTitle: fallbackTitle,
            urlPathComponent: urlPathComponent,
            preferredExtension: preferredExtension
        )
    }
}

import Foundation
import VesperClient

// MARK: - Queue Scope

/// Queue filter scopes for the PR Review Workbench.
extension PRQueueScope: Identifiable {
    public var id: String { rawValue }
    private var meta: EnPrScopeMeta {
        enPrWbScopeMeta(scope: rawValue)
    }
    public var label: String { meta.label }
    public var shortLabel: String { meta.shortLabel }
    public var icon: String { meta.icon }
    public var apiScope: String { meta.apiScope }
}

// MARK: - Inline Annotation Buckets & Metadata

/// Annotations pinned to a single diff line inside a file.
extension PRLineAnnotationBucket {
    public var isEmpty: Bool {
        suggestions.isEmpty && draftComments.isEmpty && threads.isEmpty
    }
    public var totalCount: Int {
        suggestions.count + draftComments.count + threads.count
    }
    public func matching(side: String) -> PRLineAnnotationBucket {
        let resp = enPrWbFilterBucketSide(
            side: side,
            suggestionSides: suggestions.map(\.side),
            draftSides: draftComments.map(\.side),
            threadSides: threads.map(\.side)
        )
        return PRLineAnnotationBucket(
            suggestions: resp.suggestionIndices.compactMap { idx in
                let i = Int(idx)
                return i >= 0 && i < suggestions.count ? suggestions[i] : nil
            },
            draftComments: resp.draftIndices.compactMap { idx in
                let i = Int(idx)
                return i >= 0 && i < draftComments.count ? draftComments[i] : nil
            },
            threads: resp.threadIndices.compactMap { idx in
                let i = Int(idx)
                return i >= 0 && i < threads.count ? threads[i] : nil
            }
        )
    }
}

// MARK: - Pure Logic

public enum PRWorkbenchLogic: Sendable {
}

// MARK: - Sidebar NavModel Builder


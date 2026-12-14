import Foundation
import VesperClient

// MARK: - Gallery & Product Cards (Web & Article Images)

public typealias ChatGalleryItem = RbGalleryItem
public typealias ChatGallerySpec = RbGallerySpec

public typealias ChatProductItem = RbProductItem
public typealias ChatProductSpec = RbProductSpec

public enum ChatMediaURL {
    public static func hostLabel(_ raw: String?) -> String {
        guard let raw, let host = URL(string: raw)?.host else { return "" }
        return host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
    }
}

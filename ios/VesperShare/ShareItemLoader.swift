import UIKit
import UniformTypeIdentifiers
import VesperCore

/// One shared image, already downscaled for upload, plus a preview-sized copy for the sheet.
struct SharedImage: Identifiable {
    let id = UUID()
    let prepared: CompanionImageDownscaler.Prepared
    let thumbnail: UIImage?
}

/// Reads the share sheet's items into what Vesper can use: web links, text, and up to
/// `maxImages` images.
@MainActor
enum ShareItemLoader {
    struct Loaded {
        var content = CompanionSharedContent()
        var images: [SharedImage] = []
        /// Images that couldn't be read (an unsupported format, or past the limit).
        var skippedImages = 0
    }

    /// Matches `NSExtensionActivationSupportsImageWithMaxCount` in Info.plist.
    static let maxImages = 5

    static func load(_ items: [NSExtensionItem]) async -> Loaded {
        var loaded = Loaded()
        var urls: [URL] = []
        var texts: [String] = []
        var imageIndex = 0

        for item in items {
            if loaded.content.title == nil {
                loaded.content.title = (item.attributedTitle ?? item.attributedContentText)?.string
            }
            for provider in item.attachments ?? [] {
                if provider.hasItemConformingToTypeIdentifier(UTType.image.identifier) {
                    imageIndex += 1
                    guard loaded.images.count < maxImages else {
                        loaded.skippedImages += 1
                        continue
                    }
                    let name = provider.suggestedName ?? "shared-\(imageIndex)"
                    if let prepared = await loadImage(provider, baseName: name) {
                        let thumb = CompanionImageDownscaler.thumbnail(data: prepared.data).map { UIImage(cgImage: $0) }
                        loaded.images.append(SharedImage(prepared: prepared, thumbnail: thumb))
                    } else {
                        loaded.skippedImages += 1
                    }
                } else if provider.hasItemConformingToTypeIdentifier(UTType.url.identifier) {
                    if let url = await loadObject(provider, as: URL.self) { urls.append(url) }
                } else if provider.hasItemConformingToTypeIdentifier(UTType.plainText.identifier) {
                    if let text = await loadObject(provider, as: String.self) { texts.append(text) }
                }
            }
        }

        loaded.content.urls = urls
        loaded.content.text = texts.joined(separator: "\n\n")
        // A title that only repeats the link or the text adds nothing to the note.
        if let title = loaded.content.title?.trimmingCharacters(in: .whitespacesAndNewlines),
           title.isEmpty || urls.contains(where: { $0.absoluteString == title }) || texts.contains(title) {
            loaded.content.title = nil
        }
        loaded.content = CompanionShareLogic.normalized(loaded.content)
        return loaded
    }

    private static func loadObject<T: _ObjectiveCBridgeable & Sendable>(
        _ provider: NSItemProvider,
        as type: T.Type
    ) async -> T? where T._ObjectiveCType: NSItemProviderReading {
        await withCheckedContinuation { continuation in
            _ = provider.loadObject(ofClass: type) { value, _ in
                continuation.resume(returning: value)
            }
        }
    }

    /// Prefers a file, which ImageIO reads without holding the original in memory; the file only
    /// exists until the handler returns, so it's downscaled there. Falls back to the data form for
    /// apps that only offer that (e.g. an edited screenshot).
    private static func loadImage(_ provider: NSItemProvider, baseName: String) async -> CompanionImageDownscaler.Prepared? {
        let fromFile: CompanionImageDownscaler.Prepared? = await withCheckedContinuation { continuation in
            _ = provider.loadFileRepresentation(forTypeIdentifier: UTType.image.identifier) { url, _ in
                continuation.resume(returning: url.flatMap { CompanionImageDownscaler.prepare(fileURL: $0, baseName: baseName) })
            }
        }
        if let fromFile { return fromFile }
        return await withCheckedContinuation { continuation in
            _ = provider.loadDataRepresentation(forTypeIdentifier: UTType.image.identifier) { data, _ in
                continuation.resume(returning: data.flatMap { CompanionImageDownscaler.prepare(data: $0, baseName: baseName) })
            }
        }
    }
}

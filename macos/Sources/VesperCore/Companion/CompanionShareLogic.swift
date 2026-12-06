import Foundation
import ImageIO
import UniformTypeIdentifiers

/// What the iPhone share sheet handed the share extension, already reduced to what Vesper uses.
public struct CompanionSharedContent: Sendable, Equatable {
    public var urls: [URL]
    public var text: String
    /// The page or item title the sharing app supplied, if any.
    public var title: String?

    public init(urls: [URL] = [], text: String = "", title: String? = nil) {
        self.urls = urls
        self.text = text
        self.title = title
    }
}

/// Builds the share extension's API calls and prefilled text, kept out of the extension so they
/// can be tested.
public enum CompanionShareLogic {
    static let maxTitle = 120

    /// Only web links are saved; a shared file URL means the sharing app offered a file, which the
    /// extension handles as an image or not at all.
    public static func webURLs(_ urls: [URL]) -> [URL] {
        var seen = Set<String>()
        return urls.filter { url in
            guard let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https" else { return false }
            return seen.insert(url.absoluteString).inserted
        }
    }

    /// Keeps only web links, and treats text that is nothing but one web link (how some apps
    /// share a link) as that link.
    public static func normalized(_ content: CompanionSharedContent) -> CompanionSharedContent {
        var result = content
        result.urls = webURLs(content.urls)
        let text = content.text.trimmingCharacters(in: .whitespacesAndNewlines)
        if result.urls.isEmpty, !text.contains(where: \.isWhitespace), let url = URL(string: text),
           webURLs([url]).count == 1, url.host != nil {
            result.urls = [url]
            result.text = ""
        }
        return result
    }

    /// The text a note or chat message starts with: the shared text, then any link it doesn't
    /// already contain (Safari shares the URL separately from the selection).
    public static func prefilledText(_ content: CompanionSharedContent) -> String {
        var parts: [String] = []
        let text = content.text.trimmingCharacters(in: .whitespacesAndNewlines)
        if !text.isEmpty { parts.append(text) }
        for url in webURLs(content.urls) where !text.contains(url.absoluteString) {
            parts.append(url.absoluteString)
        }
        return parts.joined(separator: "\n\n")
    }

    /// The title a saved link starts with: the sharing app's title, else the link's host.
    public static func suggestedLinkTitle(_ content: CompanionSharedContent) -> String {
        if let title = content.title?.trimmingCharacters(in: .whitespacesAndNewlines), !title.isEmpty {
            return String(title.prefix(maxTitle))
        }
        guard let url = webURLs(content.urls).first else { return "" }
        let host = url.host ?? url.absoluteString
        return host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
    }

    /// Saves a link as a Knowledge Inbox note. The API has no way to add an arbitrary link to the
    /// Library (`/library/links` only keeps links a persona recommended), so the Inbox, where
    /// captures are filed later, is where a shared link goes. The URL is also kept as a property so
    /// it survives the note being edited.
    public static func savedLinkRequest(url: URL, title: String, comment: String) -> Result<APICall, CaptureError> {
        guard webURLs([url]).count == 1 else { return .failure(CaptureError("Only web links can be saved.")) }
        let trimmedTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let noteTitle = String((trimmedTitle.isEmpty ? (url.host ?? url.absoluteString) : trimmedTitle).prefix(maxTitle))
        let label = noteTitle.replacingOccurrences(of: "[", with: "(").replacingOccurrences(of: "]", with: ")")
        var body = "[\(label)](\(url.absoluteString))"
        let note = comment.trimmingCharacters(in: .whitespacesAndNewlines)
        if !note.isEmpty { body += "\n\n" + note }
        return .success(APICall(path: "/api/v1/knowledge/capture", body: [
            "title": .string(noteTitle),
            "body_md": .string(body),
            "properties": .object(["url": .string(url.absoluteString)]),
        ]))
    }

    /// Sanitizes a user-supplied upload filename while preserving the original file extension
    /// from `originalFileName` (falling back to `mime`). Returns `originalFileName` unchanged
    /// when `preferredName` is empty or contains only whitespace/dots.
    public static func sanitizedUploadFileName(
        preferredName: String,
        originalFileName: String,
        mime: String
    ) -> String {
        let trimmed = preferredName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return originalFileName }

        let safe = trimmed
            .replacingOccurrences(of: "/", with: "-")
            .replacingOccurrences(of: "\\", with: "-")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard !safe.isEmpty, !safe.allSatisfy({ $0 == "." }) else { return originalFileName }

        let ext = preferredUploadExtension(originalFileName: originalFileName, mime: mime)
        guard !ext.isEmpty else { return safe }

        let lower = safe.lowercased()
        if (ext == "jpg" || ext == "jpeg"), (lower.hasSuffix(".jpg") || lower.hasSuffix(".jpeg")) {
            return safe
        }
        if lower.hasSuffix(".\(ext)") {
            return safe
        }
        return "\(safe).\(ext)"
    }

    private static func preferredUploadExtension(originalFileName: String, mime: String) -> String {
        let fromName = (originalFileName as NSString).pathExtension
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased()
        if !fromName.isEmpty {
            return fromName
        }
        switch mime.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "image/jpeg", "image/jpg": return "jpg"
        case "image/png": return "png"
        case "image/heic": return "heic"
        case "image/heif": return "heif"
        case "image/webp": return "webp"
        case "image/gif": return "gif"
        default: return ""
        }
    }
}

/// Downscales and re-encodes images with ImageIO, which decodes straight to the target size. A
/// share extension has a small memory limit (about 120 MB), and decoding a 48 MP photo into a
/// `UIImage` first would use most of it.
public enum CompanionImageDownscaler {
    public struct Prepared: Sendable, Equatable {
        public var data: Data
        public var fileName: String
        public var mime: String
        public var pixelWidth: Int
        public var pixelHeight: Int
    }

    /// The app's photo uploads use the same limits (`ImageUploadHelper`).
    public static let maxDimension = 2048
    public static let jpegQuality = 0.84

    public static func prepare(fileURL: URL, baseName: String, maxDimension: Int = maxDimension) -> Prepared? {
        let options = [kCGImageSourceShouldCache: false] as CFDictionary
        guard let source = CGImageSourceCreateWithURL(fileURL as CFURL, options) else { return nil }
        return prepare(source: source, baseName: baseName, maxDimension: maxDimension)
    }

    public static func prepare(data: Data, baseName: String, maxDimension: Int = maxDimension) -> Prepared? {
        let options = [kCGImageSourceShouldCache: false] as CFDictionary
        guard let source = CGImageSourceCreateWithData(data as CFData, options) else { return nil }
        return prepare(source: source, baseName: baseName, maxDimension: maxDimension)
    }

    /// A small image for the extension's preview, decoded at preview size.
    public static func thumbnail(data: Data, maxDimension: Int = 360) -> CGImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        return downscaled(source, maxDimension: maxDimension)
    }

    static func prepare(source: CGImageSource, baseName: String, maxDimension: Int) -> Prepared? {
        guard let image = downscaled(source, maxDimension: maxDimension) else { return nil }
        let out = NSMutableData()
        guard let dest = CGImageDestinationCreateWithData(out, UTType.jpeg.identifier as CFString, 1, nil) else {
            return nil
        }
        let props = [kCGImageDestinationLossyCompressionQuality: jpegQuality] as CFDictionary
        CGImageDestinationAddImage(dest, image, props)
        guard CGImageDestinationFinalize(dest) else { return nil }
        return Prepared(
            data: out as Data,
            fileName: jpegFileName(baseName),
            mime: "image/jpeg",
            pixelWidth: image.width,
            pixelHeight: image.height
        )
    }

    /// Thumbnail creation applies the EXIF orientation, so the upload is upright without its
    /// metadata, and never upscales an image already under the limit.
    static func downscaled(_ source: CGImageSource, maxDimension: Int) -> CGImage? {
        let options = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: maxDimension,
        ] as CFDictionary
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options)
    }

    static func jpegFileName(_ baseName: String) -> String {
        let trimmed = baseName.trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "/", with: "-")
        let stem = (trimmed as NSString).deletingPathExtension
        return (stem.isEmpty ? "photo" : stem) + ".jpg"
    }
}

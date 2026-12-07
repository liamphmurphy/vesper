import Foundation
import ImageIO
import UniformTypeIdentifiers
import VesperClient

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
        ccCompShareWebUrls(urls: urls.map(\.absoluteString)).compactMap(URL.init(string:))
    }

    /// Keeps only web links, and treats text that is nothing but one web link (how some apps
    /// share a link) as that link.
    public static func normalized(_ content: CompanionSharedContent) -> CompanionSharedContent {
        let res = ccCompShareNormalize(content: rustContent(content))
        return CompanionSharedContent(
            urls: res.urls.compactMap(URL.init(string:)),
            text: res.text,
            title: res.title
        )
    }

    /// The text a note or chat message starts with: the shared text, then any link it doesn't
    /// already contain (Safari shares the URL separately from the selection).
    public static func prefilledText(_ content: CompanionSharedContent) -> String {
        ccCompSharePrefilledText(content: rustContent(content))
    }

    /// The title a saved link starts with: the sharing app's title, else the link's host.
    public static func suggestedLinkTitle(_ content: CompanionSharedContent) -> String {
        ccCompShareSuggestedLinkTitle(content: rustContent(content))
    }

    /// Saves a link as a Knowledge Inbox note. The API has no way to add an arbitrary link to the
    /// Library (`/library/links` only keeps links a persona recommended), so the Inbox, where
    /// captures are filed later, is where a shared link goes. The URL is also kept as a property so
    /// it survives the note being edited.
    public static func savedLinkRequest(url: URL, title: String, comment: String) -> Result<APICall, CaptureError> {
        switch ccCompShareSavedLinkRequest(url: url.absoluteString, title: title, comment: comment) {
        case .ok(let call):
            let body = (try? JSONDecoder().decode(APIBody.self, from: Data(call.bodyJson.utf8))) ?? [:]
            return .success(APICall(method: call.method, path: call.path, body: body))
        case .err(let message):
            return .failure(CaptureError(message))
        }
    }

    /// Sanitizes a user-supplied upload filename while preserving the original file extension
    /// from `originalFileName` (falling back to `mime`). Returns `originalFileName` unchanged
    /// when `preferredName` is empty or contains only whitespace/dots.
    public static func sanitizedUploadFileName(
        preferredName: String,
        originalFileName: String,
        mime: String
    ) -> String {
        ccCompShareSanitizedUploadFilename(
            preferredName: preferredName,
            originalFileName: originalFileName,
            mime: mime
        )
    }

    private static func rustContent(_ content: CompanionSharedContent) -> CcCompSharedContent {
        CcCompSharedContent(
            urls: content.urls.map(\.absoluteString),
            text: content.text,
            title: content.title
        )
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
        ccCompShareJpegFilename(baseName: baseName)
    }
}

import Foundation
import Observation
import SwiftUI
import UIKit
import VesperCore

// MARK: - Reply Context

extension EnvironmentValues {
    /// The assistant reply a picture belongs to. Its pictures load through that reply's link
    /// previews, so a view outside a reply (a user bubble, a Knowledge page) shows none.
    @Entry var chatReplyMessageId: String? = nil
    /// Whether that reply is still streaming, so unbound pictures read as loading, not missing.
    @Entry var chatReplyStreaming: Bool = false
    @Entry var chatAPIClient: APIClient? = nil
}

// MARK: - Link Preview Store

/// The server-checked previews for each assistant reply. Vesper never shows a URL a reply names
/// directly: the server fetches it once, checks it (size, aspect, that it depicts what the reply
/// says) and serves its own copy at `/api/v1/link-previews/{id}/image`. Pictures, galleries,
/// product art and Markdown images all look their URL up here.
///
/// Mirrors the desktop's loader (`vesper-gpui` `shell/rich/previews.rs`): ask how many links the
/// reply has (`plan=true`), then fetch each by index, a few at a time, showing each as it lands.
@MainActor
@Observable
final class ChatLinkPreviewStore {
    static let shared = ChatLinkPreviewStore()

    struct Snapshot {
        var byURL: [String: API.LinkPreview] = [:]
        var loading = false
        var failed = false
        var loadedAt: Date?
    }

    enum Resolution: Equatable {
        case loading
        case ready(path: String)
        case unavailable
    }

    /// How long a reply's previews stay fresh, and how soon a failed lookup retries.
    static let freshFor: TimeInterval = 300
    static let retryAfter: TimeInterval = 15
    /// The server caps a reply at this many previewed links.
    static let maxLinks = 12
    static let parallelFetches = 6

    private(set) var byMessage: [String: Snapshot] = [:]
    @ObservationIgnored private var inFlight: Set<String> = []

    func snapshot(_ messageId: String) -> Snapshot {
        byMessage[messageId] ?? Snapshot()
    }

    /// Where the server serves the first of `urls` it has a checked image for.
    func resolve(messageId: String?, urls: [String]) -> Resolution {
        guard let messageId, !urls.isEmpty else { return .unavailable }
        let snap = snapshot(messageId)
        for url in urls {
            if let path = snap.byURL[url].flatMap({ Self.imagePath($0.imageUrl) }) {
                return .ready(path: path)
            }
        }
        if snap.loadedAt == nil || (snap.loading && urls.contains { snap.byURL[$0] == nil }) {
            return .loading
        }
        return .unavailable
    }

    func preview(messageId: String?, url: String) -> API.LinkPreview? {
        guard let messageId else { return nil }
        return byMessage[messageId]?.byURL[url]
    }

    /// Only the server's own preview image route; anything else a row carries is ignored.
    nonisolated static func imagePath(_ raw: String?) -> String? {
        guard let raw,
              raw.hasPrefix("/api/v1/link-previews/"),
              raw.hasSuffix("/image") else { return nil }
        let id = raw.dropFirst("/api/v1/link-previews/".count).dropLast("/image".count)
        guard !id.isEmpty, id.count <= 64,
              id.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-") }) else { return nil }
        return raw
    }

    /// Fetches a reply's previews when its copy is missing or stale. Safe to call from every
    /// picture of the reply: one lookup runs at a time per reply.
    func load(messageId: String?, client: APIClient?) async {
        guard let messageId, let client, !inFlight.contains(messageId) else { return }
        let current = snapshot(messageId)
        if let loadedAt = current.loadedAt,
           Date().timeIntervalSince(loadedAt) < (current.failed ? Self.retryAfter : Self.freshFor) {
            return
        }
        inFlight.insert(messageId)
        defer { inFlight.remove(messageId) }
        byMessage[messageId, default: Snapshot()].loading = true

        var failed = false
        do {
            let plan = try await client.send(API.listLinkPreviews(messageId: messageId, plan: true))
            if let count = plan.count {
                failed = await fetchEach(messageId: messageId, count: min(count, Self.maxLinks), client: client)
            } else {
                // An older server ignores `plan` and returns every preview at once.
                merge(plan.previews, into: messageId)
            }
        } catch {
            failed = true
        }
        var done = snapshot(messageId)
        done.loading = false
        done.failed = failed
        done.loadedAt = Date()
        byMessage[messageId] = done
    }

    /// Fetches previews `0..<count` with a few in flight, merging each as it arrives. Returns
    /// whether any failed, so the reply retries sooner.
    private func fetchEach(messageId: String, count: Int, client: APIClient) async -> Bool {
        guard count > 0 else { return false }
        var failed = false
        await withTaskGroup(of: [API.LinkPreview]?.self) { group in
            var next = 0
            func enqueue() {
                let index = next
                next += 1
                group.addTask {
                    try? await client.send(
                        API.listLinkPreviews(messageId: messageId, index: index),
                        timeout: 30
                    ).previews
                }
            }
            while next < min(count, Self.parallelFetches) { enqueue() }
            for await rows in group {
                if let rows {
                    merge(rows, into: messageId)
                } else {
                    failed = true
                }
                if next < count { enqueue() }
            }
        }
        return failed
    }

    private func merge(_ rows: [API.LinkPreview], into messageId: String) {
        guard !rows.isEmpty else { return }
        var snap = snapshot(messageId)
        for row in rows {
            snap.byURL[row.url] = row
        }
        byMessage[messageId] = snap
    }
}

// MARK: - Framed Picture

/// The look of a picture's frame, from the Rust lowering (`RbUiFrame`) or a default photo frame.
struct ChatPictureFrame: Equatable {
    var ratio: CGFloat
    var fit: RbUiFit
    var anchor: CGFloat
    var kind: RbUiFrameKind

    init(_ frame: RbUiFrame) {
        ratio = CGFloat(max(frame.ratio, 0.1))
        fit = frame.fit
        anchor = CGFloat(frame.anchor)
        kind = frame.kind
    }

    static let photo = ChatPictureFrame(ratio: 1.5, fit: .fill, anchor: 0.35, kind: .photo)
    static let product = ChatPictureFrame(ratio: 1, fit: .tile, anchor: 0.5, kind: .product)

    init(ratio: CGFloat, fit: RbUiFit, anchor: CGFloat, kind: RbUiFrameKind) {
        self.ratio = ratio
        self.fit = fit
        self.anchor = anchor
        self.kind = kind
    }

    var placeholderSymbol: String {
        switch kind {
        case .photo: "photo"
        case .person, .face: "person.crop.rectangle"
        case .group: "person.3"
        case .place: "mappin.and.ellipse"
        case .poster: "film"
        case .book: "book.closed"
        case .album: "music.note"
        case .product: "shippingbox"
        case .artwork: "paintpalette"
        case .food: "fork.knife"
        case .video: "play.rectangle"
        case .logo: "seal"
        }
    }
}

/// One picture a reply names, drawn from the server's checked copy at a fixed frame. `urls` are
/// the reply's candidates in order (a picture and its spares, or an image then its page); the
/// first the server has an image for is shown. A tap opens `link`.
struct ChatFramedPicture: View {
    let urls: [String]
    var link: String? = nil
    var title: String = ""
    var frame: ChatPictureFrame = .photo
    var pending: Bool = false
    var cornerRadius: CGFloat = 10
    var circular: Bool = false
    /// Off when the picture sits inside a control (a link card) that handles the tap itself.
    var tappable: Bool = true

    @Environment(\.chatReplyMessageId) private var messageId
    @Environment(\.chatAPIClient) private var client
    @Environment(\.openURL) private var openURL
    @State private var image: UIImage?
    @State private var failedPath: String?

    private var store: ChatLinkPreviewStore { .shared }

    private var resolution: ChatLinkPreviewStore.Resolution {
        if urls.isEmpty { return pending ? .loading : .unavailable }
        return store.resolve(messageId: messageId, urls: urls)
    }

    var body: some View {
        Color.clear
            .aspectRatio(frame.ratio, contentMode: .fit)
            .overlay { content }
            .clipShape(clip)
            .contentShape(clip)
            .onTapGesture { if tappable { open() } }
            .allowsHitTesting(tappable)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(title.isEmpty ? "Picture" : title)
            .accessibilityAddTraits(link == nil ? .isImage : [.isImage, .isLink])
            .task(id: messageId) {
                await store.load(messageId: messageId, client: client)
            }
            .task(id: readyPath) {
                await fetch()
            }
    }

    private var clip: AnyShape {
        circular ? AnyShape(Circle()) : AnyShape(RoundedRectangle(cornerRadius: cornerRadius))
    }

    private var readyPath: String? {
        if case .ready(let path) = resolution { return path }
        return nil
    }

    @ViewBuilder
    private var content: some View {
        if let image {
            framed(image)
        } else if readyPath != nil && failedPath != readyPath {
            placeholder(loading: true)
        } else if case .loading = resolution {
            placeholder(loading: true)
        } else {
            placeholder(loading: false)
        }
    }

    @ViewBuilder
    private func framed(_ image: UIImage) -> some View {
        switch frame.fit {
        case .fill:
            GeometryReader { geo in
                Image(uiImage: image)
                    .resizable()
                    .scaledToFill()
                    .frame(width: geo.size.width, height: geo.size.height, alignment: anchorAlignment(image))
                    .clipped()
            }
        case .backdrop:
            ZStack {
                Image(uiImage: image).resizable().scaledToFill().blur(radius: 18).opacity(0.6)
                Color.black.opacity(0.25)
                Image(uiImage: image).resizable().scaledToFit()
            }
        case .tile:
            ZStack {
                Color(.secondarySystemBackground)
                Image(uiImage: image).resizable().scaledToFit().padding(10)
            }
        }
    }

    /// Faces sit high in a tall picture's crop; the frame says how high.
    private func anchorAlignment(_ image: UIImage) -> Alignment {
        let tall = image.size.height > 0 && image.size.width / image.size.height < frame.ratio
        guard tall else { return .center }
        return frame.anchor < 0.42 ? .top : .center
    }

    private func placeholder(loading: Bool) -> some View {
        ZStack {
            Color.secondary.opacity(0.1)
            if loading {
                ProgressView()
            } else {
                Image(systemName: frame.placeholderSymbol)
                    .font(.title3)
                    .foregroundStyle(.tertiary)
            }
        }
    }

    private func fetch() async {
        guard let path = readyPath else { return }
        if let cached = CompanionImageCache.shared.image(for: path) {
            image = cached
            return
        }
        guard let client,
              let data = try? await client.fetchRaw(path, accept: "image/*"),
              let loaded = UIImage(data: data) else {
            failedPath = path
            return
        }
        CompanionImageCache.shared.store(loaded, for: path)
        image = loaded
    }

    private func open() {
        guard let raw = link ?? urls.first, let url = URL(string: raw),
              ["http", "https"].contains(url.scheme?.lowercased() ?? "") else { return }
        openURL(url)
    }
}

extension ChatFramedPicture {
    /// A picture from a lowered `ui` layout.
    init(_ picture: RbUiPicture, frame: RbUiFrame? = nil, cornerRadius: CGFloat = 10, circular: Bool = false) {
        self.init(
            urls: picture.url.map { [$0] } ?? [],
            link: picture.link,
            title: picture.title,
            frame: ChatPictureFrame(frame ?? picture.frame),
            pending: picture.pending,
            cornerRadius: cornerRadius,
            circular: circular
        )
    }

    /// A slot that shows the first of several pictures (a template's spares).
    init(spares: [RbUiPicture], frame: RbUiFrame, cornerRadius: CGFloat = 10, circular: Bool = false) {
        self.init(
            urls: spares.compactMap(\.url),
            link: spares.compactMap(\.link).first,
            title: spares.first?.title ?? "",
            frame: ChatPictureFrame(frame),
            pending: spares.contains(where: \.pending),
            cornerRadius: cornerRadius,
            circular: circular
        )
    }
}

import SwiftUI
import VesperCore

/// The person's Library on the phone: what their personas made and what they saved, filtered by
/// kind. Images open full screen, links open in Safari, and other files download to Quick Look
/// (with a share button).
struct LibraryView: View {
    let connection: CompanionConnectionManager

    @State private var filter: CompanionKnowledgeLogic.Library.Filter = .all
    @State private var linkQueue: LibraryLogic.LinkQueue = .toRead
    @State private var items: [API.LibraryItem] = []
    @State private var hasMore = false
    @State private var loading = false
    @State private var loadedOnce = false
    @State private var errorMessage: String?
    @State private var searchText = ""
    @State private var busy: Set<String> = []
    @State private var preview: ChatMediaPreview?
    @State private var imageItem: LibraryImageSelection?

    @Environment(\.openURL) private var openURL

    private var client: APIClient? { connection.apiClient }

    private var firstPageRequest: APIRequest<API.LibraryList> {
        API.listLibraryItems(kind: filter.kind)
    }

    private var shown: [API.LibraryItem] {
        let base = filter == .links
            ? LibraryLogic.links(items, queue: linkQueue, filter: .all)
            : items
        return CompanionKnowledgeLogic.Library.matching(base, search: searchText)
    }

    private let columns = [GridItem(.adaptive(minimum: 104), spacing: 8)]

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                filterBar
                if filter == .links {
                    Picker("Queue", selection: $linkQueue) {
                        Text("To Read (\(LibraryLogic.linkCount(items, queue: .toRead)))").tag(LibraryLogic.LinkQueue.toRead)
                        Text("Done (\(LibraryLogic.linkCount(items, queue: .done)))").tag(LibraryLogic.LinkQueue.done)
                    }
                    .pickerStyle(.segmented)
                }
                if let errorMessage {
                    Text(errorMessage)
                        .font(.callout)
                        .foregroundStyle(.red)
                }
                content
                if hasMore && searchText.isEmpty {
                    Button {
                        Task { await loadMore() }
                    } label: {
                        if loading { ProgressView() } else { Text("Load More") }
                    }
                    .frame(maxWidth: .infinity)
                    .disabled(loading)
                }
            }
            .padding()
        }
        .navigationTitle("Library")
        .searchable(text: $searchText, prompt: "Filter loaded items")
        .refreshable { await load() }
        .task(id: "\(filter.rawValue)|\(connection.state)") { await load() }
        .sheet(item: $preview) { ChatMediaPreviewSheet(preview: $0) }
        .sheet(item: $imageItem) { selection in
            LibraryImageSheet(client: client, item: selection.item)
        }
    }

    private var filterBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(CompanionKnowledgeLogic.Library.Filter.allCases) { option in
                    Button(option.label) { filter = option }
                        .buttonStyle(.bordered)
                        .tint(filter == option ? .accentColor : .secondary)
                        .controlSize(.small)
                }
            }
        }
    }

    @ViewBuilder
    private var content: some View {
        let visible = shown
        if visible.isEmpty {
            if loading && !loadedOnce {
                ProgressView()
                    .frame(maxWidth: .infinity, minHeight: 160)
            } else {
                ContentUnavailableView(
                    "Nothing Here",
                    systemImage: "photo.on.rectangle.angled",
                    description: Text(emptyText)
                )
            }
        } else if filter == .images {
            LazyVGrid(columns: columns, spacing: 8) {
                ForEach(visible, id: \.id) { item in
                    Button { open(item) } label: {
                        AuthenticatedRemoteImage(
                            client: client,
                            path: LibraryLogic.contentPath(item.id),
                            contentMode: .fill,
                            maxHeight: 120,
                            allowFullscreen: false
                        )
                        .frame(height: 120)
                        .clipped()
                    }
                    .buttonStyle(.plain)
                }
            }
        } else {
            LazyVStack(spacing: 8) {
                ForEach(visible, id: \.id) { item in
                    Button { open(item) } label: {
                        LibraryItemRow(item: item, client: client, busy: busy.contains(item.id))
                    }
                    .buttonStyle(.plain)
                    .contextMenu { contextActions(item) }
                }
            }
        }
    }

    private var emptyText: String {
        if !searchText.trimmingCharacters(in: .whitespaces).isEmpty { return "No loaded items match your search." }
        if filter == .links {
            return linkQueue == .toRead
                ? "Pages and videos you save from chats wait here until you've read them."
                : "Links you've finished show up here."
        }
        return filter.kind.map(LibraryLogic.emptyText) ?? "Images, files and links your personas make or you save show up here."
    }

    @ViewBuilder
    private func contextActions(_ item: API.LibraryItem) -> some View {
        if item.kind == .link {
            let done = LibraryLogic.isDone(item)
            Button {
                Task { await setLinkStatus(item, done: !done) }
            } label: {
                Label(done ? "Mark To Read" : "Mark Done", systemImage: done ? "arrow.uturn.backward" : "checkmark")
            }
            if let url = CompanionKnowledgeLogic.Library.linkURL(item) {
                ShareLink(item: url) { Label("Share Link", systemImage: "square.and.arrow.up") }
            }
        } else {
            Button {
                Task { await download(item) }
            } label: {
                Label("Open or Share", systemImage: "square.and.arrow.up")
            }
        }
    }

    private func open(_ item: API.LibraryItem) {
        if item.kind == .link {
            if let url = CompanionKnowledgeLogic.Library.linkURL(item) { openURL(url) }
        } else if CompanionKnowledgeLogic.Library.opensAsImage(item) {
            imageItem = LibraryImageSelection(item: item)
        } else {
            Task { await download(item) }
        }
    }

    private func download(_ item: API.LibraryItem) async {
        guard let client, !busy.contains(item.id) else { return }
        busy.insert(item.id)
        defer { busy.remove(item.id) }
        do {
            let url = try await ChatMediaFiles.localFile(
                client: client,
                path: LibraryLogic.contentPath(item.id),
                cacheKey: "library-\(item.id)",
                filename: item.filename,
                contentType: item.contentType
            )
            let kind = CompanionChatCardsLogic.mediaKind(contentType: item.contentType, filename: item.filename)
            preview = ChatMediaPreview(url: url, title: item.title.isEmpty ? item.filename : item.title, kind: kind)
            errorMessage = nil
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func setLinkStatus(_ item: API.LibraryItem, done: Bool) async {
        guard let client, !busy.contains(item.id) else { return }
        busy.insert(item.id)
        defer { busy.remove(item.id) }
        do {
            let status: API.LibraryLinkStatus = done ? .done : .toRead
            _ = try await client.send(API.setLibraryLinkStatus(itemId: item.id, body: API.LibraryLinkStatusSet(status: status)))
            if let index = items.firstIndex(where: { $0.id == item.id }) { items[index].linkStatus = status }
            errorMessage = nil
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func load() async {
        let store = connection.queryStore
        let kind = filter.kind
        let request = firstPageRequest
        if let cached = store.entry(request).data {
            items = cached.items
            hasMore = cached.hasMore
        } else {
            items = []
            hasMore = false
        }
        guard client != nil else { return }
        loading = true
        defer { loading = false }
        let entry = await store.refetch(request)
        // The filter may have changed while this was loading; that load owns the list now.
        guard kind == filter.kind else { return }
        if let data = entry.data, entry.error == nil {
            items = data.items
            hasMore = data.hasMore
            errorMessage = nil
            loadedOnce = true
        } else {
            errorMessage = entry.error?.userMessage ?? "Couldn't load your Library."
        }
    }

    private func loadMore() async {
        guard let client, !loading else { return }
        let kind = filter.kind
        loading = true
        defer { loading = false }
        do {
            let page = try await client.send(API.listLibraryItems(kind: kind, offset: items.count))
            guard kind == filter.kind else { return }
            items = CompanionKnowledgeLogic.Library.merged(items, page.items)
            hasMore = page.hasMore && !page.items.isEmpty
            errorMessage = nil
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

private struct LibraryImageSelection: Identifiable {
    let item: API.LibraryItem
    var id: String { item.id }
}

/// One Library item as a row: a thumbnail or type badge, its name and where it came from.
private struct LibraryItemRow: View {
    let item: API.LibraryItem
    let client: APIClient?
    let busy: Bool

    var body: some View {
        HStack(spacing: 12) {
            thumbnail
                .frame(width: 52, height: 52)
                .clipShape(RoundedRectangle(cornerRadius: 8))
            VStack(alignment: .leading, spacing: 3) {
                Text(item.title.isEmpty ? item.filename : item.title)
                    .font(.subheadline.weight(.medium))
                    .lineLimit(2)
                Text(subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 0)
            if busy {
                ProgressView()
            } else if item.kind == .link, LibraryLogic.isDone(item) {
                Image(systemName: "checkmark.circle.fill")
                    .foregroundStyle(.green)
            }
        }
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        .contentShape(RoundedRectangle(cornerRadius: 12))
    }

    private var subtitle: String {
        if item.kind == .link {
            return [item.site ?? item.url.map(LibraryLogic.host) ?? "", item.personaName ?? ""]
                .filter { !$0.isEmpty }
                .joined(separator: " · ")
        }
        let meta = LibraryLogic.fileMeta(item)
        return [meta, APIDate.timeline(item.createdAt)].filter { !$0.isEmpty }.joined(separator: " · ")
    }

    @ViewBuilder
    private var thumbnail: some View {
        if CompanionKnowledgeLogic.Library.opensAsImage(item) {
            AuthenticatedRemoteImage(
                client: client,
                path: LibraryLogic.contentPath(item.id),
                contentMode: .fill,
                maxHeight: 52,
                allowFullscreen: false
            )
        } else if item.kind == .video, item.hasPoster == true {
            AuthenticatedRemoteImage(
                client: client,
                path: LibraryLogic.posterPath(item.id),
                contentMode: .fill,
                maxHeight: 52,
                allowFullscreen: false
            )
        } else {
            ZStack {
                Color.accentColor.opacity(0.12)
                if item.kind == .link {
                    Image(systemName: item.videoId == nil ? "link" : "play.rectangle")
                        .foregroundStyle(Color.accentColor)
                } else {
                    Text(LibraryLogic.typeBadge(item.filename))
                        .font(.caption2.weight(.bold).monospaced())
                        .foregroundStyle(Color.accentColor)
                }
            }
        }
    }
}

/// A Library image full screen, pinch to zoom, with a share button for the downloaded file.
private struct LibraryImageSheet: View {
    let client: APIClient?
    let item: API.LibraryItem

    @Environment(\.dismiss) private var dismiss
    @State private var shareURL: URL?

    var body: some View {
        NavigationStack {
            ScrollView {
                AuthenticatedRemoteImage(
                    client: client,
                    path: LibraryLogic.contentPath(item.id),
                    maxHeight: nil,
                    allowFullscreen: true
                )
                .padding()
                Text(LibraryLogic.detailCaption(item))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .padding(.horizontal)
            }
            .navigationTitle(item.title.isEmpty ? item.filename : item.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    if let shareURL {
                        ShareLink(item: shareURL) { Image(systemName: "square.and.arrow.up") }
                    }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Done") { dismiss() }
                }
            }
            .task {
                guard let client else { return }
                shareURL = try? await ChatMediaFiles.localFile(
                    client: client,
                    path: LibraryLogic.contentPath(item.id),
                    cacheKey: "library-\(item.id)",
                    filename: item.filename,
                    contentType: item.contentType
                )
            }
        }
    }
}

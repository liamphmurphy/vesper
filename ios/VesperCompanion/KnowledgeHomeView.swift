import SwiftUI
import VesperCore

/// The Knowledge tab: search, today's daily note, Inbox captures, recent pages and the folder
/// browser, with pages opening in the reader.
struct KnowledgeHomeView: View {
    let connection: CompanionConnectionManager

    @State private var store: KnowledgeStore
    @State private var path: [KnowledgeRoute] = []
    @State private var searchText = ""
    @State private var searchResults: [KnowledgePageRow] = []
    @State private var searching = false
    @State private var searchError: String?
    @State private var openingDaily = false
    @State private var refreshTick = 0

    init(connection: CompanionConnectionManager) {
        self.connection = connection
        _store = State(initialValue: KnowledgeStore(connection: connection))
    }

    private var trimmedSearch: String {
        searchText.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    var body: some View {
        NavigationStack(path: $path) {
            List {
                if let message = store.errorMessage {
                    Text(message)
                        .font(.callout)
                        .foregroundStyle(.red)
                }
                if trimmedSearch.isEmpty {
                    homeSections
                } else {
                    searchSection
                }
            }
            .duskScreen()
            .navigationTitle("Knowledge")
            .searchable(text: $searchText, prompt: "Search pages")
            .navigationDestination(for: KnowledgeRoute.self) { route in
                switch route {
                case .page(let id):
                    KnowledgePageView(connection: connection, store: store, pageId: id) { path.append($0) }
                case .folder(let folder):
                    KnowledgeFolderView(store: store, folder: folder)
                }
            }
            .refreshable { await store.load() }
            .task(id: "\(connection.state)|\(refreshTick)") {
                // Server events come in bursts while agents write; reload once things settle.
                if refreshTick > 0 { try? await Task.sleep(for: .seconds(1)) }
                guard !Task.isCancelled else { return }
                await store.load(silent: refreshTick > 0)
            }
            .task(id: trimmedSearch) { await runSearch(trimmedSearch) }
            .onChange(of: connection.eventVersion) { _, _ in refreshTick += 1 }
            .onChange(of: AppRouter.shared.pendingKnowledgePageId, initial: true) { _, pageId in
                guard let pageId else { return }
                path = [.page(pageId)]
                AppRouter.shared.pendingKnowledgePageId = nil
            }
        }
    }

    @ViewBuilder
    private var homeSections: some View {
        Section {
            Button {
                Task { await openDailyNote() }
            } label: {
                HStack {
                    Label("Today", systemImage: "calendar")
                    Spacer()
                    if openingDaily { ProgressView() }
                }
            }
            .disabled(openingDaily || store.client == nil)
            NavigationLink(value: KnowledgeRoute.folder("")) {
                Label("Browse Folders", systemImage: "folder")
            }
        }

        let captures = CompanionKnowledgeLogic.Pages.inboxCaptures(store.pages)
        Section("Inbox (\(captures.count))") {
            if captures.isEmpty {
                Text(store.loadedOnce ? "Nothing waiting to be filed." : "Loading…")
                    .foregroundStyle(.secondary)
            }
            ForEach(captures.prefix(20)) { row in
                NavigationLink(value: KnowledgeRoute.page(row.id)) {
                    KnowledgePageRowView(row: row, showsFolder: false)
                }
            }
            if captures.count > 20 {
                NavigationLink(value: KnowledgeRoute.folder(CompanionKnowledgeLogic.Pages.inboxFolder)) {
                    Text("All \(captures.count) captures")
                }
            }
        }

        let recent = CompanionKnowledgeLogic.Pages.recent(store.pages)
        if !recent.isEmpty {
            Section("Recent") {
                ForEach(recent) { row in
                    NavigationLink(value: KnowledgeRoute.page(row.id)) {
                        KnowledgePageRowView(row: row)
                    }
                }
            }
        } else if store.loadedOnce && store.pages.isEmpty {
            ContentUnavailableView(
                "No Pages Yet",
                systemImage: "books.vertical",
                description: Text("Pages you and your personas write in Knowledge show up here.")
            )
        }
    }

    @ViewBuilder
    private var searchSection: some View {
        Section {
            if let searchError {
                Text(searchError)
                    .foregroundStyle(.red)
            } else if searching && searchResults.isEmpty {
                ProgressView()
                    .frame(maxWidth: .infinity)
            } else if searchResults.isEmpty {
                Text("No pages match \u{201C}\(trimmedSearch)\u{201D}.")
                    .foregroundStyle(.secondary)
            }
            ForEach(searchResults) { row in
                NavigationLink(value: KnowledgeRoute.page(row.id)) {
                    KnowledgePageRowView(row: row, showsSummary: true)
                }
            }
        }
    }

    private func runSearch(_ query: String) async {
        guard !query.isEmpty else {
            searchResults = []
            searchError = nil
            return
        }
        try? await Task.sleep(for: .milliseconds(300))
        guard !Task.isCancelled else { return }
        searching = true
        defer { searching = false }
        do {
            let rows = try await store.search(query)
            guard !Task.isCancelled else { return }
            searchResults = rows
            searchError = nil
        } catch {
            guard !Task.isCancelled else { return }
            searchError = KnowledgeStore.message(error)
        }
    }

    private func openDailyNote() async {
        openingDaily = true
        defer { openingDaily = false }
        do {
            let page = try await store.dailyNote()
            path.append(.page(page.id))
        } catch {
            store.errorMessage = KnowledgeStore.message(error)
        }
    }
}

/// One page in a list: its title, and where it lives or what it says.
struct KnowledgePageRowView: View {
    let row: KnowledgePageRow
    var showsFolder = true
    var showsSummary = false

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(row.title.isEmpty ? knShellNameOf(path: row.path) : row.title)
                .font(.body)
                .lineLimit(2)
            if showsSummary, !row.summary.isEmpty {
                Text(row.summary)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
            HStack(spacing: 6) {
                let folder = knShellParentOf(path: row.path)
                if showsFolder, !folder.isEmpty {
                    Label(folder, systemImage: "folder")
                        .lineLimit(1)
                }
                if !row.updatedAt.isEmpty {
                    Text(APIDate.timeline(row.updatedAt))
                }
                if row.pending > 0 {
                    Label("\(row.pending)", systemImage: "text.badge.checkmark")
                        .foregroundStyle(.orange)
                }
            }
            .font(.caption2)
            .foregroundStyle(.secondary)
        }
    }
}

/// One folder of the explorer tree: its subfolders, then its pages.
struct KnowledgeFolderView: View {
    let store: KnowledgeStore
    let folder: String

    var body: some View {
        let tree = KnowledgeShellLogic.buildTree(from: store.pages)
        let node = KnowledgeShellLogic.findFolder(at: folder, in: tree)
        List {
            if let node {
                if !node.folders.isEmpty {
                    Section("Folders") {
                        ForEach(node.folders) { sub in
                            NavigationLink(value: KnowledgeRoute.folder(sub.path)) {
                                LabeledContent {
                                    Text("\(sub.count)")
                                } label: {
                                    Label(sub.name, systemImage: sub.path == CompanionKnowledgeLogic.Pages.inboxFolder ? "tray" : "folder")
                                }
                            }
                        }
                    }
                }
                if !node.pages.isEmpty {
                    Section("Pages") {
                        ForEach(node.pages) { row in
                            NavigationLink(value: KnowledgeRoute.page(row.id)) {
                                KnowledgePageRowView(row: row, showsFolder: false)
                            }
                        }
                    }
                }
                if node.folders.isEmpty && node.pages.isEmpty {
                    ContentUnavailableView("Empty Folder", systemImage: "folder")
                }
            } else {
                ContentUnavailableView("Folder Not Found", systemImage: "folder.badge.questionmark")
            }
        }
        .duskScreen()
        .navigationTitle(folder.isEmpty ? "Folders" : knShellNameOf(path: folder))
        .refreshable { await store.load() }
    }
}

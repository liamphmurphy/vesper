import SwiftUI
import UIKit
import VesperCore

// MARK: - Chat List

struct ChatListView: View {
    let connection: CompanionConnectionManager

    @AppStorage(CompanionChatActionsLogic.pinnedDefaultsKey) private var pinsRaw = ""
    @State private var selectedPersonaId = ""
    @State private var selectedSpaceId = ""
    @State private var showArchived = false
    @State private var searchQuery = ""
    @State private var searchHits: [API.ChatSearchHit] = []
    @State private var searching = false
    @State private var errorMessage: String?
    @State private var showNewChat = false
    @State private var createdChatId: String?
    @State private var navigationPath = NavigationPath()
    @State private var watchedListKey: QueryKey?
    @State private var renameTarget: API.ChatSession?
    @State private var renameDraft = ""

    private static let personasRequest = API.listPersonas()
    private static let spacesRequest = API.listChatSpaces()

    private var listRequest: APIRequest<API.ListChatsResponse> {
        CompanionChatFilterLogic.listRequest(
            archived: showArchived,
            personaId: selectedPersonaId,
            spaceId: selectedSpaceId
        )
    }

    private var chats: [API.ChatSession] {
        connection.queryStore.entry(listRequest).data?.chats ?? []
    }

    private var personas: [API.Persona] {
        connection.queryStore.entry(Self.personasRequest).data?.personas ?? []
    }

    private var spaces: [API.ChatSpace] {
        connection.queryStore.entry(Self.spacesRequest).data?.spaces ?? []
    }

    private var pins: Set<String> {
        CompanionChatActionsLogic.decodePins(pinsRaw)
    }

    private var trimmedSearch: String {
        searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var hasActiveFilters: Bool {
        !selectedPersonaId.isEmpty || !selectedSpaceId.isEmpty || showArchived
    }

    private var displayedChats: [API.ChatSession] {
        CompanionChatFilterLogic.localFilter(chats, query: trimmedSearch)
    }

    var body: some View {
        NavigationStack(path: $navigationPath) {
            List {
                if let errorMessage {
                    Text(errorMessage)
                        .font(.callout)
                        .foregroundStyle(.red)
                }

                if !personas.isEmpty || !spaces.isEmpty || showArchived {
                    Section {
                        filterChipsBar
                            .listRowInsets(EdgeInsets(top: 4, leading: 12, bottom: 4, trailing: 12))
                            .listRowBackground(Color.clear)
                    }
                }

                if trimmedSearch.count >= 2 {
                    Section(searching ? "Searching messages…" : "Message matches (\(searchHits.count))") {
                        if searchHits.isEmpty && !searching {
                            Text("No messages matched “\(trimmedSearch)”.")
                                .font(.callout)
                                .foregroundStyle(.secondary)
                        } else {
                            ForEach(searchHits, id: \.messageId) { hit in
                                NavigationLink(value: CompanionChatFilterLogic.NavigationTarget(
                                    chatId: hit.chatId,
                                    initialTitle: hit.chatTitle.isEmpty ? "Chat" : hit.chatTitle,
                                    focusMessageId: hit.messageId
                                )) {
                                    SearchHitRow(hit: hit)
                                }
                            }
                        }
                    }
                }

                let listEntry = connection.queryStore.entry(listRequest)
                let split = CompanionChatActionsLogic.partitionPinned(displayedChats, pins: pins)
                if !split.pinned.isEmpty {
                    Section("Pinned") {
                        ForEach(split.pinned, id: \.id) { chat in
                            chatLink(chat, pinned: true)
                        }
                    }
                }

                Section(trimmedSearch.count >= 2 || !split.pinned.isEmpty ? "Chats" : "") {
                    if displayedChats.isEmpty && !listEntry.isFetching {
                        if let error = listEntry.error, listEntry.data == nil {
                            Text(error.userMessage)
                                .font(.callout)
                                .foregroundStyle(.red)
                        } else {
                            ContentUnavailableView(
                                hasActiveFilters || !trimmedSearch.isEmpty ? "No Matching Chats" : "No Chats Yet",
                                systemImage: "bubble.left.and.bubble.right",
                                description: Text(
                                    hasActiveFilters || !trimmedSearch.isEmpty
                                        ? "Try clearing a filter or searching for something else."
                                        : "Tap + to start a conversation with one of your personas."
                                )
                            )
                        }
                    } else {
                        ForEach(split.others, id: \.id) { chat in
                            chatLink(chat, pinned: false)
                        }
                    }
                }
            }
            .navigationTitle(showArchived ? "Archived Chats" : "Chats")
            .searchable(text: $searchQuery, prompt: "Search chats & messages")
            .navigationDestination(for: CompanionChatFilterLogic.NavigationTarget.self) { target in
                ChatDetailView(
                    connection: connection,
                    chatId: target.chatId,
                    initialTitle: target.initialTitle,
                    initialMessageId: target.focusMessageId
                )
            }
            .navigationDestination(for: String.self) { chatId in
                ChatDetailView(
                    connection: connection,
                    chatId: chatId,
                    initialTitle: chats.first(where: { $0.id == chatId })?.title ?? "Chat"
                )
            }
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        showNewChat = true
                    } label: {
                        Image(systemName: "square.and.pencil")
                    }
                    .disabled(connection.apiClient == nil)
                }
            }
            .refreshable { await refresh() }
            .onChange(of: AppRouter.shared.pendingChat, initial: true) { _, target in
                guard let target else { return }
                navigationPath = NavigationPath([target])
                AppRouter.shared.pendingChat = nil
            }
            .task(id: listRequest.key) { watchList() }
            .onDisappear {
                if let watchedListKey { connection.queryStore.stopObserving(watchedListKey) }
                watchedListKey = nil
            }
            .task(id: trimmedSearch) {
                await runSearch(query: trimmedSearch)
            }
            .alert("Rename Chat", isPresented: Binding(
                get: { renameTarget != nil },
                set: { if !$0 { renameTarget = nil } }
            )) {
                TextField("Title", text: $renameDraft)
                Button("Cancel", role: .cancel) { renameTarget = nil }
                Button("Save") {
                    if let target = renameTarget {
                        Task { await rename(target, to: renameDraft) }
                    }
                    renameTarget = nil
                }
            }
            .sheet(isPresented: $showNewChat) {
                NewChatSheet(
                    connection: connection,
                    spaceId: selectedSpaceId.isEmpty ? nil : selectedSpaceId,
                    defaultPersonaId: selectedPersonaId.isEmpty ? nil : selectedPersonaId
                ) { chat in
                    showNewChat = false
                    createdChatId = chat.id
                    connection.queryStore.invalidate(QueryInvalidation(resources: ["chats"]))
                }
            }
            .navigationDestination(item: $createdChatId) { chatId in
                ChatDetailView(
                    connection: connection,
                    chatId: chatId,
                    initialTitle: chats.first(where: { $0.id == chatId })?.title ?? "Chat"
                )
            }
        }
    }

    private var filterChipsBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                if !personas.isEmpty {
                    let activePersonaName = personas.first(where: { $0.id == selectedPersonaId })?.name
                    Menu {
                        Button("All personas") { selectedPersonaId = "" }
                        Divider()
                        ForEach(personas, id: \.id) { p in
                            Button {
                                selectedPersonaId = p.id
                            } label: {
                                if selectedPersonaId == p.id {
                                    Label(p.name, systemImage: "checkmark")
                                } else {
                                    Text(p.name)
                                }
                            }
                        }
                    } label: {
                        filterPill(
                            icon: "person.2",
                            label: activePersonaName ?? "Persona",
                            active: activePersonaName != nil
                        )
                    }
                }

                if !spaces.isEmpty {
                    let activeSpaceName = spaces.first(where: { $0.id == selectedSpaceId })?.name
                    Menu {
                        Button("All spaces") { selectedSpaceId = "" }
                        Divider()
                        ForEach(spaces, id: \.id) { s in
                            Button {
                                selectedSpaceId = s.id
                            } label: {
                                if selectedSpaceId == s.id {
                                    Label(s.name, systemImage: "checkmark")
                                } else {
                                    Text(s.name)
                                }
                            }
                        }
                    } label: {
                        filterPill(
                            icon: "square.stack.3d.up",
                            label: activeSpaceName ?? "Space",
                            active: activeSpaceName != nil
                        )
                    }
                }

                Button {
                    showArchived.toggle()
                } label: {
                    filterPill(
                        icon: "archivebox",
                        label: "Archived",
                        active: showArchived
                    )
                }
                .buttonStyle(.plain)

                if hasActiveFilters {
                    Button("Clear") {
                        selectedPersonaId = ""
                        selectedSpaceId = ""
                        showArchived = false
                    }
                    .font(.caption.weight(.medium))
                    .foregroundStyle(Color.accentColor)
                }
            }
        }
    }

    private func filterPill(icon: String, label: String, active: Bool) -> some View {
        HStack(spacing: 5) {
            Image(systemName: icon)
                .font(.caption2)
            Text(label)
                .font(.caption.weight(active ? .semibold : .regular))
                .lineLimit(1)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .foregroundStyle(active ? Color.accentColor : Color.secondary)
        .background(
            active ? Color.accentColor.opacity(0.14) : Color(.secondarySystemBackground),
            in: Capsule()
        )
    }

    @ViewBuilder
    private func chatLink(_ chat: API.ChatSession, pinned: Bool) -> some View {
        NavigationLink(value: CompanionChatFilterLogic.NavigationTarget(
            chatId: chat.id,
            initialTitle: chat.title.isEmpty ? "Chat" : chat.title
        )) {
            ChatRow(chat: chat, pinned: pinned)
        }
        .swipeActions(edge: .leading) {
            Button {
                togglePin(chat.id)
            } label: {
                Label(pinned ? "Unpin" : "Pin", systemImage: pinned ? "pin.slash" : "pin")
            }
            .tint(.orange)
        }
        .swipeActions(edge: .trailing) {
            Button {
                Task { await setArchived(chat, archived: !chat.archived) }
            } label: {
                Label(chat.archived ? "Unarchive" : "Archive", systemImage: chat.archived ? "tray.and.arrow.up" : "archivebox")
            }
            .tint(chat.archived ? .blue : .indigo)
        }
        .contextMenu {
            Button {
                togglePin(chat.id)
            } label: {
                Label(pinned ? "Unpin" : "Pin", systemImage: pinned ? "pin.slash" : "pin")
            }
            Button {
                renameDraft = chat.title
                renameTarget = chat
            } label: {
                Label("Rename…", systemImage: "pencil")
            }
            .disabled(connection.apiClient == nil)
            Button {
                Task { await setArchived(chat, archived: !chat.archived) }
            } label: {
                Label(chat.archived ? "Unarchive" : "Archive", systemImage: chat.archived ? "tray.and.arrow.up" : "archivebox")
            }
            .disabled(connection.apiClient == nil)
        }
    }

    /// Observing the list makes it refetch on every chat hint from `/events`; until the first
    /// answer it shows the local snapshot, so the list paints instantly and works offline.
    private func watchList() {
        let store = connection.queryStore
        if let watchedListKey { store.stopObserving(watchedListKey) }
        store.observe(listRequest)
        store.load(listRequest)
        watchedListKey = listRequest.key
        store.load(Self.personasRequest)
        store.load(Self.spacesRequest)
    }

    private func refresh() async {
        let store = connection.queryStore
        async let list = store.refetch(listRequest)
        async let personas = store.refetch(Self.personasRequest)
        async let spaces = store.refetch(Self.spacesRequest)
        _ = await (list, personas, spaces)
    }

    private func togglePin(_ chatId: String) {
        var next = pins
        if next.contains(chatId) { next.remove(chatId) } else { next.insert(chatId) }
        pinsRaw = CompanionChatActionsLogic.encodePins(next)
    }

    private func setArchived(_ chat: API.ChatSession, archived: Bool) async {
        await updateChat(chat, patch: API.ChatPatch(archived: archived, revision: chat.revision)) { list in
            list.chats.removeAll { $0.id == chat.id }
        }
    }

    private func rename(_ chat: API.ChatSession, to draft: String) async {
        guard let title = CompanionChatActionsLogic.renamedTitle(draft: draft, current: chat.title) else { return }
        await updateChat(chat, patch: API.ChatPatch(revision: chat.revision, title: title)) { list in
            if let idx = list.chats.firstIndex(where: { $0.id == chat.id }) {
                list.chats[idx].title = title
            }
        }
    }

    /// Applies `optimistic` to the visible list, sends the patch, and puts the list back if it fails.
    private func updateChat(
        _ chat: API.ChatSession,
        patch: API.ChatPatch,
        optimistic: (inout API.ListChatsResponse) -> Void
    ) async {
        guard let client = connection.apiClient else {
            errorMessage = APIError.unreachable.userMessage
            return
        }
        let store = connection.queryStore
        let request = listRequest
        let previous = store.entry(request).data
        if var updated = previous {
            optimistic(&updated)
            store.setData(updated, for: request)
        }
        do {
            let saved = try await client.send(API.updateChat(id: chat.id, body: patch))
            store.setData(saved, for: CompanionChatQueries.chat(chat.id))
            store.invalidate(QueryInvalidation(resources: ["chats"]))
            errorMessage = nil
        } catch {
            if let previous { store.setData(previous, for: request) }
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func runSearch(query: String) async {
        guard query.count >= 2, let client = connection.apiClient else {
            searchHits = []
            searching = false
            return
        }
        searching = true
        try? await Task.sleep(for: .milliseconds(220))
        guard !Task.isCancelled else { return }
        defer { searching = false }
        if let resp = try? await client.send(API.searchChats(q: query)) {
            searchHits = resp.hits
        }
    }
}

private struct SearchHitRow: View {
    let hit: API.ChatSearchHit

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Text(hit.chatTitle.isEmpty ? "Untitled chat" : hit.chatTitle)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                if let persona = hit.personaName, !persona.isEmpty {
                    Text(persona)
                        .font(.caption2)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Color.secondary.opacity(0.14), in: Capsule())
                        .foregroundStyle(.secondary)
                }
            }
            Text(CompanionChatFilterLogic.cleanSearchSnippet(hit.snippet))
                .font(.caption)
                .foregroundStyle(.secondary)
                .lineLimit(2)
        }
        .padding(.vertical, 2)
    }
}

struct ChatRow: View {
    let chat: API.ChatSession
    var pinned = false

    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(chat.title.isEmpty ? "Untitled chat" : chat.title)
                        .font(.body.weight(chat.unread > 0 ? .semibold : .regular))
                        .lineLimit(1)
                    if pinned {
                        Image(systemName: "pin.fill")
                            .font(.caption2)
                            .foregroundStyle(.orange)
                            .accessibilityLabel("Pinned")
                    }
                    if chat.temporary == true {
                        Image(systemName: "eye.slash")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    if chat.state == .running {
                        ProgressView()
                            .controlSize(.mini)
                    }
                }
                HStack(spacing: 6) {
                    Text(chat.persona?.name ?? chat.agent.name)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    if let spaceName = chat.space?.name, !spaceName.isEmpty {
                        Text("· \(spaceName)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    } else if let project = chat.project, !project.isEmpty {
                        Text("· \(project)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            Spacer()
            if chat.unread > 0 {
                Text("\(chat.unread)")
                    .font(.caption2.bold())
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(Color.accentColor, in: Capsule())
                    .foregroundStyle(.white)
            }
        }
        .padding(.vertical, 2)
    }
}

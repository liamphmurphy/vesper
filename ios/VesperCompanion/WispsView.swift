import SwiftUI
import VesperCore

struct WispsView: View {
    let connection: CompanionConnectionManager
    private let store = WispsStore.shared
    @State private var showingFinished = false

    var body: some View {
        List {
            if let error = store.feedError ?? store.settingsError {
                Section {
                    Text(error).foregroundStyle(.secondary)
                    Button("Retry") { Task { await store.refresh(connection) } }
                }
            }
            if store.settingsEnabled == false {
                Section {
                    Label("Background tasks are off", systemImage: "moon.zzz")
                    Text("To delegate or release a background task, turn on Background Tasks in Vesper on desktop (Settings → Personal → Background Tasks).")
                        .foregroundStyle(.secondary)
                }
            }
            if store.needsYou.failedKinds.contains(.inbox) {
                Section("Needs You") {
                    Text("Couldn’t load decisions. Pull to retry.")
                        .foregroundStyle(.secondary)
                }
            } else if !store.decisions.isEmpty {
                Section("Needs You") {
                    ForEach(store.decisions, id: \.id) { item in
                        NavigationLink {
                            NeedsYouDetailView(store: store.needsYou, route: .inbox(item.id))
                        } label: {
                            VStack(alignment: .leading, spacing: 4) {
                                Text(item.title)
                                if let summary = item.summary, !summary.isEmpty {
                                    Text(summary).font(.subheadline).foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                }
            }
            if store.loaded {
                let active = store.wisps.filter { !$0.isFinished }
                if active.isEmpty {
                    ContentUnavailableView("No Active Tasks", systemImage: "sparkles",
                                           description: Text("Delegate a task to review here."))
                } else {
                    Section("Active") { rows(active) }
                }
                let finished = store.wisps.filter(\.isFinished)
                if !finished.isEmpty {
                    DisclosureGroup("Finished (\(finished.count))", isExpanded: $showingFinished) {
                        rows(finished)
                    }
                }
            } else if store.feedError == nil {
                ProgressView("Loading Tasks…")
            }
        }
        .duskScreen()
        .navigationTitle("Background Tasks")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button("New Task", systemImage: "plus") {
                    AppRouter.shared.wispDraftRequest = WispDraftRequest()
                }
                .disabled(store.settingsEnabled != true || !connection.state.isConnected)
            }
        }
        .refreshable { await store.refresh(connection) }
        .task {
            if !store.loaded && !store.loading { await store.refresh(connection) }
        }
    }

    private func rows(_ wisps: [Wisp]) -> some View {
        ForEach(wisps) { wisp in
            NavigationLink {
                WispStatusView(initialWisp: wisp, store: store)
            } label: {
                VStack(alignment: .leading, spacing: 4) {
                    Label(wisp.title, systemImage: "sparkles")
                        .font(.headline)
                    Text("\(wisp.statusLabel) · \(wisp.lifetimeLabel)")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                    if let summary = wisp.lastSummary?.value, !summary.isEmpty {
                        Text(summary).font(.subheadline).lineLimit(2)
                    }
                    if let next = APIDate.parse(wisp.nextWakeAt?.value), !wisp.isFinished {
                        Text("Next check \(next.formatted(date: .abbreviated, time: .shortened))")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
    }
}

private struct WispStatusView: View {
    let initialWisp: Wisp
    let store: WispsStore
    @State private var detail: API.GoalStateBundle?
    @State private var error: String?

    var body: some View {
        let wisp = store.wisps.first { $0.id == initialWisp.id } ?? initialWisp
        let latest = detail?.latestCheck
        let summary = wisp.lastSummary?.value ?? latest?.verdict.summary
        let verdict = wisp.lastVerdict?.value ?? latest?.wakeVerdict.rawValue
        let nextWake = APIDate.parse(wisp.nextWakeAt?.value) ?? detail?.wakeSources?
            .filter(\.enabled).compactMap { APIDate.parse($0.nextWakeAt?.value) }.min()
        List {
            Section("Status") {
                LabeledContent("State", value: wisp.statusLabel)
                LabeledContent("Lifetime", value: wisp.lifetimeLabel)
                if let nextWake, !wisp.isFinished {
                    LabeledContent("Next check", value: nextWake.formatted(date: .abbreviated, time: .shortened))
                }
            }
            if let summary, !summary.isEmpty {
                Section("Latest Check") { Text(summary) }
            }
            if let verdict, !verdict.isEmpty {
                LabeledContent("Latest verdict", value: WispVerdict.label(verdict))
            }
            if let error {
                Text(error).foregroundStyle(.secondary)
                Button("Retry") { Task { await loadDetails() } }
            }
            let targetChatID = (wisp.streamOrChatID?.uuidString ?? wisp.chatId).lowercased()
            let openLabel = wisp.parentStreamChatId?.value != nil ? "Open Stream" : "Open Chat"
            Button(openLabel, systemImage: "bubble.left.and.bubble.right") {
                AppRouter.shared.openChat(id: targetChatID, title: wisp.title)
            }
        }
        .duskScreen()
        .navigationTitle(wisp.title)
        .navigationBarTitleDisplayMode(.inline)
        .task { await loadDetails() }
        .refreshable { await loadDetails() }
    }

    private func loadDetails() async {
        do {
            let connection = CompanionServices.connection
            guard let client = connection.apiClient else { throw WispError.disconnected }
            let response = try await client.send(WispAPI.chatGoal(initialWisp.chatId))
            guard !Task.isCancelled, connection.apiClient === client else { return }
            detail = response.goal?.id == initialWisp.id ? response : nil
            error = nil
        } catch {
            if !Task.isCancelled { self.error = WispsStore.message(error) }
        }
    }
}

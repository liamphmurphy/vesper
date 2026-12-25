import SwiftUI
import VesperCore

/// Inspector for queued offline mutations (Quick Captures, Chat Drafts, Calendar Events/Reminders,
/// and Saved Places) waiting to replay FIFO against the paired Mac.
struct OfflineQueueView: View {
    let connection: CompanionConnectionManager

    @State private var confirmClearAll = false
    @State private var syncBanner: String? = nil
    @State private var syncHapticTick = 0

    private var queue: OfflineActionQueue { connection.offlineQueue }
    private var isOnline: Bool { connection.apiClient != nil }

    var body: some View {
        List {
            statusSection

            if let syncBanner {
                Section {
                    Label(syncBanner, systemImage: "checkmark.circle.fill")
                        .font(.callout)
                        .foregroundStyle(.green)
                }
            }

            if let lastError = queue.lastFlushError, !lastError.isEmpty {
                Section("Last Sync Issue") {
                    Label(lastError, systemImage: "exclamationmark.triangle.fill")
                        .font(.callout)
                        .foregroundStyle(.orange)
                }
            }

            if queue.items.isEmpty {
                Section {
                    ContentUnavailableView(
                        "All Caught Up",
                        systemImage: "checkmark.icloud",
                        description: Text("Quick Captures, chat drafts, calendar edits, and saved places created offline appear here until synced to your server.")
                    )
                }
            } else {
                Section {
                    ForEach(queue.items) { item in
                        queueRow(item)
                            .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                                Button(role: .destructive) {
                                    queue.remove(id: item.id)
                                } label: {
                                    Label("Discard", systemImage: "trash")
                                }
                            }
                    }
                } header: {
                    Text("Queued in Replay Order (\(queue.items.count))")
                } footer: {
                    Text("Changes replay automatically in order when your iPhone reconnects to your server or returns to the foreground. Swipe left to discard an unsynced item.")
                }
            }
        }
        .duskScreen()
        .navigationTitle("Offline Sync Queue")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if !queue.items.isEmpty {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .destructive) {
                        confirmClearAll = true
                    } label: {
                        Text("Clear All")
                    }
                    .disabled(queue.isFlushing)
                }
            }
        }
        .confirmationDialog(
            "Discard all \(queue.pendingCount) queued offline change\(queue.pendingCount == 1 ? "" : "s")?",
            isPresented: $confirmClearAll,
            titleVisibility: .visible
        ) {
            Button("Discard All", role: .destructive) {
                queue.clearAll()
                syncBanner = nil
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("These offline edits have not synced to your server yet and cannot be recovered once discarded.")
        }
        .sensoryFeedback(.success, trigger: syncHapticTick)
    }

    private var statusSection: some View {
        Section {
            HStack(spacing: 12) {
                Image(systemName: isOnline ? "icloud.and.arrow.up.fill" : "icloud.slash.fill")
                    .font(.title3)
                    .foregroundStyle(isOnline ? Dusk.accent : .secondary)

                VStack(alignment: .leading, spacing: 3) {
                    Text(isOnline ? "Connected to Server" : "Server Unreachable")
                        .font(.subheadline.weight(.semibold))
                    if let lastSyncedAt = queue.lastSyncedAt {
                        Text("Last synced \(lastSyncedAt.formatted(.relative(presentation: .named)))")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    } else {
                        Text(
                            isOnline
                                ? (queue.items.isEmpty ? "Everything is synced." : "Ready to push queued edits.")
                                : "Edits stay safely persisted on this iPhone until reconnected."
                        )
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    }
                }

                Spacer()

                if isOnline && !queue.items.isEmpty {
                    Button {
                        Task { await syncNow() }
                    } label: {
                        if queue.isFlushing {
                            ProgressView()
                                .controlSize(.small)
                        } else {
                            Text("Sync Now")
                                .font(.caption.weight(.semibold))
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .disabled(queue.isFlushing)
                }
            }
            .padding(.vertical, 2)
        }
    }

    private func queueRow(_ item: OfflineQueuedAction) -> some View {
        HStack(alignment: .top, spacing: 12) {
            ZStack {
                RoundedRectangle(cornerRadius: 8)
                    .fill(categoryColor(item.category).opacity(0.15))
                    .frame(width: 32, height: 32)
                Image(systemName: item.systemImage)
                    .font(.subheadline)
                    .foregroundStyle(categoryColor(item.category))
            }

            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(item.kindLabel)
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(categoryColor(item.category))
                    Spacer(minLength: 4)
                    Text(item.createdAt.formatted(.relative(presentation: .named)))
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }
                Text(item.summary)
                    .font(.body)
                    .foregroundStyle(.primary)
                    .lineLimit(2)
            }
        }
        .padding(.vertical, 2)
    }

    private func categoryColor(_ category: OfflineActionCategory) -> Color {
        switch category {
        case .capture: return .teal
        case .chat: return .blue
        case .calendar: return .indigo
        case .places: return .orange
        }
    }

    private func syncNow() async {
        syncBanner = nil
        let flushed = await connection.syncOfflineQueueNow()
        if flushed > 0 {
            syncHapticTick += 1
            syncBanner = "Synced \(flushed) offline change\(flushed == 1 ? "" : "s") to your server."
        }
    }
}

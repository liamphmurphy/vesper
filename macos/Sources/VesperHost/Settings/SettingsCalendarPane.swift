import SwiftUI
import VesperCore

struct SettingsCalendarPane: View {
    let aux: SettingsContext

    @State private var sources: [CalendarSource] = []
    @State private var loadingSources = false
    @State private var busy = false
    @State private var syncingSourceId: String?
    @State private var togglingSourceId: String?
    @State private var statusMessage: String?
    @State private var errorMessage: String?

    @State private var name = ""
    @State private var caldavUrl = ""
    @State private var username = ""
    @State private var password = ""
    @State private var colorHex = "#6366F1"
    @State private var savingSource = false

    private let colorSwatches = ["#6366F1", "#10B981", "#F59E0B", "#EF4444", "#3B82F6", "#EC4899"]

    private var store: QueryStore? { aux.store }
    private var eventKit: EventKitBridge { EventKitBridge.shared }

    var body: some View {
        SettingsScrollContainer {
            SettingsPaneHeader(
                "Calendar & Reminders",
                subtitle: "Sync Apple Calendar & Reminders via EventKit and connect external CalDAV accounts so Vesper's Home agenda, Meeting Recorder, and chat personas stay up to date."
            ) {
                Button("Refresh") {
                    eventKit.refreshAuthorizationStatus()
                    Task { await loadSources() }
                }
                .disabled(loadingSources || busy)
            }

            if let errorMessage {
                SettingsBanner(tone: .blocked, title: "Calendar sync error", message: errorMessage)
            }
            if let statusMessage {
                SettingsBanner(tone: .done, title: statusMessage)
            }

            SettingsCard("Apple Calendar & Reminders (EventKit)") {
                HStack(alignment: .center, spacing: 12) {
                    Image(systemName: "applelogo")
                        .font(.title3)
                        .foregroundStyle(.primary)
                        .frame(width: 24)

                    VStack(alignment: .leading, spacing: 4) {
                        HStack(spacing: 6) {
                            Text("Local Apple Calendar & Reminders")
                                .font(.callout.weight(.medium))
                            SettingsBadge(
                                label: "Calendar: \(eventKit.calendarAuth.label)",
                                tone: eventKit.calendarAuth.isAuthorized ? .done : .neutral
                            )
                            SettingsBadge(
                                label: "Reminders: \(eventKit.remindersAuth.label)",
                                tone: eventKit.remindersAuth.isAuthorized ? .done : .neutral
                            )
                        }

                        if let syncedAt = eventKit.lastSyncedAt {
                            let c = eventKit.lastSyncedCounts
                            Text("Last synced \(syncedAt.formatted(date: .abbreviated, time: .shortened)) \u{00B7} \(c.eventsUpserted) events, \(c.remindersUpserted) reminders")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        } else {
                            Text("Grant access to push local macOS Calendar events and Reminders to Vesper and write back approved changes.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }

                        if let ekError = eventKit.lastError, !ekError.isEmpty {
                            Text(ekError)
                                .font(.caption)
                                .foregroundStyle(.red)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }

                    Spacer()

                    if !eventKit.calendarAuth.isAuthorized || !eventKit.remindersAuth.isAuthorized {
                        Button("Grant Access") {
                            Task { await requestEventKitAccess() }
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.small)
                        .disabled(eventKit.isSyncing)
                    }

                    if eventKit.calendarAuth.isAuthorized || eventKit.remindersAuth.isAuthorized {
                        Button(eventKit.isSyncing ? "Syncing\u{2026}" : "Sync Now") {
                            Task { await syncEventKitNow() }
                        }
                        .controlSize(.small)
                        .disabled(eventKit.isSyncing || store?.client == nil)
                    }
                }
            }

            SettingsCard("Configured Sources") {
                if loadingSources && sources.isEmpty {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text("Loading calendar sources\u{2026}")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                } else if sources.isEmpty {
                    Text("No external calendar sources configured yet. Add a CalDAV account below or grant EventKit access above.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(sources) { src in
                        HStack(alignment: .center, spacing: 10) {
                            Circle()
                                .fill(Color(cssHex: src.color) ?? .accentColor)
                                .frame(width: 10, height: 10)

                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 6) {
                                    Text(src.name)
                                        .font(.callout.weight(.medium))
                                    SettingsBadge(
                                        label: src.kind.uppercased(),
                                        tone: src.kind == "eventkit" ? .done : .neutral
                                    )
                                    if !src.enabled {
                                        SettingsBadge(label: "PAUSED", tone: .human)
                                    }
                                }

                                HStack(spacing: 8) {
                                    if !src.caldavUrl.isEmpty {
                                        Text(src.caldavUrl)
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                            .lineLimit(1)
                                            .truncationMode(.middle)
                                    }
                                    if let synced = src.lastSyncedAt, !synced.isEmpty {
                                        Text("\u{00B7} Synced \(APIDate.shortAgo(synced))")
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                    }
                                }

                                if !src.lastError.isEmpty {
                                    Text(src.lastError)
                                        .font(.caption)
                                        .foregroundStyle(.red)
                                        .lineLimit(2)
                                }
                            }

                            Spacer()

                            if src.kind == "caldav" {
                                Toggle(
                                    "Enabled",
                                    isOn: Binding(
                                        get: { src.enabled },
                                        set: { enabled in
                                            Task { await toggleSource(src, enabled: enabled) }
                                        }
                                    )
                                )
                                .labelsHidden()
                                .toggleStyle(.switch)
                                .controlSize(.small)
                                .disabled(busy || togglingSourceId != nil)
                                .help(src.enabled ? "Disable CalDAV source" : "Enable CalDAV source")

                                Button(syncingSourceId == src.id ? "Syncing\u{2026}" : "Sync Now") {
                                    Task { await syncCalDAV(src) }
                                }
                                .controlSize(.small)
                                .disabled(busy || syncingSourceId != nil || !src.enabled)
                            }

                            Button(role: .destructive) {
                                Task { await deleteSource(src) }
                            } label: {
                                Image(systemName: "trash")
                            }
                            .buttonStyle(.borderless)
                            .disabled(busy)
                            .help("Remove source")
                        }
                        .padding(.vertical, 4)

                        if src.id != sources.last?.id {
                            Divider()
                        }
                    }
                }
            }

            SettingsCard("Add CalDAV Source") {
                LabeledContent("Name") {
                    TextField("iCloud, Fastmail, Nextcloud\u{2026}", text: $name)
                        .textFieldStyle(.roundedBorder)
                }

                LabeledContent("Color") {
                    HStack(spacing: 8) {
                        ForEach(colorSwatches, id: \.self) { hex in
                            Button {
                                colorHex = hex
                            } label: {
                                Circle()
                                    .fill(Color(cssHex: hex) ?? .accentColor)
                                    .frame(width: 16, height: 16)
                                    .overlay(
                                        Circle()
                                            .stroke(Color.primary, lineWidth: colorHex == hex ? 2 : 0)
                                            .padding(-2)
                                    )
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }

                LabeledContent("CalDAV URL") {
                    TextField("https://caldav.icloud.com/...", text: $caldavUrl)
                        .textFieldStyle(.roundedBorder)
                }

                LabeledContent("Username") {
                    TextField("user@example.com", text: $username)
                        .textFieldStyle(.roundedBorder)
                }

                LabeledContent("App-Specific Password") {
                    SecureField("Password", text: $password)
                        .textFieldStyle(.roundedBorder)
                }

                Text("Credentials are stored encrypted at rest (AES-256-GCM) and never shared with agent VMs.")
                    .font(.caption)
                    .foregroundStyle(.secondary)

                HStack {
                    Spacer()
                    Button(savingSource ? "Adding\u{2026}" : "Add CalDAV Source") {
                        Task { await addCalDAVSource() }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(
                        savingSource
                            || name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                            || caldavUrl.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    )
                }
            }
        }
        .onAppear {
            eventKit.refreshAuthorizationStatus()
            Task { await loadSources() }
        }
    }

    private func loadSources() async {
        guard let client = store?.client else { return }
        loadingSources = true
        defer { loadingSources = false }
        do {
            let resp = try await client.send(CalendarAPI.listSources())
            sources = resp.sources
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func requestEventKitAccess() async {
        errorMessage = nil
        statusMessage = nil
        let granted = await eventKit.requestAccess()
        if granted, let client = store?.client {
            eventKit.startBackgroundSync(using: client)
            statusMessage = "Apple Calendar & Reminders access granted."
            await loadSources()
        }
    }

    private func syncEventKitNow() async {
        guard let client = store?.client else { return }
        errorMessage = nil
        statusMessage = nil
        if let res = await eventKit.syncNow(using: client) {
            statusMessage = "Synced Apple Calendar & Reminders: \(res.eventsUpserted) events, \(res.remindersUpserted) reminders."
            await loadSources()
        }
    }

    private func addCalDAVSource() async {
        guard let client = store?.client else { return }
        savingSource = true
        errorMessage = nil
        statusMessage = nil
        defer { savingSource = false }
        let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            _ = try await client.send(
                CalendarAPI.upsertSource(
                    kind: "caldav",
                    name: trimmedName,
                    caldavUrl: caldavUrl.trimmingCharacters(in: .whitespacesAndNewlines),
                    username: username.trimmingCharacters(in: .whitespacesAndNewlines),
                    password: password.isEmpty ? nil : password,
                    color: colorHex,
                    enabled: true
                )
            )
            name = ""
            caldavUrl = ""
            username = ""
            password = ""
            statusMessage = "Added CalDAV source \(trimmedName)."
            await loadSources()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func toggleSource(_ source: CalendarSource, enabled: Bool) async {
        guard let client = store?.client else { return }
        togglingSourceId = source.id
        errorMessage = nil
        statusMessage = nil
        defer { togglingSourceId = nil }
        do {
            let updated = try await client.send(
                CalendarAPI.upsertSource(
                    id: source.id,
                    kind: source.kind,
                    name: source.name,
                    caldavUrl: source.caldavUrl.isEmpty ? nil : source.caldavUrl,
                    username: source.username.isEmpty ? nil : source.username,
                    password: nil,
                    color: source.color,
                    enabled: enabled
                )
            )
            if let idx = sources.firstIndex(where: { $0.id == updated.id }) {
                sources[idx] = updated
            }
            statusMessage = enabled ? "Enabled \(source.name)." : "Paused \(source.name)."
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func syncCalDAV(_ source: CalendarSource) async {
        guard let client = store?.client else { return }
        syncingSourceId = source.id
        errorMessage = nil
        statusMessage = nil
        defer { syncingSourceId = nil }
        do {
            let res = try await client.send(CalendarAPI.syncCalDAVSource(id: source.id), timeout: 60)
            statusMessage = "Synced \(source.name): \(res.eventsUpserted) events, \(res.remindersUpserted) reminders."
            await loadSources()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func deleteSource(_ source: CalendarSource) async {
        guard let client = store?.client else { return }
        busy = true
        errorMessage = nil
        statusMessage = nil
        defer { busy = false }
        do {
            _ = try await client.send(CalendarAPI.deleteSource(id: source.id))
            sources.removeAll { $0.id == source.id }
            statusMessage = "Removed \(source.name)."
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

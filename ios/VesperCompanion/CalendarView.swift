import SwiftUI
import VesperCore

/// Offline-first iOS Calendar, Events & Reminders screen.
/// Reads cached SQLite snapshots from `connection.queryStore`, projects pending local edits from
/// `connection.offlineQueue`, and syncs automatically to the paired Mac on reconnect.
struct CalendarView: View {
    let connection: CompanionConnectionManager

    private enum Mode: String, CaseIterable {
        case agenda = "Agenda"
        case reminders = "Reminders"
    }

    @State private var mode: Mode = .agenda
    @State private var agendaRange: CompanionAgendaRange = .week
    @State private var anchorDate = Calendar.current.startOfDay(for: Date())
    @State private var searchQuery = ""
    @State private var selectedCalendarName: String? = nil
    @State private var showCompletedReminders = false

    @State private var quickReminderTitle = ""
    @State private var showNewEventSheet = false
    @State private var editingEvent: CalendarEvent? = nil
    @State private var showNewReminderSheet = false
    @State private var editingReminder: CalendarReminder? = nil

    @State private var loading = false
    @State private var errorMessage: String? = nil
    @State private var statusBanner: String? = nil
    @State private var busyProposalIds: Set<String> = []
    @State private var hapticTick = 0

    private var eventsRequest: APIRequest<CalendarEventListResponse> {
        CompanionOfflineCalendarMapsLogic.offlineEventsRequest(referenceDate: anchorDate)
    }

    private var prevEventsRequest: APIRequest<CalendarEventListResponse> {
        CompanionOfflineCalendarMapsLogic.previousMonthEventsRequest(referenceDate: anchorDate)
    }

    private static let remindersRequest = CompanionOfflineCalendarMapsLogic.offlineRemindersRequest()
    private static let placesRequest = CompanionOfflineCalendarMapsLogic.offlinePlacesRequest()
    private static let sourcesRequest = CompanionOfflineCalendarMapsLogic.offlineSourcesRequest()
    private static let proposalsRequest = CalendarAPI.listProposals(status: "pending", limit: 50)

    private var cachedEvents: [CalendarEvent] {
        if let data = connection.queryStore.entry(eventsRequest).data {
            return data.events
        }
        if let fallback = connection.queryStore.entry(prevEventsRequest).data {
            return fallback.events
        }
        return []
    }

    private var eventOverlay: OfflineOverlayResult<CalendarEvent> {
        CompanionOfflineCalendarMapsLogic.applyEventOverlay(
            cached: cachedEvents,
            queue: connection.offlineQueue.items
        )
    }

    private var reminderOverlay: OfflineOverlayResult<CalendarReminder> {
        CompanionOfflineCalendarMapsLogic.applyReminderOverlay(
            cached: connection.queryStore.entry(Self.remindersRequest).data?.reminders ?? [],
            queue: connection.offlineQueue.items
        )
    }

    private var placeOverlay: OfflineOverlayResult<SavedPlace> {
        CompanionOfflineCalendarMapsLogic.applyPlaceOverlay(
            cached: connection.queryStore.entry(Self.placesRequest).data?.places ?? [],
            queue: connection.offlineQueue.items
        )
    }

    private var sources: [CalendarSource] {
        connection.queryStore.entry(Self.sourcesRequest).data?.sources ?? []
    }

    private var proposals: [CalendarProposal] {
        connection.queryStore.entry(Self.proposalsRequest).data?.proposals ?? []
    }

    private var knownCalendars: [(name: String, color: String)] {
        CalendarLogic.knownCalendars(from: eventOverlay.items, sources: sources)
    }

    private var knownReminderLists: [String] {
        let names = Set(reminderOverlay.items.map {
            let trimmed = $0.listName.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? "Reminders" : trimmed
        })
        return names.sorted { $0.localizedCaseInsensitiveCompare($1) == .orderedAscending }
    }

    private var visibleEvents: [CalendarEvent] {
        let windowed = CompanionOfflineCalendarMapsLogic.events(
            in: eventOverlay.items,
            range: agendaRange,
            anchorDate: anchorDate
        )
        let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return windowed.filter { ev in
            guard ev.status.lowercased() != "cancelled" else { return false }
            if let filterCal = selectedCalendarName, !filterCal.isEmpty {
                let name = ev.calendarName.trimmingCharacters(in: .whitespacesAndNewlines)
                let effective = name.isEmpty ? "Calendar" : name
                if effective.caseInsensitiveCompare(filterCal) != .orderedSame { return false }
            }
            guard !q.isEmpty else { return true }
            return ev.title.lowercased().contains(q)
                || ev.location.lowercased().contains(q)
                || ev.locationTitle.lowercased().contains(q)
                || ev.notes.lowercased().contains(q)
                || ev.calendarName.lowercased().contains(q)
        }
    }

    private var visibleReminders: [CalendarReminder] {
        let base = showCompletedReminders ? reminderOverlay.items : reminderOverlay.items.filter { !$0.completed }
        let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return base }
        return base.filter { rem in
            rem.title.lowercased().contains(q)
                || rem.listName.lowercased().contains(q)
                || rem.notes.lowercased().contains(q)
        }
    }

    private var pendingCalendarSyncCount: Int {
        connection.offlineQueue.items.filter { $0.category == .calendar }.count
    }

    private var isOnline: Bool {
        connection.apiClient != nil
    }

    var body: some View {
        List {
            syncAndStatusSection

            if let errorMessage {
                Section {
                    Label(errorMessage, systemImage: "exclamationmark.triangle.fill")
                        .font(.callout)
                        .foregroundStyle(.red)
                }
            }

            if let statusBanner {
                Section {
                    HStack {
                        Label(statusBanner, systemImage: "checkmark.circle.fill")
                            .font(.callout)
                            .foregroundStyle(.green)
                        Spacer()
                        Button {
                            self.statusBanner = nil
                        } label: {
                            Image(systemName: "xmark")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                    }
                }
            }

            Section {
                Picker("View", selection: $mode) {
                    ForEach(Mode.allCases, id: \.self) { m in
                        Text(m.rawValue).tag(m)
                    }
                }
                .pickerStyle(.segmented)
                .listRowInsets(EdgeInsets(top: 6, leading: 16, bottom: 6, trailing: 16))
            }

            if mode == .agenda {
                agendaControlsSection
                proposalsSection
                agendaEventsSections
            } else {
                quickAddReminderSection
                remindersSections
            }
        }
        .navigationTitle("Calendar")
        .searchable(text: $searchQuery, prompt: mode == .agenda ? "Search events" : "Search reminders")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Button {
                        showNewEventSheet = true
                    } label: {
                        Label("New Event", systemImage: "calendar.badge.plus")
                    }
                    Button {
                        showNewReminderSheet = true
                    } label: {
                        Label("New Reminder", systemImage: "checklist")
                    }
                    if mode == .agenda && !knownCalendars.isEmpty {
                        Divider()
                        Menu("Filter Calendar") {
                            Button {
                                selectedCalendarName = nil
                            } label: {
                                if selectedCalendarName == nil {
                                    Label("All Calendars", systemImage: "checkmark")
                                } else {
                                    Text("All Calendars")
                                }
                            }
                            ForEach(knownCalendars, id: \.name) { cal in
                                Button {
                                    selectedCalendarName = cal.name
                                } label: {
                                    if selectedCalendarName?.caseInsensitiveCompare(cal.name) == .orderedSame {
                                        Label(cal.name, systemImage: "checkmark")
                                    } else {
                                        Text(cal.name)
                                    }
                                }
                            }
                        }
                    }
                    if mode == .reminders {
                        Divider()
                        Button {
                            showCompletedReminders.toggle()
                        } label: {
                            Label(
                                showCompletedReminders ? "Hide Completed" : "Show Completed",
                                systemImage: showCompletedReminders ? "eye.slash" : "eye"
                            )
                        }
                    }
                } label: {
                    Image(systemName: "plus")
                }
                .accessibilityLabel("Add calendar item")
            }
        }
        .sensoryFeedback(.success, trigger: hapticTick)
        .refreshable { await refreshAll() }
        .task(id: "\(connection.state)|\(String(describing: eventsRequest.key))") {
            await refreshAll(silent: !cachedEvents.isEmpty)
        }
        .onChange(of: connection.eventVersion) { _, _ in
            Task { await refreshAll(silent: true) }
        }
        .sheet(isPresented: $showNewEventSheet) {
            CalendarEventEditorSheet(
                existing: nil,
                initialDate: anchorDate,
                knownCalendars: knownCalendars,
                savedPlaces: placeOverlay.items,
                isOnline: isOnline,
                onCreate: { body in await createEvent(body) },
                onUpdate: { _, _, _ in false }
            )
        }
        .sheet(item: $editingEvent) { ev in
            CalendarEventEditorSheet(
                existing: ev,
                initialDate: anchorDate,
                knownCalendars: knownCalendars,
                savedPlaces: placeOverlay.items,
                isOnline: isOnline,
                onCreate: { _ in false },
                onUpdate: { id, title, body in await updateEvent(id: id, title: title, body: body) },
                onDelete: { target in await deleteEvent(target) }
            )
        }
        .sheet(isPresented: $showNewReminderSheet) {
            CalendarReminderEditorSheet(
                existing: nil,
                knownLists: knownReminderLists,
                isOnline: isOnline,
                onCreate: { body in await createReminder(body) },
                onUpdate: { _, _, _ in false }
            )
        }
        .sheet(item: $editingReminder) { rem in
            CalendarReminderEditorSheet(
                existing: rem,
                knownLists: knownReminderLists,
                isOnline: isOnline,
                onCreate: { _ in false },
                onUpdate: { id, title, body in await updateReminder(id: id, title: title, body: body) },
                onDelete: { target in await deleteReminder(target) }
            )
        }
    }

    // MARK: - Sections

    @ViewBuilder
    private var syncAndStatusSection: some View {
        if !isOnline || pendingCalendarSyncCount > 0 {
            Section {
                HStack(spacing: 10) {
                    Image(systemName: isOnline ? "arrow.triangle.2.circlepath.circle.fill" : "icloud.slash.fill")
                        .foregroundStyle(isOnline ? .orange : .secondary)
                    VStack(alignment: .leading, spacing: 2) {
                        if !isOnline {
                            Text("Offline Mode")
                                .font(.subheadline.weight(.semibold))
                            Text(
                                pendingCalendarSyncCount > 0
                                    ? "\(pendingCalendarSyncCount) calendar change\(pendingCalendarSyncCount == 1 ? "" : "s") queued to sync when your Mac connects."
                                    : "Showing cached calendar. Edits you make here sync automatically when your Mac connects."
                            )
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        } else {
                            Text("\(pendingCalendarSyncCount) Pending Sync")
                                .font(.subheadline.weight(.semibold))
                            Text("Waiting to push offline calendar edits to your Mac.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    Spacer()
                    if isOnline && pendingCalendarSyncCount > 0 {
                        Button {
                            Task { await syncPendingNow() }
                        } label: {
                            if connection.offlineQueue.isFlushing {
                                ProgressView()
                                    .controlSize(.small)
                            } else {
                                Text("Sync")
                                    .font(.caption.weight(.semibold))
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.small)
                        .disabled(connection.offlineQueue.isFlushing)
                    } else if pendingCalendarSyncCount > 0 {
                        NavigationLink(value: MoreRoute.offlineQueue) {
                            Text("Queue")
                                .font(.caption.weight(.semibold))
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                }
                .padding(.vertical, 2)
            }
        }
    }

    private var agendaControlsSection: some View {
        Section {
            VStack(spacing: 10) {
                Picker("Range", selection: $agendaRange) {
                    ForEach(CompanionAgendaRange.allCases, id: \.self) { r in
                        Text(r.label).tag(r)
                    }
                }
                .pickerStyle(.segmented)

                HStack {
                    Button {
                        stepDate(by: -1)
                    } label: {
                        Image(systemName: "chevron.left")
                            .frame(width: 28, height: 28)
                    }
                    .buttonStyle(.bordered)
                    .accessibilityLabel("Previous")

                    Spacer()

                    VStack(spacing: 2) {
                        Text(dateWindowTitle)
                            .font(.subheadline.weight(.semibold))
                        if let cal = selectedCalendarName {
                            Text("Filtered: \(cal)")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                        }
                    }

                    Spacer()

                    Button("Today") {
                        anchorDate = Calendar.current.startOfDay(for: Date())
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)

                    Button {
                        stepDate(by: 1)
                    } label: {
                        Image(systemName: "chevron.right")
                            .frame(width: 28, height: 28)
                    }
                    .buttonStyle(.bordered)
                    .accessibilityLabel("Next")
                }
            }
            .padding(.vertical, 2)
        }
    }

    @ViewBuilder
    private var proposalsSection: some View {
        if !proposals.isEmpty {
            Section("Suggested by Personas (\(proposals.count))") {
                ForEach(proposals) { prop in
                    let summary = CalendarLogic.proposalSummary(prop)
                    let busy = busyProposalIds.contains(prop.id)
                    VStack(alignment: .leading, spacing: 6) {
                        Text(summary.title)
                            .font(.body.weight(.semibold))
                        if !summary.detail.isEmpty {
                            Text(summary.detail)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        HStack(spacing: 10) {
                            Button {
                                Task { await decideProposal(prop, approve: true) }
                            } label: {
                                Label("Approve", systemImage: "checkmark")
                                    .font(.caption.weight(.semibold))
                            }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.small)
                            .disabled(busy || !isOnline)

                            Button(role: .destructive) {
                                Task { await decideProposal(prop, approve: false) }
                            } label: {
                                Label("Reject", systemImage: "xmark")
                                    .font(.caption.weight(.semibold))
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .disabled(busy || !isOnline)

                            if !isOnline {
                                Text("Connect to decide")
                                    .font(.caption2)
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                    .padding(.vertical, 4)
                }
            }
        }
    }

    @ViewBuilder
    private var agendaEventsSections: some View {
        let grouped = CalendarLogic.groupEventsByDay(visibleEvents)
        if grouped.isEmpty {
            Section {
                ContentUnavailableView(
                    searchQuery.isEmpty ? "No Events" : "No Matching Events",
                    systemImage: "calendar",
                    description: Text(
                        searchQuery.isEmpty
                            ? "Tap + to schedule an event. Events created offline sync automatically when your Mac connects."
                            : "Try another search or switch the date range."
                    )
                )
            }
        } else {
            ForEach(grouped, id: \.dayKey) { group in
                Section(CalendarLogic.formatDayHeader(group.dayKey)) {
                    ForEach(group.events) { ev in
                        let isPending = eventOverlay.pendingIds.contains(ev.id)
                        let resolvedLoc = CompanionOfflineCalendarMapsLogic.resolveLocation(for: ev, places: placeOverlay.items)

                        Button {
                            editingEvent = ev
                        } label: {
                            eventRow(ev, isPending: isPending, resolvedLocation: resolvedLoc)
                        }
                        .buttonStyle(.plain)
                        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                            Button(role: .destructive) {
                                Task { _ = await deleteEvent(ev) }
                            } label: {
                                Label("Delete", systemImage: "trash")
                            }
                        }
                        .swipeActions(edge: .leading, allowsFullSwipe: true) {
                            if let resolvedLoc {
                                Button {
                                    IOSCalendarStyle.openInAppleMaps(
                                        title: resolvedLoc.title,
                                        lat: resolvedLoc.lat,
                                        lng: resolvedLoc.lng
                                    )
                                } label: {
                                    Label("Directions", systemImage: "map.fill")
                                }
                                .tint(.blue)
                            }
                        }
                    }
                }
            }
        }
    }

    private func eventRow(
        _ ev: CalendarEvent,
        isPending: Bool,
        resolvedLocation: ResolvedEventLocation?
    ) -> some View {
        HStack(alignment: .top, spacing: 10) {
            RoundedRectangle(cornerRadius: 2)
                .fill(IOSCalendarStyle.color(from: ev.calendarColor))
                .frame(width: 4)
                .padding(.vertical, 2)

            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(ev.title.isEmpty ? "Untitled Event" : ev.title)
                        .font(.body.weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(2)
                    Spacer(minLength: 4)
                    if isPending {
                        Label("Pending sync", systemImage: "arrow.triangle.2.circlepath")
                            .font(.caption2.weight(.semibold))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(Color.orange.opacity(0.16), in: Capsule())
                            .foregroundStyle(.orange)
                    }
                }

                HStack(spacing: 8) {
                    Text(CalendarLogic.formatTimeRange(startISO: ev.startAt, endISO: ev.endAt, allDay: ev.allDay))
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                    if !ev.calendarName.isEmpty {
                        Text("\u{00B7} \(ev.calendarName)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                }

                let locDisplay = !ev.locationTitle.isEmpty ? ev.locationTitle : ev.location
                if !locDisplay.isEmpty {
                    HStack(spacing: 4) {
                        Image(systemName: resolvedLocation != nil ? "mappin.and.ellipse" : "location")
                            .font(.caption2)
                            .foregroundStyle(resolvedLocation != nil ? Color.accentColor : .secondary)
                        Text(locDisplay)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                }
            }
        }
        .padding(.vertical, 3)
    }

    private var quickAddReminderSection: some View {
        Section {
            HStack(spacing: 10) {
                TextField("Quick add reminder…", text: $quickReminderTitle)
                    .submitLabel(.done)
                    .onSubmit {
                        Task { await quickAddReminder() }
                    }
                Button {
                    Task { await quickAddReminder() }
                } label: {
                    Image(systemName: "plus.circle.fill")
                        .font(.title3)
                }
                .disabled(quickReminderTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .accessibilityLabel("Add reminder")
            }
        }
    }

    @ViewBuilder
    private var remindersSections: some View {
        let open = visibleReminders.filter { !$0.completed }
        let completed = visibleReminders.filter { $0.completed }
        let buckets = CalendarLogic.partitionReminders(open)

        if open.isEmpty && completed.isEmpty {
            Section {
                ContentUnavailableView(
                    "No Reminders",
                    systemImage: "checklist",
                    description: Text("Add a reminder above or tap +. Reminders added or checked off offline sync when your Mac connects.")
                )
            }
        } else {
            if !buckets.overdue.isEmpty {
                reminderSection(title: "Overdue", items: buckets.overdue, accent: .red)
            }
            if !buckets.today.isEmpty {
                reminderSection(title: "Today", items: buckets.today, accent: .orange)
            }
            if !buckets.upcoming.isEmpty {
                reminderSection(title: "Upcoming", items: buckets.upcoming, accent: .blue)
            }
            if !buckets.noDue.isEmpty {
                reminderSection(title: "Anytime", items: buckets.noDue, accent: .secondary)
            }
            if showCompletedReminders && !completed.isEmpty {
                reminderSection(title: "Completed", items: completed, accent: .green)
            }
        }
    }

    private func reminderSection(title: String, items: [CalendarReminder], accent: Color) -> some View {
        Section {
            ForEach(items) { rem in
                let isPending = reminderOverlay.pendingIds.contains(rem.id)
                HStack(spacing: 12) {
                    Button {
                        Task { await toggleReminder(rem) }
                    } label: {
                        Image(systemName: rem.completed ? "checkmark.circle.fill" : "circle")
                            .font(.title3)
                            .foregroundStyle(rem.completed ? .green : accent)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(rem.completed ? "Mark incomplete" : "Mark complete")

                    Button {
                        editingReminder = rem
                    } label: {
                        VStack(alignment: .leading, spacing: 3) {
                            HStack(spacing: 6) {
                                Text(rem.title.isEmpty ? "Untitled Reminder" : rem.title)
                                    .font(.body)
                                    .strikethrough(rem.completed)
                                    .foregroundStyle(rem.completed ? .secondary : .primary)
                                Spacer(minLength: 4)
                                if isPending {
                                    Image(systemName: "arrow.triangle.2.circlepath")
                                        .font(.caption2)
                                        .foregroundStyle(.orange)
                                }
                            }
                            HStack(spacing: 8) {
                                if let dueAt = rem.dueAt, let dueDate = APIDate.parse(dueAt) {
                                    Text(dueDate.formatted(date: .abbreviated, time: .shortened))
                                        .font(.caption)
                                        .foregroundStyle(!rem.completed && dueDate < Date() ? .red : .secondary)
                                }
                                if !rem.listName.isEmpty {
                                    Text(rem.listName)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                                if rem.priority > 0 {
                                    Text(IOSCalendarStyle.priorityLabel(rem.priority))
                                        .font(.caption2.weight(.semibold))
                                        .foregroundStyle(IOSCalendarStyle.priorityColor(rem.priority))
                                }
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .buttonStyle(.plain)
                }
                .padding(.vertical, 2)
                .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                    Button(role: .destructive) {
                        Task { _ = await deleteReminder(rem) }
                    } label: {
                        Label("Delete", systemImage: "trash")
                    }
                }
            }
        } header: {
            Text(title)
                .foregroundStyle(accent)
        }
    }

    // MARK: - Helpers

    private var dateWindowTitle: String {
        let cal = Calendar.current
        let df = DateFormatter()
        df.locale = Locale(identifier: "en_US_POSIX")
        df.dateFormat = "MMM d"
        switch agendaRange {
        case .day:
            if cal.isDateInToday(anchorDate) {
                return "Today \u{00B7} \(df.string(from: anchorDate))"
            }
            let dayFmt = DateFormatter()
            dayFmt.locale = Locale(identifier: "en_US_POSIX")
            dayFmt.dateFormat = "EEE, MMM d"
            return dayFmt.string(from: anchorDate)
        case .week:
            let start = cal.dateInterval(of: .weekOfYear, for: anchorDate)?.start ?? anchorDate
            let end = cal.date(byAdding: .day, value: 6, to: start) ?? start
            return "\(df.string(from: start)) \u{2013} \(df.string(from: end))"
        case .upcoming:
            let end = cal.date(byAdding: .day, value: 13, to: anchorDate) ?? anchorDate
            return "Next 14 Days (\(df.string(from: anchorDate)) \u{2013} \(df.string(from: end)))"
        }
    }

    private func stepDate(by direction: Int) {
        let cal = Calendar.current
        let delta: Int = switch agendaRange {
        case .day: direction
        case .week: direction * 7
        case .upcoming: direction * 7
        }
        if let next = cal.date(byAdding: .day, value: delta, to: anchorDate) {
            anchorDate = cal.startOfDay(for: next)
        }
    }

    // MARK: - Data Loading & Sync

    private func refreshAll(silent: Bool = false) async {
        // Hydrate cached entries immediately so offline state paints cleanly.
        _ = connection.queryStore.entry(eventsRequest)
        _ = connection.queryStore.entry(Self.remindersRequest)
        _ = connection.queryStore.entry(Self.placesRequest)
        _ = connection.queryStore.entry(Self.sourcesRequest)
        _ = connection.queryStore.entry(Self.proposalsRequest)

        guard connection.apiClient != nil else { return }
        if !silent { loading = true }
        defer { loading = false }

        // Flush any queued offline changes first so refetches include our synced edits.
        if connection.offlineQueue.pendingCount > 0 {
            _ = await connection.syncOfflineQueueNow()
        }

        async let evEntry = connection.queryStore.refetch(eventsRequest)
        async let remEntry = connection.queryStore.refetch(Self.remindersRequest)
        async let plEntry = connection.queryStore.refetch(Self.placesRequest)
        async let srcEntry = connection.queryStore.refetch(Self.sourcesRequest)
        async let propEntry = connection.queryStore.refetch(Self.proposalsRequest)
        let (ev, _, _, _, _) = await (evEntry, remEntry, plEntry, srcEntry, propEntry)
        if !silent, ev.data == nil, let err = ev.error {
            errorMessage = err.userMessage
        } else {
            errorMessage = nil
        }
    }

    private func syncPendingNow() async {
        let flushed = await connection.syncOfflineQueueNow()
        if flushed > 0 {
            hapticTick += 1
            statusBanner = "Synced \(flushed) offline change\(flushed == 1 ? "" : "s") to your Mac."
            await refreshAll(silent: true)
        } else if let err = connection.offlineQueue.lastFlushError {
            errorMessage = err
        }
    }

    // MARK: - Offline-First Mutations

    private func createEvent(_ body: CreateCalendarEventBody) async -> Bool {
        errorMessage = nil
        if let client = connection.apiClient {
            do {
                _ = try await client.send(CalendarAPI.createEvent(body: body))
                hapticTick += 1
                statusBanner = "Event added."
                await refreshAll(silent: true)
                return true
            } catch {
                if !OfflineActionQueue.shouldQueueOffline(for: error) {
                    errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                    return false
                }
            }
        }
        connection.offlineQueue.enqueueCreateCalendarEvent(body)
        hapticTick += 1
        statusBanner = "Saved offline — will sync when your Mac connects."
        return true
    }

    private func updateEvent(id: String, title: String?, body: UpdateCalendarEventBody) async -> Bool {
        errorMessage = nil
        if !OfflineActionQueue.isLocalId(id), let client = connection.apiClient {
            do {
                _ = try await client.send(CalendarAPI.updateEvent(id: id, body: body))
                hapticTick += 1
                statusBanner = "Event updated."
                await refreshAll(silent: true)
                return true
            } catch {
                if !OfflineActionQueue.shouldQueueOffline(for: error) {
                    errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                    return false
                }
            }
        }
        connection.offlineQueue.enqueueUpdateCalendarEvent(eventId: id, title: title, payload: body)
        hapticTick += 1
        statusBanner = "Update queued offline — will sync when your Mac connects."
        return true
    }

    private func deleteEvent(_ event: CalendarEvent) async -> Bool {
        errorMessage = nil
        if !OfflineActionQueue.isLocalId(event.id), let client = connection.apiClient {
            do {
                _ = try await client.send(CalendarAPI.deleteEvent(id: event.id))
                hapticTick += 1
                statusBanner = "Deleted \"\(event.title)\"."
                await refreshAll(silent: true)
                return true
            } catch {
                if !OfflineActionQueue.shouldQueueOffline(for: error) {
                    errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                    return false
                }
            }
        }
        let queued = connection.offlineQueue.enqueueDeleteCalendarEvent(eventId: event.id, title: event.title)
        hapticTick += 1
        statusBanner = queued == nil
            ? "Removed unsynced event."
            : "Deletion queued offline — will sync when your Mac connects."
        return true
    }

    private func quickAddReminder() async {
        let title = quickReminderTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !title.isEmpty else { return }
        quickReminderTitle = ""
        let body = CreateCalendarReminderBody(listName: "Reminders", title: title)
        let ok = await createReminder(body)
        if !ok {
            quickReminderTitle = title
        }
    }

    private func createReminder(_ body: CreateCalendarReminderBody) async -> Bool {
        errorMessage = nil
        if let client = connection.apiClient {
            do {
                _ = try await client.send(CalendarAPI.createReminder(body: body))
                hapticTick += 1
                statusBanner = "Reminder added."
                await refreshAll(silent: true)
                return true
            } catch {
                if !OfflineActionQueue.shouldQueueOffline(for: error) {
                    errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                    return false
                }
            }
        }
        connection.offlineQueue.enqueueCreateCalendarReminder(body)
        hapticTick += 1
        statusBanner = "Reminder saved offline — will sync when your Mac connects."
        return true
    }

    private func toggleReminder(_ reminder: CalendarReminder) async {
        _ = await updateReminder(
            id: reminder.id,
            title: reminder.title,
            body: UpdateCalendarReminderBody(completed: !reminder.completed)
        )
    }

    private func updateReminder(id: String, title: String?, body: UpdateCalendarReminderBody) async -> Bool {
        errorMessage = nil
        if !OfflineActionQueue.isLocalId(id), let client = connection.apiClient {
            do {
                _ = try await client.send(CalendarAPI.updateReminder(id: id, body: body))
                hapticTick += 1
                await refreshAll(silent: true)
                return true
            } catch {
                if !OfflineActionQueue.shouldQueueOffline(for: error) {
                    errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                    return false
                }
            }
        }
        connection.offlineQueue.enqueueUpdateCalendarReminder(reminderId: id, title: title, payload: body)
        hapticTick += 1
        statusBanner = "Reminder update queued offline."
        return true
    }

    private func deleteReminder(_ reminder: CalendarReminder) async -> Bool {
        errorMessage = nil
        if !OfflineActionQueue.isLocalId(reminder.id), let client = connection.apiClient {
            do {
                _ = try await client.send(CalendarAPI.deleteReminder(id: reminder.id))
                hapticTick += 1
                statusBanner = "Deleted \"\(reminder.title)\"."
                await refreshAll(silent: true)
                return true
            } catch {
                if !OfflineActionQueue.shouldQueueOffline(for: error) {
                    errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                    return false
                }
            }
        }
        let queued = connection.offlineQueue.enqueueDeleteCalendarReminder(reminderId: reminder.id, title: reminder.title)
        hapticTick += 1
        statusBanner = queued == nil ? "Removed unsynced reminder." : "Deletion queued offline."
        return true
    }

    private func decideProposal(_ proposal: CalendarProposal, approve: Bool) async {
        guard let client = connection.apiClient else { return }
        busyProposalIds.insert(proposal.id)
        defer { busyProposalIds.remove(proposal.id) }
        do {
            if approve {
                _ = try await client.send(CalendarAPI.approveProposal(id: proposal.id))
                statusBanner = "Proposal approved."
            } else {
                _ = try await client.send(CalendarAPI.rejectProposal(id: proposal.id))
                statusBanner = "Proposal rejected."
            }
            hapticTick += 1
            await refreshAll(silent: true)
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

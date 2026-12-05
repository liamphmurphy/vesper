import MapKit
import SwiftUI
import VesperCore

/// Native SwiftUI workbench for Apple Calendar, Reminders & Focus Integration (`/calendar`).
struct CalendarScreen: View {
    typealias AgendaRange = CalendarNav.AgendaRange
    typealias FocusPreset = CalendarNav.FocusPreset

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var eventKit = EventKitBridge()

    @State private var loading = true
    @State private var errorMessage: String?

    @State private var agendaRange: AgendaRange = .week
    @State private var anchorDate = Calendar.current.startOfDay(for: Date())
    @State private var searchQuery = ""
    @State private var selectedCalendarName: String? = nil
    @State private var selectedReminderList: String? = nil
    @State private var showCompletedReminders = false

    @State private var events: [CalendarEvent] = []
    @State private var reminders: [CalendarReminder] = []
    @State private var proposals: [CalendarProposal] = []
    @State private var sources: [CalendarSource] = []
    @State private var savedPlaces: [SavedPlace] = []
    @State private var focusState = CalendarFocusState()

    // Free slots bar
    @State private var freeSlotDurationMins = 30
    @State private var loadingSlots = false
    @State private var freeSlots: [CalendarFreeSlot] = []
    @State private var showFreeSlots = false

    // Quick-add reminder
    @State private var quickReminderTitle = ""
    @State private var quickReminderDueToday = false
    @State private var addingReminder = false
    @FocusState private var quickReminderFocused: Bool

    // Sheets & confirmations
    @State private var newEventSheetOpen = false
    @State private var newEventInitialStart: Date? = nil
    @State private var newEventInitialEnd: Date? = nil
    @State private var editingEvent: CalendarEvent? = nil
    @State private var pendingDeleteEvent: CalendarEvent? = nil
    @State private var hoveredEventId: String? = nil
    @State private var sourcesSheetOpen = false

    @State private var busyProposalIds: Set<String> = []
    @State private var savingFocus = false
    @State private var relatedContextEventId: String? = nil

    private var filteredEvents: [CalendarEvent] {
        let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let active = events.filter { ev in
            guard ev.status.lowercased() != "cancelled" else { return false }
            if let cal = selectedCalendarName, !cal.isEmpty {
                let name = ev.calendarName.trimmingCharacters(in: .whitespacesAndNewlines)
                let effective = name.isEmpty ? "Calendar" : name
                if effective.caseInsensitiveCompare(cal) != .orderedSame { return false }
            }
            return true
        }
        guard !q.isEmpty else { return active }
        return active.filter { ev in
            ev.title.lowercased().contains(q)
                || ev.location.lowercased().contains(q)
                || ev.locationTitle.lowercased().contains(q)
                || ev.calendarName.lowercased().contains(q)
                || ev.notes.lowercased().contains(q)
                || ev.attendees.contains { $0.name.lowercased().contains(q) || $0.email.lowercased().contains(q) }
        }
    }

    private var visibleReminders: [CalendarReminder] {
        var base = showCompletedReminders ? reminders : reminders.filter { !$0.completed }
        if let list = selectedReminderList, !list.isEmpty {
            base = base.filter { rem in
                let name = rem.listName.trimmingCharacters(in: .whitespacesAndNewlines)
                let effective = name.isEmpty ? "Reminders" : name
                return effective.caseInsensitiveCompare(list) == .orderedSame
            }
        }
        let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return base }
        return base.filter { rem in
            rem.title.lowercased().contains(q)
                || rem.listName.lowercased().contains(q)
                || rem.notes.lowercased().contains(q)
        }
    }

    private var dateWindowLabel: String {
        let cal = Calendar.current
        let df = DateFormatter()
        df.locale = Locale(identifier: "en_US_POSIX")
        df.dateFormat = "MMM d"
        if agendaRange == .day {
            if cal.isDateInToday(anchorDate) {
                return "Today \u{00B7} \(df.string(from: anchorDate))"
            }
            let dayFmt = DateFormatter()
            dayFmt.locale = Locale(identifier: "en_US_POSIX")
            dayFmt.dateFormat = "EEE, MMM d"
            return dayFmt.string(from: anchorDate)
        }
        let end = cal.date(byAdding: .day, value: 6, to: anchorDate) ?? anchorDate
        return "\(df.string(from: anchorDate)) \u{2013} \(df.string(from: end))"
    }

    private var currentChrome: NativeChrome {
        let pendingCount = proposals.count
        let subtitle: String? = {
            if focusState.active && !focusState.mode.isEmpty {
                return "Focus: \(focusState.mode)"
            }
            if pendingCount > 0 {
                return "\(pendingCount) pending proposal\(pendingCount == 1 ? "" : "s")"
            }
            return dateWindowLabel
        }()
        let authSummary = "Cal: \(eventKit.calendarAuth.label) \u{00B7} Rem: \(eventKit.remindersAuth.label)"
        return NativeChrome(
            title: "Calendar",
            subtitle: subtitle,
            toolbarItems: [
                ShellToolbarItem(id: "calendar.maps", label: "Map & Places", icon: "map", kind: .button, accent: false, showsLabel: true),
                ShellToolbarItem(id: "calendar.sync", label: eventKit.isSyncing ? "Syncing\u{2026}" : "Sync Apple", icon: "sync", kind: .button, disabled: eventKit.isSyncing, accent: false, showsLabel: true),
                ShellToolbarItem(id: "calendar.sources", label: "Sources", icon: "server", kind: .button, accent: false, showsLabel: true),
                ShellToolbarItem(id: "calendar.new_event", label: "New Event", icon: "plus", kind: .button, accent: true, showsLabel: true),
            ],
            navigator: CalendarNav.navModel(
                range: agendaRange,
                dateWindowLabel: dateWindowLabel,
                focusState: focusState,
                search: searchQuery,
                events: events,
                reminders: reminders,
                sources: sources,
                pendingProposalsCount: pendingCount,
                selectedCalendarName: selectedCalendarName,
                selectedReminderList: selectedReminderList,
                showCompletedReminders: showCompletedReminders,
                showingFreeSlots: showFreeSlots,
                appleAuthSummary: authSummary,
                appleConnected: eventKit.calendarAuth.isAuthorized || eventKit.remindersAuth.isAuthorized,
                isSyncing: eventKit.isSyncing
            )
        )
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if loading && events.isEmpty && reminders.isEmpty {
                VStack(spacing: 12) {
                    SkeletonBar(height: 54)
                    SkeletonBar(height: 160)
                    SkeletonBar(height: 120)
                }
                .padding(24)
            } else if let errorMessage, events.isEmpty && reminders.isEmpty {
                QueryErrorView(message: errorMessage) {
                    Task { await reloadAll() }
                }
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 18) {
                        statusHeaderStrip

                        if !proposals.isEmpty {
                            proposalsStrip
                        }

                        if let ekError = eventKit.lastError, !ekError.isEmpty {
                            eventKitErrorBanner(ekError)
                        }

                        HStack(alignment: .top, spacing: 20) {
                            agendaColumn
                                .frame(maxWidth: .infinity, alignment: .leading)

                            remindersSidebar
                                .frame(width: 330, alignment: .topLeading)
                        }
                    }
                    .padding(20)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(theme.palette.background)
        .onChange(of: currentChrome, initial: true) { _, next in
            context.chrome = next
        }
        .onAppear {
            context.onCommand = { command in handleCommand(command) }
            if let deepEventId = context.match.query["event"], !deepEventId.isEmpty {
                relatedContextEventId = deepEventId
            }
        }
        .task(id: "\(agendaRange.rawValue)|\(Int(anchorDate.timeIntervalSince1970))") {
            if let client = context.store.client {
                eventKit.startObserving(using: client) { _ in
                    Task { await reloadAll() }
                }
            }
            await reloadAll()
        }
        .onDisappear {
            eventKit.stopObserving()
            context.onCommand = nil
        }
        .sheet(isPresented: $newEventSheetOpen) {
            let known = CalendarLogic.knownCalendars(from: events, sources: sources)
            let initialCalColor = selectedCalendarName.flatMap { sel in
                known.first(where: { $0.name.caseInsensitiveCompare(sel) == .orderedSame })?.color
            }
            NewCalendarEventSheet(
                initialStart: newEventInitialStart,
                initialEnd: newEventInitialEnd,
                savedPlaces: savedPlaces,
                knownCalendars: known,
                initialCalendarName: selectedCalendarName,
                initialCalendarColor: initialCalColor
            ) { created in
                events.append(created)
                Task { await reloadAll() }
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .sheet(item: $editingEvent) { event in
            NewCalendarEventSheet(
                editingEvent: event,
                savedPlaces: savedPlaces,
                knownCalendars: CalendarLogic.knownCalendars(from: events, sources: sources),
                onSaved: { updated in
                    if let idx = events.firstIndex(where: { $0.id == updated.id }) {
                        events[idx] = updated
                    }
                    Task { await reloadAll() }
                },
                onDeleted: { deletedId in
                    events.removeAll { $0.id == deletedId }
                    if relatedContextEventId == deletedId {
                        relatedContextEventId = nil
                    }
                    context.showToast(
                        ToastItemModel(
                            id: "calendar.ev.deleted.\(deletedId)",
                            title: "Event deleted",
                            tone: .neutral
                        )
                    )
                    Task { await reloadAll() }
                }
            )
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .alert(
            "Delete Event?",
            isPresented: Binding(
                get: { pendingDeleteEvent != nil },
                set: { open in if !open { pendingDeleteEvent = nil } }
            ),
            presenting: pendingDeleteEvent
        ) { event in
            Button("Delete", role: .destructive) {
                pendingDeleteEvent = nil
                deleteEvent(event)
            }
            Button("Cancel", role: .cancel) {
                pendingDeleteEvent = nil
            }
        } message: { event in
            let title = event.title.isEmpty ? "(Untitled)" : event.title
            Text("Remove \u{201C}\(title)\u{201D} from Vesper Calendar?")
        }
        .sheet(isPresented: $sourcesSheetOpen) {
            CalendarSourcesSheet(
                sources: sources,
                eventKit: eventKit,
                onChanged: {
                    Task { await reloadAll() }
                }
            )
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
    }

    // MARK: - Compact Status Header Strip (Nav controls live in the left native sidebar)

    private var statusHeaderStrip: some View {
        HStack(spacing: 10) {
            HStack(spacing: 4) {
                Button {
                    shiftAnchor(by: -1)
                } label: {
                    Image(systemName: "chevron.left")
                        .font(.system(size: 11, weight: .semibold))
                        .frame(width: 22, height: 22)
                }
                .buttonStyle(.vesper())
                .help(agendaRange == .day ? "Previous day" : "Previous week")

                Button("Today") {
                    anchorDate = Calendar.current.startOfDay(for: Date())
                }
                .buttonStyle(.vesper())
                .disabled(Calendar.current.isDateInToday(anchorDate))
                .help("Jump to today")

                Button {
                    shiftAnchor(by: 1)
                } label: {
                    Image(systemName: "chevron.right")
                        .font(.system(size: 11, weight: .semibold))
                        .frame(width: 22, height: 22)
                }
                .buttonStyle(.vesper())
                .help(agendaRange == .day ? "Next day" : "Next week")
            }

            Text(dateWindowLabel)
                .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                .foregroundStyle(theme.palette.text)

            if let cal = selectedCalendarName, !cal.isEmpty {
                filterChip(label: cal) { selectedCalendarName = nil }
            }
            if let list = selectedReminderList, !list.isEmpty {
                filterChip(label: "List: \(list)") { selectedReminderList = nil }
            }
            if !searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                filterChip(label: "Search: \(searchQuery)") { searchQuery = "" }
            }

            if focusState.active && !focusState.mode.isEmpty {
                focusModePill
            }

            Spacer()

            if eventKit.isSyncing {
                HStack(spacing: 5) {
                    ProgressView().controlSize(.small)
                    Text("Syncing Apple Calendar\u{2026}")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
            } else if let syncedAt = eventKit.lastSyncedAt {
                Text("Synced \(APIDate.waited(CalendarLogic.isoString(from: syncedAt)))")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.tertiaryText)
            }
        }
    }

    private func filterChip(label: String, onClear: @escaping () -> Void) -> some View {
        HStack(spacing: 5) {
            Text(label)
                .font(.system(size: theme.pointSize(.small), weight: .medium))
                .foregroundStyle(theme.palette.accent)
            Button(action: onClear) {
                Image(systemName: "xmark.circle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.accent.opacity(0.75))
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(theme.swiftUIColor("accent-soft", fallback: theme.palette.selected), in: Capsule())
    }

    private func focusSymbol(_ preset: FocusPreset) -> String {
        switch preset {
        case .off: return "moon"
        case .deepWork: return "sparkles"
        case .dnd: return "moon.fill"
        case .personal: return "person.fill"
        case .travel: return "airplane"
        }
    }

    private var focusModePill: some View {
        let isActive = focusState.active && !focusState.mode.isEmpty
        let fg: Color = isActive ? theme.palette.accent : theme.palette.secondaryText
        let bg: Color = isActive
            ? theme.swiftUIColor("accent-soft", fallback: theme.palette.selected)
            : theme.swiftUIColor("surface-sunken", fallback: theme.palette.background)

        return HStack(spacing: 6) {
            Menu {
                ForEach(FocusPreset.allCases, id: \.self) { preset in
                    Button {
                        applyFocusPreset(preset)
                    } label: {
                        Label(preset.label, systemImage: focusSymbol(preset))
                    }
                }
                if isActive {
                    Divider()
                    Button {
                        toggleSuppressNotifications()
                    } label: {
                        Label(
                            focusState.suppressNotifications ? "Allow Notifications" : "Suppress Notifications",
                            systemImage: focusState.suppressNotifications ? "bell" : "bell.slash"
                        )
                    }
                }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: isActive ? "moon.fill" : "moon")
                        .font(.system(size: 11, weight: .semibold))
                    Text(isActive ? focusState.mode : "Focus: Off")
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    if isActive && focusState.suppressNotifications {
                        Image(systemName: "bell.slash.fill")
                            .font(.system(size: 10))
                    }
                    Image(systemName: "chevron.down")
                        .font(.system(size: 9, weight: .semibold))
                }
                .foregroundStyle(fg)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(bg, in: Capsule())
                .overlay(Capsule().stroke(isActive ? theme.palette.accent.opacity(0.45) : theme.palette.border))
            }
            .menuStyle(.borderlessButton)
            .fixedSize()
            .disabled(savingFocus)

            if isActive {
                Button {
                    applyFocusPreset(.off)
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(theme.palette.tertiaryText)
                }
                .buttonStyle(.plain)
                .help("Turn off Focus mode")
                .disabled(savingFocus)
            }
        }
    }

    // MARK: - Pending Persona Proposals Strip

    private var proposalsStrip: some View {
        let amberFg = theme.swiftUIColor("pill-human-fg", fallback: .orange)
        let amberBg = theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.10))

        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Image(systemName: "sparkles")
                    .foregroundStyle(amberFg)
                Text("Pending Persona Proposals (\(proposals.count))")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(amberFg)
                Spacer()
                if proposals.count > 1 {
                    Button("Approve All (\(proposals.count))") {
                        approveAllProposals()
                    }
                    .buttonStyle(.vesper(.approve))
                    .disabled(!busyProposalIds.isEmpty)
                } else {
                    Text("Review before writing to your calendar")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
            }

            VStack(alignment: .leading, spacing: 8) {
                ForEach(proposals) { proposal in
                    let summary = CalendarLogic.proposalSummary(proposal)
                    let busy = busyProposalIds.contains(proposal.id)
                    HStack(alignment: .center, spacing: 12) {
                        VStack(alignment: .leading, spacing: 3) {
                            HStack(spacing: 6) {
                                TonePill(label: proposalKindLabel(proposal.kind), tone: "human")
                                Text(summary.title)
                                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                                    .foregroundStyle(theme.palette.text)
                            }
                            Text(summary.detail)
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                                .lineLimit(2)
                        }

                        Spacer()

                        Button("Reject") {
                            decideProposal(proposal, approve: false)
                        }
                        .buttonStyle(.vesper())
                        .disabled(busy)

                        Button("Approve") {
                            decideProposal(proposal, approve: true)
                        }
                        .buttonStyle(.vesper(.approve))
                        .disabled(busy)
                    }
                    .padding(12)
                    .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(amberFg.opacity(0.35)))
                }
            }
        }
        .padding(14)
        .background(amberBg, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(amberFg.opacity(0.35)))
    }

    private func eventKitErrorBanner(_ message: String) -> some View {
        let fg = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        let bg = theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.10))
        return HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(fg)
            Text(message)
                .vesperText(.small, theme)
                .foregroundStyle(fg)
            Spacer()
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(bg, in: RoundedRectangle(cornerRadius: 8))
    }

    // MARK: - Left Column: Agenda + Free Slots

    private var agendaColumn: some View {
        let grouped = CalendarLogic.groupEventsByDay(filteredEvents)

        return VStack(alignment: .leading, spacing: 14) {
            // Quick Find Free Slots bar (toggled from the left nav bar or inline)
            if showFreeSlots || loadingSlots {
                freeSlotsBar
            }

            // Agenda event list
            if grouped.isEmpty {
                VStack(spacing: 10) {
                    Image(systemName: "calendar")
                        .font(.system(size: 28))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text("No events in this \(agendaRange == .day ? "day" : "week")")
                        .vesperText(.heading, theme)
                    Text("Sync Apple Calendar, connect a CalDAV source, or create an event to see your schedule here.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 380)
                    HStack(spacing: 8) {
                        Button("Sync Apple Calendar") { syncAppleCalendar() }
                            .buttonStyle(.vesper())
                        Button {
                            openNewEvent()
                        } label: {
                            Label("New Event", systemImage: "plus")
                        }
                        .buttonStyle(.vesper(.primary))
                    }
                    .padding(.top, 4)
                }
                .padding(.vertical, 44)
                .padding(.horizontal, 20)
                .frame(maxWidth: .infinity)
                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
            } else {
                LazyVStack(alignment: .leading, spacing: 16) {
                    ForEach(grouped, id: \.dayKey) { section in
                        VStack(alignment: .leading, spacing: 8) {
                            HStack(spacing: 8) {
                                Text(CalendarLogic.formatDayHeader(section.dayKey))
                                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                                    .foregroundStyle(theme.palette.text)
                                Spacer()
                                Text("\(section.events.count) event\(section.events.count == 1 ? "" : "s")")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.palette.tertiaryText)
                                Button {
                                    openNewEvent(forDay: CalendarLogic.date(fromDayKey: section.dayKey))
                                } label: {
                                    Image(systemName: "plus")
                                        .font(.system(size: 10.5, weight: .semibold))
                                        .foregroundStyle(theme.palette.secondaryText)
                                        .frame(width: 20, height: 20)
                                        .background(
                                            theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface),
                                            in: Circle()
                                        )
                                }
                                .buttonStyle(.plain)
                                .help("New event on \(CalendarLogic.formatDayHeader(section.dayKey))")
                            }

                            VStack(spacing: 8) {
                                ForEach(section.events) { event in
                                    eventCard(event)
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private var freeSlotsBar: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Image(systemName: "clock.badge.checkmark")
                    .foregroundStyle(theme.palette.accent)
                Text("Find Free Slots")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(theme.palette.text)

                Picker("", selection: $freeSlotDurationMins) {
                    Text("30 min").tag(30)
                    Text("45 min").tag(45)
                    Text("60 min").tag(60)
                    Text("90 min").tag(90)
                }
                .labelsHidden()
                .pickerStyle(.segmented)
                .frame(width: 240)

                Spacer()

                Button {
                    Task { await loadFreeSlots() }
                } label: {
                    if loadingSlots {
                        ProgressView().controlSize(.small)
                    } else {
                        Text("Find Slots")
                    }
                }
                .buttonStyle(.vesper())
                .disabled(loadingSlots)

                if showFreeSlots {
                    Button {
                        showFreeSlots = false
                    } label: {
                        Image(systemName: "xmark")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    .buttonStyle(.plain)
                }
            }

            if showFreeSlots {
                if freeSlots.isEmpty {
                    Text("No conflict-free \(freeSlotDurationMins)-minute slots found in this window.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                } else {
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 8) {
                            ForEach(freeSlots.prefix(12)) { slot in
                                Button {
                                    newEventInitialStart = APIDate.parse(slot.startAt)
                                    newEventInitialEnd = APIDate.parse(slot.endAt)
                                    newEventSheetOpen = true
                                } label: {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(slotDayLabel(slot.startAt))
                                            .font(.system(size: 10, weight: .semibold))
                                            .foregroundStyle(theme.palette.accent)
                                        Text(CalendarLogic.formatTimeRange(startISO: slot.startAt, endISO: slot.endAt, allDay: false))
                                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                            .foregroundStyle(theme.palette.text)
                                    }
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 6)
                                    .background(
                                        theme.swiftUIColor("accent-soft", fallback: theme.palette.selected),
                                        in: RoundedRectangle(cornerRadius: 8)
                                    )
                                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.accent.opacity(0.35)))
                                }
                                .buttonStyle(.plain)
                                .help("Click to schedule an event in this slot")
                            }
                        }
                    }
                }
            }
        }
        .padding(12)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    private func eventCard(_ event: CalendarEvent) -> some View {
        let dotColor = Color(cssHex: event.calendarColor) ?? theme.palette.accent
        let isFocused = context.match.query["event"] == event.id || relatedContextEventId == event.id
        let isHovered = hoveredEventId == event.id

        return HStack(alignment: .top, spacing: 12) {
            // Color accent bar
            RoundedRectangle(cornerRadius: 2)
                .fill(dotColor)
                .frame(width: 4)
                .padding(.vertical, 2)

            VStack(alignment: .leading, spacing: 5) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(event.title.isEmpty ? "(Untitled)" : event.title)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(theme.palette.text)

                    Spacer()

                    Text(CalendarLogic.formatTimeRange(startISO: event.startAt, endISO: event.endAt, allDay: event.allDay))
                        .font(.system(size: theme.pointSize(.small), design: .monospaced))
                        .foregroundStyle(theme.palette.secondaryText)

                    Button {
                        relatedContextEventId = relatedContextEventId == event.id ? nil : event.id
                    } label: {
                        HStack(spacing: 3) {
                            Image(systemName: "sparkles")
                                .font(.system(size: 10, weight: .semibold))
                            Text("Context")
                                .font(.system(size: 10.5, weight: .medium))
                        }
                        .foregroundStyle(relatedContextEventId == event.id ? theme.palette.accent : theme.palette.secondaryText)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 2.5)
                        .background(
                            relatedContextEventId == event.id
                                ? theme.swiftUIColor("accent-soft", fallback: theme.palette.selected)
                                : theme.swiftUIColor("surface-sunken", fallback: theme.palette.background),
                            in: Capsule()
                        )
                        .overlay(
                            Capsule().stroke(
                                relatedContextEventId == event.id ? theme.palette.accent.opacity(0.45) : theme.palette.border
                            )
                        )
                    }
                    .buttonStyle(.plain)
                    .help("Surface related meetings, mail threads, Knowledge pages, and highlights for this event")
                    .popover(
                        isPresented: Binding(
                            get: { relatedContextEventId == event.id },
                            set: { open in if !open && relatedContextEventId == event.id { relatedContextEventId = nil } }
                        ),
                        arrowEdge: .trailing
                    ) {
                        VStack(alignment: .leading, spacing: 0) {
                            HStack(spacing: 8) {
                                Circle().fill(dotColor).frame(width: 8, height: 8)
                                Text(event.title.isEmpty ? "(Untitled)" : event.title)
                                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                    .foregroundStyle(theme.palette.text)
                                    .lineLimit(1)
                                Spacer()
                            }
                            .padding(.horizontal, 14)
                            .padding(.vertical, 9)
                            .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface))
                            Divider().overlay(theme.palette.border)
                            RelatedContextInspectorView(kind: "calendar", sourceId: event.id)
                                .id("related:calendar:\(event.id)")
                                .environment(context)
                                .environment(\.vesperTheme, theme)
                        }
                        .frame(width: 360, height: 460)
                    }

                    Button {
                        editingEvent = event
                    } label: {
                        Image(systemName: "pencil")
                            .font(.system(size: 11))
                            .foregroundStyle(isHovered ? theme.palette.text : theme.palette.tertiaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Edit event")

                    Button {
                        pendingDeleteEvent = event
                    } label: {
                        Image(systemName: "trash")
                            .font(.system(size: 11))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Delete event")
                }

                HStack(spacing: 10) {
                    HStack(spacing: 5) {
                        Circle()
                            .fill(dotColor)
                            .frame(width: 7, height: 7)
                        Text(event.calendarName)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                    }

                    if !event.location.isEmpty || !event.locationTitle.isEmpty {
                        let displayLoc = event.locationTitle.isEmpty ? event.location : event.locationTitle
                        let isVirtual = MapAnchorLogic.isVirtualLocation(event.location)
                        HStack(spacing: 5) {
                            Image(systemName: isVirtual ? "video" : "mappin.and.ellipse")
                                .font(.system(size: 10))
                                .foregroundStyle(isVirtual ? theme.palette.secondaryText : theme.palette.accent)
                            Text(displayLoc)
                                .lineLimit(1)
                                .foregroundStyle(isVirtual ? theme.palette.secondaryText : theme.palette.text)
                            if !event.locationTitle.isEmpty && !event.location.isEmpty && event.location != event.locationTitle {
                                Text("· \(event.location)")
                                    .lineLimit(1)
                                    .foregroundStyle(theme.palette.tertiaryText)
                            }
                            if let lat = event.locationLat, let lng = event.locationLng, !isVirtual {
                                Button {
                                    VesperMapKit.openInAppleMaps(title: displayLoc, lat: lat, lng: lng)
                                } label: {
                                    Text("Directions ↗")
                                        .font(.system(size: 10.5, weight: .medium))
                                        .foregroundStyle(theme.palette.accent)
                                }
                                .buttonStyle(.plain)
                            }
                        }
                        .vesperText(.small, theme)
                    }

                    if let parsedURL = URL(string: event.url.trimmingCharacters(in: .whitespacesAndNewlines)),
                       let scheme = parsedURL.scheme?.lowercased(),
                       scheme == "http" || scheme == "https" {
                        Link(destination: parsedURL) {
                            HStack(spacing: 3) {
                                Image(systemName: "link")
                                    .font(.system(size: 9.5))
                                Text(parsedURL.host ?? "Link")
                                    .lineLimit(1)
                            }
                            .font(.system(size: 10.5, weight: .medium))
                            .foregroundStyle(theme.palette.accent)
                        }
                    }
                }

                let trimmedNotes = event.notes.trimmingCharacters(in: .whitespacesAndNewlines)
                if !trimmedNotes.isEmpty {
                    Text(trimmedNotes.replacingOccurrences(of: "\n", with: " "))
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.tertiaryText)
                        .lineLimit(1)
                }

                if !event.attendees.isEmpty {
                    HStack(spacing: 6) {
                        ForEach(Array(event.attendees.prefix(3).enumerated()), id: \.offset) { _, attendee in
                            let label = attendee.name.isEmpty ? attendee.email : attendee.name
                            Text(label)
                                .font(.system(size: 11))
                                .foregroundStyle(theme.palette.secondaryText)
                                .lineLimit(1)
                                .padding(.horizontal, 7)
                                .padding(.vertical, 2)
                                .background(
                                    theme.swiftUIColor("surface-sunken", fallback: theme.palette.background),
                                    in: Capsule()
                                )
                        }
                        if event.attendees.count > 3 {
                            Text("+\(event.attendees.count - 3)")
                                .font(.system(size: 11, weight: .medium, design: .monospaced))
                                .foregroundStyle(theme.palette.tertiaryText)
                        }
                    }
                    .padding(.top, 2)
                }
            }

            if let lat = event.locationLat, let lng = event.locationLng, !MapAnchorLogic.isVirtualLocation(event.location) {
                EventMiniMapThumbnail(lat: lat, lng: lng, pinColor: dotColor)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(
                    isFocused
                        ? theme.palette.accent
                        : (isHovered ? theme.palette.accent.opacity(0.55) : theme.palette.border),
                    lineWidth: isFocused ? 1.5 : 1
                )
        )
        .contentShape(RoundedRectangle(cornerRadius: 10))
        .onTapGesture {
            editingEvent = event
        }
        .onHover { hovering in
            if hovering {
                hoveredEventId = event.id
            } else if hoveredEventId == event.id {
                hoveredEventId = nil
            }
        }
    }

    // MARK: - Right Sidebar: Reminders Checklist

    private var remindersSidebar: some View {
        let groups = CalendarLogic.partitionReminders(visibleReminders)

        return VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Reminders")
                    .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                    .foregroundStyle(theme.palette.text)

                let openCount = reminders.filter { !$0.completed }.count
                Text("\(openCount)")
                    .font(.system(size: 11, weight: .semibold, design: .monospaced))
                    .foregroundStyle(theme.palette.accent)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(theme.swiftUIColor("accent-soft", fallback: theme.palette.selected), in: Capsule())

                Spacer()

                Button(showCompletedReminders ? "Hide Done" : "Show Done") {
                    showCompletedReminders.toggle()
                }
                .buttonStyle(.plain)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
            }

            // Inline quick-add reminder
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    TextField("Add a reminder\u{2026}", text: $quickReminderTitle)
                        .textFieldStyle(.plain)
                        .vesperText(.body, theme)
                        .focused($quickReminderFocused)
                        .onSubmit {
                            addQuickReminder()
                        }

                    Button {
                        addQuickReminder()
                    } label: {
                        Image(systemName: "plus.circle.fill")
                            .font(.system(size: 16))
                            .foregroundStyle(
                                quickReminderTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                                    ? theme.palette.tertiaryText
                                    : theme.palette.accent
                            )
                    }
                    .buttonStyle(.plain)
                    .disabled(addingReminder || quickReminderTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .background(
                    theme.swiftUIColor("surface-sunken", fallback: theme.palette.background),
                    in: RoundedRectangle(cornerRadius: 8)
                )
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))

                Toggle("Due today", isOn: $quickReminderDueToday)
                    .toggleStyle(.checkbox)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }

            if visibleReminders.isEmpty {
                VStack(spacing: 6) {
                    Text("No reminders")
                        .vesperText(.body, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    Text("Type above to capture a task or sync Apple Reminders.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.tertiaryText)
                        .multilineTextAlignment(.center)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 28)
            } else {
                VStack(alignment: .leading, spacing: 14) {
                    if !groups.overdue.isEmpty {
                        reminderSection(title: "Overdue", items: groups.overdue, tone: "blocked")
                    }
                    if !groups.today.isEmpty {
                        reminderSection(title: "Today", items: groups.today, tone: "accent")
                    }
                    if !groups.upcoming.isEmpty {
                        reminderSection(title: "Upcoming", items: groups.upcoming, tone: "neutral")
                    }
                    if !groups.noDue.isEmpty {
                        reminderSection(title: "Anytime", items: groups.noDue, tone: "neutral")
                    }
                }
            }
        }
        .padding(14)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
    }

    private func reminderSection(title: String, items: [CalendarReminder], tone: String) -> some View {
        let headerColor: Color = {
            switch tone {
            case "blocked": return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
            case "accent": return theme.palette.accent
            default: return theme.palette.tertiaryText
            }
        }()

        return VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(title.uppercased())
                    .font(.system(size: 10, weight: .semibold, design: .monospaced))
                    .foregroundStyle(headerColor)
                Spacer()
                Text("\(items.count)")
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
            }

            ForEach(items) { reminder in
                reminderRow(reminder, isOverdue: tone == "blocked")
            }
        }
    }

    private func reminderRow(_ reminder: CalendarReminder, isOverdue: Bool) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Button {
                toggleReminderCompletion(reminder)
            } label: {
                Image(systemName: reminder.completed ? "checkmark.circle.fill" : "circle")
                    .font(.system(size: 15))
                    .foregroundStyle(
                        reminder.completed
                            ? theme.swiftUIColor("pill-done-fg", fallback: .green)
                            : (isOverdue ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : theme.palette.secondaryText)
                    )
            }
            .buttonStyle(.plain)
            .padding(.top, 1)

            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 5) {
                    if let badge = priorityBadge(reminder.priority) {
                        Text(badge.label)
                            .font(.system(size: 10, weight: .bold, design: .monospaced))
                            .foregroundStyle(badge.color)
                    }
                    Text(reminder.title)
                        .vesperText(.body, theme)
                        .strikethrough(reminder.completed)
                        .foregroundStyle(reminder.completed ? theme.palette.tertiaryText : theme.palette.text)
                        .lineLimit(2)
                }

                HStack(spacing: 6) {
                    if !reminder.listName.isEmpty {
                        Text(reminder.listName)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    if let dueAt = reminder.dueAt, !dueAt.isEmpty {
                        Text(formatReminderDue(dueAt))
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(
                                isOverdue && !reminder.completed
                                    ? theme.swiftUIColor("pill-blocked-fg", fallback: .red)
                                    : theme.palette.secondaryText
                            )
                    }
                }
            }

            Spacer(minLength: 4)

            Button {
                deleteReminder(reminder)
            } label: {
                Image(systemName: "trash")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.tertiaryText)
            }
            .buttonStyle(.plain)
            .help("Delete reminder")
        }
        .padding(.vertical, 5)
        .padding(.horizontal, 6)
        .background(
            theme.swiftUIColor("surface-sunken", fallback: theme.palette.background).opacity(0.6),
            in: RoundedRectangle(cornerRadius: 7)
        )
    }

    // MARK: - Actions & Networking

    private func handleCommand(_ command: NativeCommand) {
        if case .toolbarAction(let itemId, _) = command {
            switch itemId {
            case "calendar.maps":
                context.navigate("/maps")
            case "calendar.sync":
                syncAppleCalendar()
            case "calendar.sources":
                sourcesSheetOpen = true
            case "calendar.new_event":
                openNewEvent()
            default:
                break
            }
            return
        }
        guard let action = CalendarNav.action(for: command) else { return }
        switch action {
        case .syncApple:
            syncAppleCalendar()
        case .newEvent:
            openNewEvent()
        case .newReminder:
            quickReminderFocused = true
        case .openSources:
            sourcesSheetOpen = true
        case .setRange(let range):
            agendaRange = range
        case .shiftAnchor(let delta):
            shiftAnchor(by: delta)
        case .jumpToday:
            anchorDate = Calendar.current.startOfDay(for: Date())
        case .setFocus(let preset):
            applyFocusPreset(preset)
        case .search(let query):
            searchQuery = query
        case .selectCalendar(let name):
            selectedCalendarName = name
            selectedReminderList = nil
        case .toggleFreeSlots:
            if showFreeSlots {
                showFreeSlots = false
            } else {
                Task { await loadFreeSlots() }
            }
        case .focusProposals:
            selectedCalendarName = nil
            selectedReminderList = nil
            searchQuery = ""
        case .selectReminderList(let list):
            selectedReminderList = list
            selectedCalendarName = nil
        case .toggleCompletedReminders:
            showCompletedReminders.toggle()
        }
    }

    private func openNewEvent(forDay day: Date? = nil, start: Date? = nil, end: Date? = nil) {
        if let start {
            newEventInitialStart = start
            newEventInitialEnd = end ?? start.addingTimeInterval(3600)
        } else {
            let defaults = CalendarEventDraft.defaultTimeRange(forAnchor: day ?? anchorDate)
            newEventInitialStart = defaults.start
            newEventInitialEnd = defaults.end
        }
        newEventSheetOpen = true
    }

    private func shiftAnchor(by delta: Int) {
        let days = agendaRange == .day ? delta : delta * 7
        if let next = Calendar.current.date(byAdding: .day, value: days, to: anchorDate) {
            anchorDate = next
        }
    }

    private func windowBounds() -> (start: Date, end: Date) {
        let cal = Calendar.current
        let start = cal.startOfDay(for: anchorDate)
        let days = agendaRange == .day ? 1 : 7
        let end = cal.date(byAdding: .day, value: days, to: start) ?? start.addingTimeInterval(Double(days) * 86_400)
        return (start, end)
    }

    private func reloadAll() async {
        loading = true
        errorMessage = nil
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            loading = false
            return
        }

        let bounds = windowBounds()
        let startISO = CalendarLogic.isoString(from: bounds.start)
        let endISO = CalendarLogic.isoString(from: bounds.end)

        do {
            async let evReq = client.send(CalendarAPI.listEvents(start: startISO, end: endISO, limit: 300))
            async let remReq = client.send(CalendarAPI.listReminders(limit: 300))
            async let propReq = client.send(CalendarAPI.listProposals(status: "pending", limit: 100))
            async let srcReq = client.send(CalendarAPI.listSources())
            async let focusReq = client.send(CalendarAPI.getFocusState())
            async let placesReq = try? client.send(CalendarAPI.listPlaces())

            let (evRes, remRes, propRes, srcRes, focusRes, placesRes) = try await (evReq, remReq, propReq, srcReq, focusReq, placesReq)
            events = evRes.events
            reminders = remRes.reminders
            proposals = propRes.proposals
            sources = srcRes.sources
            focusState = focusRes
            if let placesRes {
                savedPlaces = placesRes.places
            }
            loading = false
        } catch is CancellationError {
            return
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            loading = false
        }
    }

    private func syncAppleCalendar() {
        guard let client = context.store.client else { return }
        Task {
            if let res = await eventKit.syncNow(using: client) {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.eventkit.synced",
                        title: "Apple Calendar synced",
                        description: "\(res.eventsUpserted) events \u{00B7} \(res.remindersUpserted) reminders",
                        tone: .success
                    )
                )
                await reloadAll()
            } else if let err = eventKit.lastError {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.eventkit.err",
                        title: "Apple Calendar sync failed",
                        description: err,
                        tone: .error
                    )
                )
            }
        }
    }

    private func applyFocusPreset(_ preset: FocusPreset) {
        guard let client = context.store.client, !savingFocus else { return }
        savingFocus = true
        let active = preset != .off
        let suppress = active && (preset == .deepWork || preset == .dnd)
        Task {
            defer { savingFocus = false }
            do {
                focusState = try await client.send(
                    CalendarAPI.setFocusState(
                        mode: preset.rawValue,
                        active: active,
                        suppressNotifications: suppress
                    )
                )
                context.showToast(
                    ToastItemModel(
                        id: "calendar.focus.updated",
                        title: active ? "Focus: \(preset.label)" : "Focus mode off",
                        tone: .success
                    )
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.focus.err",
                        title: "Couldn\u{2019}t update Focus mode",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    private func toggleSuppressNotifications() {
        guard let client = context.store.client, !savingFocus else { return }
        savingFocus = true
        let nextSuppress = !focusState.suppressNotifications
        Task {
            defer { savingFocus = false }
            do {
                focusState = try await client.send(
                    CalendarAPI.setFocusState(
                        mode: focusState.mode,
                        active: focusState.active,
                        suppressNotifications: nextSuppress
                    )
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.focus.suppress.err",
                        title: "Couldn\u{2019}t update Focus notifications",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    private func loadFreeSlots() async {
        guard let client = context.store.client else { return }
        loadingSlots = true
        defer { loadingSlots = false }
        let bounds = windowBounds()
        let start = max(Date(), bounds.start)
        let end = max(bounds.end, start.addingTimeInterval(3 * 86_400))
        do {
            let res = try await client.send(
                CalendarAPI.findFreeSlots(
                    start: CalendarLogic.isoString(from: start),
                    end: CalendarLogic.isoString(from: end),
                    durationMins: freeSlotDurationMins,
                    timezone: TimeZone.current.identifier,
                    maxSlots: 20
                )
            )
            freeSlots = res.slots
            showFreeSlots = true
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "calendar.slots.err",
                    title: "Couldn\u{2019}t find free slots",
                    description: (error as? APIError)?.userMessage,
                    tone: .error
                )
            )
        }
    }

    private func decideProposal(_ proposal: CalendarProposal, approve: Bool) {
        guard let client = context.store.client else { return }
        busyProposalIds.insert(proposal.id)
        Task {
            defer { busyProposalIds.remove(proposal.id) }
            do {
                if approve {
                    _ = try await client.send(CalendarAPI.approveProposal(id: proposal.id))
                    context.showToast(
                        ToastItemModel(
                            id: "calendar.proposal.approved.\(proposal.id)",
                            title: "Proposal approved",
                            tone: .success
                        )
                    )
                } else {
                    _ = try await client.send(CalendarAPI.rejectProposal(id: proposal.id))
                    context.showToast(
                        ToastItemModel(
                            id: "calendar.proposal.rejected.\(proposal.id)",
                            title: "Proposal rejected",
                            tone: .neutral
                        )
                    )
                }
                proposals.removeAll { $0.id == proposal.id }
                await reloadAll()
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.proposal.err",
                        title: "Couldn\u{2019}t update proposal",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    private func approveAllProposals() {
        guard let client = context.store.client, !proposals.isEmpty else { return }
        let ids = proposals.map(\.id)
        for id in ids { busyProposalIds.insert(id) }
        Task {
            defer {
                for id in ids { busyProposalIds.remove(id) }
            }
            do {
                let res = try await client.send(CalendarAPI.approveProposalsBatch(ids: ids))
                let approvedIds = Set(res.approved.map(\.proposal.id))
                proposals.removeAll { approvedIds.contains($0.id) }
                let count = res.approved.count
                context.showToast(
                    ToastItemModel(
                        id: "calendar.proposal.approved.all",
                        title: count == 1 ? "1 proposal approved" : "\(count) proposals approved",
                        description: res.failed.isEmpty ? nil : "\(res.failed.count) could not be approved",
                        tone: res.failed.isEmpty ? .success : .neutral
                    )
                )
                await reloadAll()
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.proposal.all.err",
                        title: "Couldn\u{2019}t approve proposals",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    private func addQuickReminder() {
        let title = quickReminderTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !title.isEmpty, let client = context.store.client, !addingReminder else { return }
        addingReminder = true
        let dueISO: String? = quickReminderDueToday
            ? CalendarLogic.isoString(from: Calendar.current.date(bySettingHour: 17, minute: 0, second: 0, of: Date()) ?? Date())
            : nil

        Task {
            defer { addingReminder = false }
            do {
                let created = try await client.send(
                    CalendarAPI.createReminder(title: title, dueAt: dueISO)
                )
                reminders.insert(created, at: 0)
                quickReminderTitle = ""
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.rem.add.err",
                        title: "Couldn\u{2019}t add reminder",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    private func toggleReminderCompletion(_ reminder: CalendarReminder) {
        guard let client = context.store.client else { return }
        let next = !reminder.completed
        Task {
            do {
                let updated = try await client.send(
                    CalendarAPI.updateReminder(id: reminder.id, completed: next)
                )
                if let idx = reminders.firstIndex(where: { $0.id == reminder.id }) {
                    reminders[idx] = updated
                }
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.rem.toggle.err",
                        title: "Couldn\u{2019}t update reminder",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    private func deleteReminder(_ reminder: CalendarReminder) {
        guard let client = context.store.client else { return }
        Task {
            do {
                _ = try await client.send(CalendarAPI.deleteReminder(id: reminder.id))
                reminders.removeAll { $0.id == reminder.id }
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.rem.del.err",
                        title: "Couldn\u{2019}t delete reminder",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    private func deleteEvent(_ event: CalendarEvent) {
        guard let client = context.store.client else { return }
        Task {
            do {
                _ = try await client.send(CalendarAPI.deleteEvent(id: event.id))
                events.removeAll { $0.id == event.id }
                if relatedContextEventId == event.id {
                    relatedContextEventId = nil
                }
                context.showToast(
                    ToastItemModel(
                        id: "calendar.ev.deleted.\(event.id)",
                        title: "Event deleted",
                        tone: .neutral
                    )
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.ev.del.err",
                        title: "Couldn\u{2019}t delete event",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    // MARK: - Formatting Helpers

    private func proposalKindLabel(_ kind: String) -> String {
        switch kind {
        case "create_event": return "New Event"
        case "update_event": return "Update Event"
        case "delete_event": return "Delete Event"
        case "create_reminder": return "New Reminder"
        case "complete_reminder": return "Complete"
        default: return kind.capitalized
        }
    }

    private func slotDayLabel(_ iso: String) -> String {
        guard let date = APIDate.parse(iso) else { return "" }
        let df = DateFormatter()
        df.locale = Locale(identifier: "en_US_POSIX")
        df.dateFormat = "EEE, MMM d"
        return df.string(from: date)
    }

    private func formatReminderDue(_ iso: String) -> String {
        guard let date = APIDate.parse(iso) else { return iso }
        let df = DateFormatter()
        df.locale = Locale(identifier: "en_US_POSIX")
        df.dateFormat = Calendar.current.isDateInToday(date) ? "h:mm a" : "MMM d, h:mm a"
        return df.string(from: date)
    }

    private func priorityBadge(_ priority: Int) -> (label: String, color: Color)? {
        switch priority {
        case 1...3:
            return ("!!!", theme.swiftUIColor("pill-blocked-fg", fallback: .red))
        case 4...5:
            return ("!!", theme.swiftUIColor("pill-human-fg", fallback: .orange))
        case 6...9:
            return ("!", theme.palette.accent)
        default:
            return nil
        }
    }
}

// MARK: - New / Edit Event Sheet

struct NewCalendarEventSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let editingEvent: CalendarEvent?
    let knownCalendars: [(name: String, color: String)]
    let onSaved: (CalendarEvent) -> Void
    let onDeleted: ((String) -> Void)?

    @State private var title: String
    @State private var calendarName: String
    @State private var colorHex: String
    @State private var location: String
    @State private var locationTitle: String
    @State private var selectedPlace: ResolvedMapPlace?
    @State private var selectedSavedPlaceId: String?
    @State private var loadedSavedPlaces: [SavedPlace]
    @State private var placeCompleter = MapPlaceCompleter()
    @State private var showSuggestions = false
    @State private var ignoreNextLocationChange = false
    @State private var url: String
    @State private var notes: String
    @State private var allDay: Bool
    @State private var startDate: Date
    @State private var endDate: Date
    @State private var eventTimezone: String
    @State private var saving = false
    @State private var deleting = false
    @State private var errorMessage: String?

    private let baseColorSwatches = ["#6366F1", "#10B981", "#F59E0B", "#EF4444", "#3B82F6", "#EC4899"]
    private let quickDurationMinutes = [15, 30, 60, 120]

    init(
        initialStart: Date?,
        initialEnd: Date?,
        initialPlace: ResolvedMapPlace? = nil,
        savedPlaces: [SavedPlace] = [],
        knownCalendars: [(name: String, color: String)] = [],
        initialCalendarName: String? = nil,
        initialCalendarColor: String? = nil,
        onCreated: @escaping (CalendarEvent) -> Void
    ) {
        let fallbackRange = CalendarEventDraft.defaultTimeRange(forAnchor: Date())
        let start = initialStart ?? fallbackRange.start
        let end = (initialEnd != nil && initialEnd! > start) ? initialEnd! : start.addingTimeInterval(3600)
        let calName = initialCalendarName?.trimmingCharacters(in: .whitespacesAndNewlines)
        let calColor = initialCalendarColor?.trimmingCharacters(in: .whitespacesAndNewlines)
        let matchedSavedId: String? = initialPlace.flatMap { place in
            savedPlaces.first(where: {
                $0.id == place.id || MapAnchorLogic.haversineMiles(.init(lat: $0.lat, lng: $0.lng), place.anchorCoordinate) < 0.02
            })?.id
        }
        self.editingEvent = nil
        self.knownCalendars = knownCalendars
        self.onSaved = onCreated
        self.onDeleted = nil
        _title = State(initialValue: "")
        _calendarName = State(initialValue: (calName?.isEmpty == false) ? calName! : "Calendar")
        _colorHex = State(initialValue: (calColor?.isEmpty == false) ? calColor! : "#6366F1")
        _location = State(initialValue: initialPlace.map { $0.address.isEmpty ? $0.title : $0.address } ?? "")
        _locationTitle = State(initialValue: initialPlace?.title ?? "")
        _selectedPlace = State(initialValue: initialPlace)
        _selectedSavedPlaceId = State(initialValue: matchedSavedId)
        _loadedSavedPlaces = State(initialValue: savedPlaces)
        _url = State(initialValue: "")
        _notes = State(initialValue: "")
        _allDay = State(initialValue: false)
        _startDate = State(initialValue: start)
        _endDate = State(initialValue: end)
        _eventTimezone = State(initialValue: TimeZone.current.identifier)
    }

    init(
        editingEvent: CalendarEvent,
        savedPlaces: [SavedPlace] = [],
        knownCalendars: [(name: String, color: String)] = [],
        onSaved: @escaping (CalendarEvent) -> Void,
        onDeleted: ((String) -> Void)? = nil
    ) {
        let draft = CalendarEventDraft(event: editingEvent)
        let existingPlace: ResolvedMapPlace? = {
            guard let lat = draft.locationLat, let lng = draft.locationLng else { return nil }
            let placeTitle = draft.locationTitle.isEmpty ? draft.location : draft.locationTitle
            return ResolvedMapPlace(
                id: "event-\(editingEvent.id)",
                title: placeTitle.isEmpty ? draft.title : placeTitle,
                address: draft.location,
                lat: lat,
                lng: lng
            )
        }()
        let matchedSavedId: String? = existingPlace.flatMap { place in
            savedPlaces.first(where: {
                MapAnchorLogic.haversineMiles(.init(lat: $0.lat, lng: $0.lng), place.anchorCoordinate) < 0.02
            })?.id
        }
        self.editingEvent = editingEvent
        self.knownCalendars = knownCalendars
        self.onSaved = onSaved
        self.onDeleted = onDeleted
        _title = State(initialValue: draft.title)
        _calendarName = State(initialValue: draft.calendarName)
        _colorHex = State(initialValue: draft.calendarColor)
        _location = State(initialValue: draft.location)
        _locationTitle = State(initialValue: draft.locationTitle)
        _selectedPlace = State(initialValue: existingPlace)
        _selectedSavedPlaceId = State(initialValue: matchedSavedId)
        _loadedSavedPlaces = State(initialValue: savedPlaces)
        _url = State(initialValue: draft.url)
        _notes = State(initialValue: draft.notes)
        _allDay = State(initialValue: draft.allDay)
        _startDate = State(initialValue: draft.startDate)
        _endDate = State(initialValue: draft.endDate)
        _eventTimezone = State(initialValue: draft.timezone)
    }

    private var isEditing: Bool {
        editingEvent != nil
    }

    private var quickPickPlaces: [SavedPlace] {
        Array(SavedPlaceMatcher.sortedForQuickPick(loadedSavedPlaces).prefix(6))
    }

    private var matchingSavedPlaces: [SavedPlace] {
        let trimmed = location.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !MapAnchorLogic.isVirtualLocation(trimmed) else { return [] }
        return SavedPlaceMatcher.matching(query: trimmed, in: loadedSavedPlaces, limit: 4)
    }

    private var colorSwatches: [String] {
        let normalized = colorHex.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !normalized.isEmpty,
              !baseColorSwatches.contains(where: { $0.caseInsensitiveCompare(normalized) == .orderedSame })
        else {
            return baseColorSwatches
        }
        return [normalized] + baseColorSwatches
    }

    private var currentDurationMinutes: Int {
        Int(round(endDate.timeIntervalSince(startDate) / 60.0))
    }

    private var currentDraft: CalendarEventDraft {
        CalendarEventDraft(
            title: title,
            calendarName: calendarName,
            calendarColor: colorHex,
            location: location,
            locationTitle: locationTitle,
            locationLat: selectedPlace?.lat,
            locationLng: selectedPlace?.lng,
            url: url,
            notes: notes,
            allDay: allDay,
            startDate: startDate,
            endDate: endDate,
            timezone: eventTimezone
        )
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(isEditing ? "Edit Calendar Event" : "New Calendar Event")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }
            .padding(.horizontal, 20)
            .padding(.top, 18)
            .padding(.bottom, 12)

            Divider().overlay(theme.palette.border)

            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    if let errorMessage {
                        Text(errorMessage)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        Text("Title")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        TextField("Design review, 1:1, focus block\u{2026}", text: $title)
                            .textFieldStyle(.roundedBorder)
                    }

                    Toggle("All-day event", isOn: $allDay)
                        .toggleStyle(.checkbox)
                        .onChange(of: allDay) { _, nextAllDay in
                            let normalized = CalendarEventDraft.normalizedDatesForAllDayToggle(
                                allDay: nextAllDay,
                                startDate: startDate,
                                endDate: endDate
                            )
                            startDate = normalized.start
                            endDate = normalized.end
                        }

                    VStack(alignment: .leading, spacing: 8) {
                        HStack(spacing: 12) {
                            VStack(alignment: .leading, spacing: 4) {
                                Text("Starts")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.palette.secondaryText)
                                DatePicker(
                                    "",
                                    selection: $startDate,
                                    displayedComponents: allDay ? [.date] : [.date, .hourAndMinute]
                                )
                                .labelsHidden()
                                .onChange(of: startDate) { oldStart, newStart in
                                    endDate = CalendarEventDraft.adjustedEndDate(
                                        oldStart: oldStart,
                                        newStart: newStart,
                                        currentEnd: endDate,
                                        allDay: allDay
                                    )
                                }
                            }
                            VStack(alignment: .leading, spacing: 4) {
                                Text("Ends")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.palette.secondaryText)
                                DatePicker(
                                    "",
                                    selection: $endDate,
                                    in: startDate...,
                                    displayedComponents: allDay ? [.date] : [.date, .hourAndMinute]
                                )
                                .labelsHidden()
                            }
                        }

                        if !allDay {
                            HStack(spacing: 6) {
                                Text("Duration")
                                    .font(.system(size: 10.5))
                                    .foregroundStyle(theme.palette.tertiaryText)
                                ForEach(quickDurationMinutes, id: \.self) { mins in
                                    let label = mins >= 60 ? "\(mins / 60)h" : "\(mins)m"
                                    let active = currentDurationMinutes == mins
                                    Button(label) {
                                        endDate = startDate.addingTimeInterval(Double(mins) * 60)
                                    }
                                    .buttonStyle(.plain)
                                    .font(.system(size: 11, weight: active ? .semibold : .regular, design: .monospaced))
                                    .foregroundStyle(active ? theme.palette.accent : theme.palette.secondaryText)
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 3)
                                    .background(
                                        active
                                            ? theme.swiftUIColor("accent-soft", fallback: theme.palette.selected)
                                            : theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface),
                                        in: Capsule()
                                    )
                                    .overlay(
                                        Capsule().stroke(
                                            active ? theme.palette.accent.opacity(0.45) : theme.palette.border
                                        )
                                    )
                                }
                            }
                        }
                    }

                    HStack(spacing: 12) {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("Calendar")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            HStack(spacing: 6) {
                                TextField("Calendar", text: $calendarName)
                                    .textFieldStyle(.roundedBorder)
                                if !knownCalendars.isEmpty {
                                    Menu {
                                        ForEach(knownCalendars, id: \.name) { cal in
                                            Button {
                                                calendarName = cal.name
                                                colorHex = cal.color
                                            } label: {
                                                Text(cal.name)
                                            }
                                        }
                                    } label: {
                                        Image(systemName: "chevron.up.chevron.down")
                                            .font(.system(size: 10, weight: .semibold))
                                            .foregroundStyle(theme.palette.secondaryText)
                                            .frame(width: 24, height: 22)
                                            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 5))
                                            .overlay(RoundedRectangle(cornerRadius: 5).stroke(theme.palette.border))
                                    }
                                    .menuStyle(.borderlessButton)
                                    .fixedSize()
                                    .help("Choose an existing calendar")
                                }
                            }
                        }

                        VStack(alignment: .leading, spacing: 6) {
                            Text("Color")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            HStack(spacing: 6) {
                                ForEach(colorSwatches, id: \.self) { hex in
                                    Button {
                                        colorHex = hex
                                    } label: {
                                        Circle()
                                            .fill(Color(cssHex: hex) ?? theme.palette.accent)
                                            .frame(width: 18, height: 18)
                                            .overlay(
                                                Circle()
                                                    .stroke(
                                                        theme.palette.text,
                                                        lineWidth: colorHex.caseInsensitiveCompare(hex) == .orderedSame ? 2 : 0
                                                    )
                                                    .padding(-2)
                                            )
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                            .padding(.top, 4)
                        }
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text("Location")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            Spacer()
                            if selectedSavedPlaceId != nil {
                                Text("✓ Saved place")
                                    .font(.system(size: 10.5, weight: .medium))
                                    .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                            } else if selectedPlace != nil {
                                Text("✓ MapKit pin verified")
                                    .font(.system(size: 10.5, weight: .medium))
                                    .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                            }
                        }

                        if !quickPickPlaces.isEmpty {
                            ScrollView(.horizontal, showsIndicators: false) {
                                HStack(spacing: 6) {
                                    ForEach(quickPickPlaces) { place in
                                        let isPicked = selectedSavedPlaceId == place.id
                                        Button {
                                            applySavedPlace(place)
                                        } label: {
                                            HStack(spacing: 4) {
                                                Image(systemName: SavedPlaceMatcher.kindSymbol(place.kind))
                                                    .font(.system(size: 9.5, weight: .semibold))
                                                Text(place.label.isEmpty ? SavedPlaceMatcher.kindLabel(place.kind) : place.label)
                                                    .font(.system(size: 11, weight: isPicked ? .semibold : .medium))
                                                    .lineLimit(1)
                                            }
                                            .foregroundStyle(isPicked ? theme.palette.accent : theme.palette.secondaryText)
                                            .padding(.horizontal, 8)
                                            .padding(.vertical, 3.5)
                                            .background(
                                                isPicked
                                                    ? theme.swiftUIColor("accent-soft", fallback: theme.palette.selected)
                                                    : theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface),
                                                in: Capsule()
                                            )
                                            .overlay(
                                                Capsule().stroke(
                                                    isPicked ? theme.palette.accent.opacity(0.5) : theme.palette.border
                                                )
                                            )
                                        }
                                        .buttonStyle(.plain)
                                        .help(place.address.isEmpty ? place.label : place.address)
                                    }
                                }
                            }
                        }

                        HStack(spacing: 6) {
                            TextField("Search Home, favorite place, address, or Zoom link", text: $location)
                                .textFieldStyle(.roundedBorder)
                                .onChange(of: location) { _, next in
                                    if ignoreNextLocationChange {
                                        ignoreNextLocationChange = false
                                        return
                                    }
                                    if selectedPlace?.address != next && selectedPlace?.title != next {
                                        selectedPlace = nil
                                        selectedSavedPlaceId = nil
                                        locationTitle = ""
                                    }
                                    placeCompleter.query = next
                                    showSuggestions = !next.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                                        && !MapAnchorLogic.isVirtualLocation(next)
                                }
                                .onSubmit {
                                    if let exact = SavedPlaceMatcher.exactMatch(for: location, in: loadedSavedPlaces) {
                                        applySavedPlace(exact)
                                    }
                                }

                            if !location.isEmpty || selectedPlace != nil {
                                Button {
                                    clearLocation()
                                } label: {
                                    Image(systemName: "xmark.circle.fill")
                                        .font(.system(size: 13))
                                        .foregroundStyle(theme.palette.tertiaryText)
                                }
                                .buttonStyle(.plain)
                                .help("Clear location")
                            }
                        }

                        let savedMatches = matchingSavedPlaces
                        let mapSuggestions = Array(placeCompleter.suggestions.prefix(4))
                        if showSuggestions && (!savedMatches.isEmpty || !mapSuggestions.isEmpty) {
                            VStack(alignment: .leading, spacing: 2) {
                                ForEach(savedMatches) { place in
                                    Button {
                                        applySavedPlace(place)
                                    } label: {
                                        HStack(spacing: 8) {
                                            Image(systemName: SavedPlaceMatcher.kindSymbol(place.kind))
                                                .font(.system(size: 11, weight: .semibold))
                                                .foregroundStyle(theme.palette.accent)
                                                .frame(width: 16)
                                            VStack(alignment: .leading, spacing: 1) {
                                                HStack(spacing: 6) {
                                                    Text(place.label.isEmpty ? SavedPlaceMatcher.kindLabel(place.kind) : place.label)
                                                        .font(.system(size: 12, weight: .semibold))
                                                        .foregroundStyle(theme.palette.text)
                                                        .lineLimit(1)
                                                    Text(SavedPlaceMatcher.kindLabel(place.kind))
                                                        .font(.system(size: 9.5, weight: .semibold))
                                                        .foregroundStyle(theme.palette.accent)
                                                        .padding(.horizontal, 5)
                                                        .padding(.vertical, 1)
                                                        .background(
                                                            theme.swiftUIColor("accent-soft", fallback: theme.palette.selected),
                                                            in: Capsule()
                                                        )
                                                }
                                                let subtitle = place.address.isEmpty ? place.locationTitle : place.address
                                                if !subtitle.isEmpty {
                                                    Text(subtitle)
                                                        .font(.system(size: 10.5))
                                                        .foregroundStyle(theme.palette.secondaryText)
                                                        .lineLimit(1)
                                                }
                                            }
                                            Spacer()
                                        }
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 5)
                                    }
                                    .buttonStyle(.plain)
                                }

                                if !savedMatches.isEmpty && !mapSuggestions.isEmpty {
                                    Divider().overlay(theme.palette.border).padding(.vertical, 2)
                                }

                                ForEach(Array(mapSuggestions.enumerated()), id: \.offset) { _, item in
                                    Button {
                                        showSuggestions = false
                                        Task {
                                            if let resolved = await placeCompleter.resolve(item) {
                                                selectedPlace = resolved
                                                selectedSavedPlaceId = nil
                                                locationTitle = resolved.title
                                                ignoreNextLocationChange = true
                                                location = resolved.address.isEmpty ? resolved.title : resolved.address
                                                placeCompleter.suggestions = []
                                            }
                                        }
                                    } label: {
                                        HStack(spacing: 8) {
                                            Image(systemName: "mappin.and.ellipse")
                                                .font(.system(size: 11))
                                                .foregroundStyle(theme.palette.tertiaryText)
                                                .frame(width: 16)
                                            VStack(alignment: .leading, spacing: 1) {
                                                Text(item.title)
                                                    .font(.system(size: 12, weight: .semibold))
                                                    .foregroundStyle(theme.palette.text)
                                                    .lineLimit(1)
                                                if !item.subtitle.isEmpty {
                                                    Text(item.subtitle)
                                                        .font(.system(size: 10.5))
                                                        .foregroundStyle(theme.palette.secondaryText)
                                                        .lineLimit(1)
                                                }
                                            }
                                            Spacer()
                                        }
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 5)
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                            .padding(4)
                            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                            .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
                        }

                        if let place = selectedPlace {
                            HStack(spacing: 10) {
                                EventMiniMapThumbnail(lat: place.lat, lng: place.lng, pinColor: Color(cssHex: colorHex) ?? theme.palette.accent)
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(place.title)
                                        .font(.system(size: 12, weight: .semibold))
                                        .foregroundStyle(theme.palette.text)
                                    if !place.address.isEmpty && place.address != place.title {
                                        Text(place.address)
                                            .font(.system(size: 11))
                                            .foregroundStyle(theme.palette.secondaryText)
                                            .lineLimit(2)
                                    }
                                    Text(String(format: "%.4f, %.4f · Syncs to Apple Calendar", place.lat, place.lng))
                                        .font(.system(size: 10, design: .monospaced))
                                        .foregroundStyle(theme.palette.tertiaryText)
                                }
                                Spacer()
                            }
                            .padding(8)
                            .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.background), in: RoundedRectangle(cornerRadius: 8))
                            .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
                        }
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text("URL")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            Spacer()
                            if let parsedURL = URL(string: url.trimmingCharacters(in: .whitespacesAndNewlines)),
                               let scheme = parsedURL.scheme?.lowercased(),
                               scheme == "http" || scheme == "https" {
                                Link("Open \u{2197}", destination: parsedURL)
                                    .font(.system(size: 10.5, weight: .medium))
                            }
                        }
                        TextField("Meeting link or webpage (optional)", text: $url)
                            .textFieldStyle(.roundedBorder)
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        Text("Notes")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        TextEditor(text: $notes)
                            .font(.system(size: theme.pointSize(.body)))
                            .frame(height: 70)
                            .scrollContentBackground(.hidden)
                            .padding(6)
                            .background(
                                theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface),
                                in: RoundedRectangle(cornerRadius: 6)
                            )
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                    }

                    if let event = editingEvent, !event.attendees.isEmpty {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Attendees (\(event.attendees.count))")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            ScrollView(.horizontal, showsIndicators: false) {
                                HStack(spacing: 6) {
                                    ForEach(Array(event.attendees.enumerated()), id: \.offset) { _, attendee in
                                        let label = attendee.name.isEmpty ? attendee.email : attendee.name
                                        Text(label)
                                            .font(.system(size: 11))
                                            .foregroundStyle(theme.palette.secondaryText)
                                            .padding(.horizontal, 7)
                                            .padding(.vertical, 2)
                                            .background(
                                                theme.swiftUIColor("surface-sunken", fallback: theme.palette.background),
                                                in: Capsule()
                                            )
                                    }
                                }
                            }
                        }
                    }

                    if let event = editingEvent, event.sourceId != nil {
                        Text("Synced from external calendar \u{00B7} edits save in Vesper.")
                            .font(.system(size: 10.5))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                }
                .padding(.horizontal, 20)
                .padding(.vertical, 14)
            }
            .frame(maxHeight: 540)

            Divider().overlay(theme.palette.border)

            HStack {
                if let event = editingEvent {
                    Button(deleting ? "Deleting\u{2026}" : "Delete Event") {
                        deleteExistingEvent(event)
                    }
                    .buttonStyle(.vesper(.danger))
                    .disabled(saving || deleting)
                }
                Spacer()
                Button(saving ? (isEditing ? "Saving\u{2026}" : "Creating\u{2026}") : (isEditing ? "Save Changes" : "Create Event")) {
                    saveEvent()
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving || deleting || !currentDraft.canSave)
                .keyboardShortcut(.defaultAction)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)
        }
        .frame(width: 480)
        .task {
            if loadedSavedPlaces.isEmpty, let client = context.store.client {
                if let resp = try? await client.send(CalendarAPI.listPlaces()) {
                    loadedSavedPlaces = resp.places
                    if selectedSavedPlaceId == nil, let place = selectedPlace {
                        selectedSavedPlaceId = resp.places.first(where: {
                            MapAnchorLogic.haversineMiles(.init(lat: $0.lat, lng: $0.lng), place.anchorCoordinate) < 0.02
                        })?.id
                    }
                }
            }
        }
    }

    private func applySavedPlace(_ place: SavedPlace) {
        let resolvedTitle = place.label.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? (place.locationTitle.isEmpty ? SavedPlaceMatcher.kindLabel(place.kind) : place.locationTitle)
            : place.label
        selectedPlace = ResolvedMapPlace(
            id: "saved-\(place.id)",
            title: resolvedTitle,
            address: place.address,
            lat: place.lat,
            lng: place.lng
        )
        selectedSavedPlaceId = place.id
        locationTitle = resolvedTitle
        ignoreNextLocationChange = true
        location = place.address.isEmpty ? resolvedTitle : place.address
        showSuggestions = false
        placeCompleter.suggestions = []
    }

    private func clearLocation() {
        ignoreNextLocationChange = true
        location = ""
        locationTitle = ""
        selectedPlace = nil
        selectedSavedPlaceId = nil
        showSuggestions = false
        placeCompleter.suggestions = []
    }

    private func saveEvent() {
        // If the user typed "Home", "Work", or a saved place's label without clicking the dropdown,
        // resolve its saved address and coordinates before persisting.
        if selectedPlace == nil,
           !MapAnchorLogic.isVirtualLocation(location),
           let exact = SavedPlaceMatcher.exactMatch(for: location, in: loadedSavedPlaces) {
            applySavedPlace(exact)
        }

        let draft = currentDraft
        guard draft.canSave, let client = context.store.client else { return }
        saving = true
        errorMessage = nil

        Task {
            defer { saving = false }
            do {
                let saved: CalendarEvent
                if let existing = editingEvent {
                    saved = try await client.send(
                        CalendarAPI.updateEvent(
                            id: existing.id,
                            body: draft.makeUpdateBody(against: existing)
                        )
                    )
                } else {
                    let cleanURL = draft.url.trimmingCharacters(in: .whitespacesAndNewlines)
                    saved = try await client.send(
                        CalendarAPI.createEvent(
                            title: draft.trimmedTitle,
                            startAt: CalendarLogic.isoString(from: draft.startDate),
                            endAt: CalendarLogic.isoString(from: draft.effectiveEndDate),
                            allDay: draft.allDay,
                            calendarName: draft.calendarName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : draft.calendarName,
                            calendarColor: draft.calendarColor,
                            location: draft.location.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : draft.location,
                            locationTitle: draft.locationTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : draft.locationTitle,
                            locationLat: draft.locationLat,
                            locationLng: draft.locationLng,
                            notes: draft.notes.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : draft.notes,
                            url: cleanURL.isEmpty ? nil : cleanURL,
                            timezone: draft.timezone
                        )
                    )
                }
                onSaved(saved)
                dismiss()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func deleteExistingEvent(_ event: CalendarEvent) {
        guard let client = context.store.client else { return }
        deleting = true
        errorMessage = nil
        Task {
            defer { deleting = false }
            do {
                _ = try await client.send(CalendarAPI.deleteEvent(id: event.id))
                onDeleted?(event.id)
                dismiss()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - CalDAV & EventKit Sources Sheet

private struct CalendarSourcesSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let sources: [CalendarSource]
    let eventKit: EventKitBridge
    let onChanged: () -> Void

    @State private var name = ""
    @State private var caldavUrl = ""
    @State private var username = ""
    @State private var password = ""
    @State private var colorHex = "#6366F1"
    @State private var saving = false
    @State private var syncingSourceId: String? = nil
    @State private var errorMessage: String?

    private let colorSwatches = ["#6366F1", "#10B981", "#F59E0B", "#EF4444", "#3B82F6", "#EC4899"]

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                Text("Calendar & Reminder Sources")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Done") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            // Native Apple EventKit status row
            HStack(spacing: 10) {
                Image(systemName: "applelogo")
                    .font(.system(size: 16))
                    .foregroundStyle(theme.palette.text)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Apple Calendar & Reminders (EventKit)")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    Text("Calendar: \(eventKit.calendarAuth.label) \u{00B7} Reminders: \(eventKit.remindersAuth.label)")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                Spacer()
                if !eventKit.calendarAuth.isAuthorized || !eventKit.remindersAuth.isAuthorized {
                    Button("Grant Access") {
                        Task { _ = await eventKit.requestAccess() }
                    }
                    .buttonStyle(.vesper(.primary))
                }
            }
            .padding(12)
            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))

            // Configured sources list
            if !sources.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Configured Sources")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)

                    ForEach(sources) { src in
                        HStack(spacing: 10) {
                            Circle()
                                .fill(Color(cssHex: src.color) ?? theme.palette.accent)
                                .frame(width: 10, height: 10)
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 6) {
                                    Text(src.name)
                                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                                    TonePill(label: src.kind.uppercased(), tone: src.kind == "eventkit" ? "done" : "neutral")
                                }
                                if !src.caldavUrl.isEmpty {
                                    Text(src.caldavUrl)
                                        .vesperText(.small, theme)
                                        .foregroundStyle(theme.palette.tertiaryText)
                                        .lineLimit(1)
                                }
                                if !src.lastError.isEmpty {
                                    Text(src.lastError)
                                        .vesperText(.small, theme)
                                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                                        .lineLimit(2)
                                }
                            }
                            Spacer()
                            if src.kind == "caldav" {
                                Button(syncingSourceId == src.id ? "Syncing\u{2026}" : "Sync") {
                                    syncCalDAV(src)
                                }
                                .buttonStyle(.vesper())
                                .disabled(syncingSourceId != nil)
                            }
                            Button {
                                deleteSource(src)
                            } label: {
                                Image(systemName: "trash")
                            }
                            .buttonStyle(.vesper(.danger))
                            .help("Remove source")
                        }
                        .padding(10)
                        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
                    }
                }
            }

            Divider().overlay(theme.palette.border)

            // Add CalDAV source form
            VStack(alignment: .leading, spacing: 10) {
                Text("Add CalDAV Source")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))

                if let errorMessage {
                    Text(errorMessage)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                }

                HStack(spacing: 10) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Name")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        TextField("iCloud, Fastmail, Nextcloud\u{2026}", text: $name)
                            .textFieldStyle(.roundedBorder)
                    }
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Color")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        HStack(spacing: 6) {
                            ForEach(colorSwatches, id: \.self) { hex in
                                Button {
                                    colorHex = hex
                                } label: {
                                    Circle()
                                        .fill(Color(cssHex: hex) ?? theme.palette.accent)
                                        .frame(width: 16, height: 16)
                                        .overlay(
                                            Circle()
                                                .stroke(theme.palette.text, lineWidth: colorHex == hex ? 2 : 0)
                                                .padding(-2)
                                        )
                                }
                                .buttonStyle(.plain)
                            }
                        }
                        .padding(.top, 4)
                    }
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text("CalDAV URL")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    TextField("https://caldav.icloud.com/...", text: $caldavUrl)
                        .textFieldStyle(.roundedBorder)
                }

                HStack(spacing: 10) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Username")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        TextField("user@example.com", text: $username)
                            .textFieldStyle(.roundedBorder)
                    }
                    VStack(alignment: .leading, spacing: 4) {
                        Text("App-Specific Password")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        SecureField("Password", text: $password)
                            .textFieldStyle(.roundedBorder)
                    }
                }

                HStack {
                    Spacer()
                    Button(saving ? "Adding\u{2026}" : "Add CalDAV Source") {
                        addCalDAVSource()
                    }
                    .buttonStyle(.vesper(.primary))
                    .disabled(
                        saving
                            || name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                            || caldavUrl.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    )
                }
            }
        }
        .padding(20)
        .frame(width: 540)
    }

    private func addCalDAVSource() {
        guard let client = context.store.client else { return }
        saving = true
        errorMessage = nil
        Task {
            defer { saving = false }
            do {
                _ = try await client.send(
                    CalendarAPI.upsertSource(
                        kind: "caldav",
                        name: name.trimmingCharacters(in: .whitespacesAndNewlines),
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
                onChanged()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func syncCalDAV(_ source: CalendarSource) {
        guard let client = context.store.client else { return }
        syncingSourceId = source.id
        errorMessage = nil
        Task {
            defer { syncingSourceId = nil }
            do {
                let res = try await client.send(CalendarAPI.syncCalDAVSource(id: source.id))
                context.showToast(
                    ToastItemModel(
                        id: "calendar.caldav.synced.\(source.id)",
                        title: "Synced \(source.name)",
                        description: "\(res.eventsUpserted) events \u{00B7} \(res.remindersUpserted) reminders",
                        tone: .success
                    )
                )
                onChanged()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func deleteSource(_ source: CalendarSource) {
        guard let client = context.store.client else { return }
        Task {
            do {
                _ = try await client.send(CalendarAPI.deleteSource(id: source.id))
                onChanged()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

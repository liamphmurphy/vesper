import MapKit
import SwiftUI
import VesperCore

/// Native SwiftUI workbench for Apple Calendar, Reminders & Focus Integration (`/calendar`).
struct CalendarScreen: View {
    typealias AgendaRange = CalendarNav.AgendaRange
    typealias FocusPreset = CalendarNav.FocusPreset

    @Environment(NativeScreenContext.self) var context
    @Environment(\.vesperTheme) var theme

    @State var eventKit = EventKitBridge.shared

    @State var loading = true
    @State var errorMessage: String? = nil

    @State var agendaRange: AgendaRange = .week
    @State var anchorDate = Calendar.current.startOfDay(for: Date())
    @State var searchQuery = ""
    @State var selectedCalendarName: String? = nil
    @State var selectedReminderList: String? = nil
    @State var showCompletedReminders = false

    @State var events: [CalendarEvent] = []
    @State var reminders: [CalendarReminder] = []
    @State var proposals: [CalendarProposal] = []
    @State var sources: [CalendarSource] = []
    @State var savedPlaces: [SavedPlace] = []
    @State var focusState = CalendarFocusState()

    // Free slots bar
    @State var freeSlotDurationMins = 30
    @State var loadingSlots = false
    @State var freeSlots: [CalendarFreeSlot] = []
    @State var showFreeSlots = false

    // Quick-add reminder
    @State var quickReminderTitle = ""
    @State var quickReminderDueToday = false
    @State var addingReminder = false
    @FocusState var quickReminderFocused: Bool

    // Sheets & confirmations
    @State var newEventSheetOpen = false
    @State var newEventInitialStart: Date? = nil
    @State var newEventInitialEnd: Date? = nil
    @State private var editingEvent: CalendarEvent? = nil
    @State private var pendingDeleteEvent: CalendarEvent? = nil
    @State var pendingDeleteReminder: CalendarReminder? = nil
    @State private var hoveredEventId: String? = nil
    @State var sourcesSheetOpen = false

    @State var busyProposalIds: Set<String> = []
    @State var savingFocus = false
    @State var relatedContextEventId: String? = nil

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

    var visibleReminders: [CalendarReminder] {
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
        let currentEvents = filteredEvents
        let currentReminders = visibleReminders
        let findTexts = currentEvents.map(Self.eventSearchText) + currentReminders.map(Self.reminderSearchText)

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
                ScrollViewReader { proxy in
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
                    .onChange(of: context.find.current) { _, idx in
                        guard let idx else { return }
                        if idx < currentEvents.count {
                            withAnimation(.easeOut(duration: 0.16)) {
                                proxy.scrollTo("event:\(currentEvents[idx].id)", anchor: .center)
                            }
                        } else {
                            let remIdx = idx - currentEvents.count
                            if remIdx < currentReminders.count {
                                withAnimation(.easeOut(duration: 0.16)) {
                                    proxy.scrollTo("rem:\(currentReminders[remIdx].id)", anchor: .center)
                                }
                            }
                        }
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(theme.palette.background)
        .onChange(of: findTexts, initial: true) { _, next in
            context.find.texts = next
        }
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
                eventKit.setSyncCompletedHandler { _ in
                    Task { await reloadAll() }
                }
                eventKit.startBackgroundSync(using: client)
            }
            await reloadAll()
        }
        .onDisappear {
            // Background sync keeps running; only this screen's reload hook goes away.
            eventKit.setSyncCompletedHandler(nil)
            context.onCommand = nil
            context.find.texts = []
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
                    let deletedSnapshot = events.first(where: { $0.id == deletedId }) ?? event
                    events.removeAll { $0.id == deletedId }
                    if relatedContextEventId == deletedId {
                        relatedContextEventId = nil
                    }
                    showDeletedEventUndoToast(deletedSnapshot)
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
        .alert(
            "Delete Reminder?",
            isPresented: Binding(
                get: { pendingDeleteReminder != nil },
                set: { open in if !open { pendingDeleteReminder = nil } }
            ),
            presenting: pendingDeleteReminder
        ) { reminder in
            Button("Delete", role: .destructive) {
                pendingDeleteReminder = nil
                deleteReminder(reminder)
            }
            Button("Cancel", role: .cancel) {
                pendingDeleteReminder = nil
            }
        } message: { reminder in
            let title = reminder.title.isEmpty ? "(Untitled)" : reminder.title
            Text("Remove \u{201C}\(title)\u{201D} from Reminders?")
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
                                        .id("event:\(event.id)")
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

    static func eventSearchText(_ event: CalendarEvent) -> String {
        [event.title, event.calendarName, event.locationTitle, event.location, event.notes].joined(separator: " ")
    }

    static func reminderSearchText(_ reminder: CalendarReminder) -> String {
        [reminder.title, reminder.listName, reminder.notes].joined(separator: " ")
    }

    private func eventCard(_ event: CalendarEvent) -> some View {
        let dotColor = Color(cssHex: event.calendarColor) ?? theme.palette.accent
        let isFocused = context.match.query["event"] == event.id || relatedContextEventId == event.id
        let isHovered = hoveredEventId == event.id
        let isFindMatch = context.find.matches(Self.eventSearchText(event))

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
        .background(isFindMatch ? theme.palette.selected : theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(
                    isFocused || isFindMatch
                        ? theme.palette.accent
                        : (isHovered ? theme.palette.accent.opacity(0.55) : theme.palette.border),
                    lineWidth: (isFocused || isFindMatch) ? 1.5 : 1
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
}

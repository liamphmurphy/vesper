import MapKit
import SwiftUI
import VesperCore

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

struct CalendarSourcesSheet: View {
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

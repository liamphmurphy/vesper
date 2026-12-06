import CoreLocation
import MapKit
import SwiftUI
import VesperCore

// MARK: - Shared iOS Calendar & Map Helpers

enum IOSCalendarStyle {
    static func color(from hex: String) -> Color {
        guard let rgba = RGBA(hex: hex) else { return .accentColor }
        return Color(red: rgba.red, green: rgba.green, blue: rgba.blue, opacity: rgba.alpha)
    }

    static func priorityLabel(_ priority: Int) -> String {
        switch priority {
        case 1...4: return "High"
        case 5: return "Medium"
        case 6...9: return "Low"
        default: return "None"
        }
    }

    static func priorityColor(_ priority: Int) -> Color {
        switch priority {
        case 1...4: return .red
        case 5: return .orange
        case 6...9: return .blue
        default: return .secondary
        }
    }

    /// Apple Maps directions from the current location to one coordinate. A nil `mode` uses the
    /// person's default transport in Maps (for lists with no Drive/Walk/Transit picker).
    static func appleMapsDirectionsURL(lat: Double, lng: Double, mode: AppleMapsHandoff.Mode? = nil) -> URL? {
        AppleMapsHandoff.directionsURL(through: [MapAnchorLogic.Coordinate(lat: lat, lng: lng)], mode: mode)
    }
}

/// Resolved place from online `MKLocalSearch` on iOS (gracefully unused while offline).
struct IOSResolvedPlace: Identifiable, Sendable, Equatable, Hashable {
    let id = UUID()
    let title: String
    let address: String
    let lat: Double
    let lng: Double
}

@MainActor
@Observable
final class IOSPlaceSearcher {
    var results: [IOSResolvedPlace] = []
    var isSearching = false
    var errorMessage: String?

    func search(query: String, region: MKCoordinateRegion? = nil) async {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            results = []
            errorMessage = nil
            return
        }
        isSearching = true
        errorMessage = nil
        defer { isSearching = false }

        let req = MKLocalSearch.Request()
        req.naturalLanguageQuery = trimmed
        if let region {
            req.region = region
        }
        do {
            let response = try await MKLocalSearch(request: req).start()
            results = response.mapItems.prefix(6).map { item in
                let coord = item.location.coordinate
                let addr = item.addressRepresentations?.fullAddress(includingRegion: true, singleLine: true)
                    ?? item.address?.fullAddress
                    ?? ""
                return IOSResolvedPlace(
                    title: item.name ?? trimmed,
                    address: addr,
                    lat: coord.latitude,
                    lng: coord.longitude
                )
            }
            if results.isEmpty {
                errorMessage = "No matching places found."
            }
        } catch {
            results = []
            errorMessage = "Place search unavailable offline — you can still pick a saved place or enter an address."
        }
    }
}

// MARK: - Event Create / Edit Sheet

struct CalendarEventEditorSheet: View {
    @Environment(\.dismiss) private var dismiss

    let existing: CalendarEvent?
    let initialDate: Date
    let knownCalendars: [(name: String, color: String)]
    let savedPlaces: [SavedPlace]
    let isOnline: Bool
    let onCreate: (CreateCalendarEventBody) async -> Bool
    let onUpdate: (String, String?, UpdateCalendarEventBody) async -> Bool
    let onDelete: ((CalendarEvent) async -> Bool)?

    @State private var title: String
    @State private var allDay: Bool
    @State private var startDate: Date
    @State private var endDate: Date
    @State private var calendarName: String
    @State private var calendarColor: String
    @State private var location: String
    @State private var locationTitle: String
    @State private var locationLat: Double?
    @State private var locationLng: Double?
    @State private var hadInitialCoords: Bool
    @State private var url: String
    @State private var notes: String

    @State private var placeSearcher = IOSPlaceSearcher()
    @State private var saving = false
    @State private var confirmDelete = false

    init(
        existing: CalendarEvent? = nil,
        initialDate: Date = Date(),
        knownCalendars: [(name: String, color: String)] = [],
        savedPlaces: [SavedPlace] = [],
        isOnline: Bool,
        onCreate: @escaping (CreateCalendarEventBody) async -> Bool,
        onUpdate: @escaping (String, String?, UpdateCalendarEventBody) async -> Bool,
        onDelete: ((CalendarEvent) async -> Bool)? = nil
    ) {
        self.existing = existing
        self.initialDate = initialDate
        self.knownCalendars = knownCalendars
        self.savedPlaces = savedPlaces
        self.isOnline = isOnline
        self.onCreate = onCreate
        self.onUpdate = onUpdate
        self.onDelete = onDelete

        let cal = Calendar.current
        let defaultStart: Date = {
            if let existing, let parsed = APIDate.parse(existing.startAt) { return parsed }
            let dayStart = cal.startOfDay(for: initialDate)
            let hour = cal.isDateInToday(initialDate)
                ? min(22, cal.component(.hour, from: Date()) + 1)
                : 9
            return cal.date(byAdding: .hour, value: hour, to: dayStart) ?? initialDate
        }()
        let defaultEnd: Date = {
            if let existing, let parsed = APIDate.parse(existing.endAt), parsed > defaultStart { return parsed }
            return defaultStart.addingTimeInterval(3600)
        }()

        let firstCal = knownCalendars.first
        _title = State(initialValue: existing?.title ?? "")
        _allDay = State(initialValue: existing?.allDay ?? false)
        _startDate = State(initialValue: defaultStart)
        _endDate = State(initialValue: defaultEnd)
        _calendarName = State(initialValue: existing?.calendarName ?? firstCal?.name ?? "Calendar")
        _calendarColor = State(initialValue: existing?.calendarColor ?? firstCal?.color ?? "#6366F1")
        _location = State(initialValue: existing?.location ?? "")
        _locationTitle = State(initialValue: existing?.locationTitle ?? "")
        _locationLat = State(initialValue: existing?.locationLat)
        _locationLng = State(initialValue: existing?.locationLng)
        _hadInitialCoords = State(initialValue: existing?.locationLat != nil && existing?.locationLng != nil)
        _url = State(initialValue: existing?.url ?? "")
        _notes = State(initialValue: existing?.notes ?? "")
    }

    private var calendarChoices: [(name: String, color: String)] {
        var list = knownCalendars
        if !list.contains(where: { $0.name.caseInsensitiveCompare(calendarName) == .orderedSame }) {
            list.insert((name: calendarName, color: calendarColor), at: 0)
        }
        return list
    }

    private var quickPickPlaces: [SavedPlace] {
        SavedPlaceMatcher.sortedForQuickPick(savedPlaces)
    }

    var body: some View {
        NavigationStack {
            Form {
                if !isOnline {
                    Section {
                        Label(
                            "Offline mode — changes save locally and sync automatically when your Mac reconnects.",
                            systemImage: "icloud.slash"
                        )
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    }
                }

                Section("Event") {
                    TextField("Title", text: $title)

                    Picker("Calendar", selection: $calendarName) {
                        ForEach(calendarChoices, id: \.name) { cal in
                            HStack(spacing: 8) {
                                Circle()
                                    .fill(IOSCalendarStyle.color(from: cal.color))
                                    .frame(width: 8, height: 8)
                                Text(cal.name)
                            }
                            .tag(cal.name)
                        }
                    }
                    .onChange(of: calendarName) { _, next in
                        if let matched = calendarChoices.first(where: { $0.name == next }) {
                            calendarColor = matched.color
                        }
                    }
                }

                Section("Time") {
                    Toggle("All-day", isOn: $allDay)

                    DatePicker(
                        "Starts",
                        selection: $startDate,
                        displayedComponents: allDay ? [.date] : [.date, .hourAndMinute]
                    )
                    .onChange(of: startDate) { _, next in
                        if endDate <= next {
                            endDate = next.addingTimeInterval(allDay ? 86_400 : 3600)
                        }
                    }

                    DatePicker(
                        "Ends",
                        selection: $endDate,
                        in: startDate...,
                        displayedComponents: allDay ? [.date] : [.date, .hourAndMinute]
                    )
                }

                Section("Location") {
                    HStack {
                        TextField("Address or place name", text: $location)
                            .onChange(of: location) { _, next in
                                if let matched = SavedPlaceMatcher.exactMatch(for: next, in: savedPlaces) {
                                    locationTitle = matched.locationTitle.isEmpty ? matched.label : matched.locationTitle
                                    locationLat = matched.lat
                                    locationLng = matched.lng
                                }
                            }
                        if isOnline && !location.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                            Button {
                                Task { await placeSearcher.search(query: location) }
                            } label: {
                                if placeSearcher.isSearching {
                                    ProgressView()
                                        .controlSize(.small)
                                } else {
                                    Image(systemName: "magnifyingglass")
                                }
                            }
                            .buttonStyle(.borderless)
                            .accessibilityLabel("Search address")
                        }
                    }

                    if let lat = locationLat, let lng = locationLng {
                        HStack(spacing: 6) {
                            Image(systemName: "mappin.and.ellipse")
                                .foregroundStyle(.green)
                            Text(locationTitle.isEmpty ? String(format: "%.4f, %.4f", lat, lng) : locationTitle)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                            Spacer()
                            Button("Clear pin") {
                                locationLat = nil
                                locationLng = nil
                                locationTitle = ""
                            }
                            .font(.caption)
                            .buttonStyle(.borderless)
                        }
                    }

                    if !quickPickPlaces.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 8) {
                                ForEach(quickPickPlaces) { place in
                                    Button {
                                        location = place.address.isEmpty ? place.label : place.address
                                        locationTitle = place.locationTitle.isEmpty ? place.label : place.locationTitle
                                        locationLat = place.lat
                                        locationLng = place.lng
                                        placeSearcher.results = []
                                    } label: {
                                        Label(place.label, systemImage: SavedPlaceMatcher.kindSymbol(place.kind))
                                            .font(.caption.weight(.medium))
                                            .padding(.horizontal, 10)
                                            .padding(.vertical, 6)
                                            .background(Color(.secondarySystemBackground), in: Capsule())
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                            .padding(.vertical, 2)
                        }
                    }

                    if !placeSearcher.results.isEmpty {
                        ForEach(placeSearcher.results) { item in
                            Button {
                                location = item.address.isEmpty ? item.title : item.address
                                locationTitle = item.title
                                locationLat = item.lat
                                locationLng = item.lng
                                placeSearcher.results = []
                            } label: {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(item.title)
                                        .font(.subheadline.weight(.medium))
                                        .foregroundStyle(.primary)
                                    if !item.address.isEmpty {
                                        Text(item.address)
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                            .lineLimit(1)
                                    }
                                }
                            }
                        }
                    }

                    if let msg = placeSearcher.errorMessage {
                        Text(msg)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }

                Section("Details") {
                    TextField("URL", text: $url)
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    TextEditor(text: $notes)
                        .frame(minHeight: 84)
                }

                if let existing, onDelete != nil {
                    Section {
                        Button(role: .destructive) {
                            confirmDelete = true
                        } label: {
                            Label("Delete Event", systemImage: "trash")
                                .frame(maxWidth: .infinity)
                        }
                        .disabled(saving)
                        .confirmationDialog(
                            "Delete \"\(existing.title.isEmpty ? "this event" : existing.title)\"?",
                            isPresented: $confirmDelete,
                            titleVisibility: .visible
                        ) {
                            Button("Delete Event", role: .destructive) {
                                Task {
                                    saving = true
                                    defer { saving = false }
                                    if let onDelete, await onDelete(existing) {
                                        dismiss()
                                    }
                                }
                            }
                            Button("Cancel", role: .cancel) {}
                        }
                    }
                }
            }
            .navigationTitle(existing == nil ? "New Event" : "Edit Event")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(existing == nil ? "Add" : "Save") {
                        Task { await save() }
                    }
                    .disabled(saving || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
        }
    }

    private func save() async {
        let trimmedTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedTitle.isEmpty else { return }

        let cal = Calendar.current
        let effectiveStart: Date
        let effectiveEnd: Date
        if allDay {
            effectiveStart = cal.startOfDay(for: startDate)
            let endDay = cal.startOfDay(for: max(startDate, endDate))
            effectiveEnd = cal.date(byAdding: .day, value: 1, to: endDay) ?? effectiveStart.addingTimeInterval(86_400)
        } else {
            effectiveStart = startDate
            effectiveEnd = max(endDate, startDate.addingTimeInterval(900))
        }

        let trimmedLoc = location.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedLocTitle = locationTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedURL = url.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedNotes = notes.trimmingCharacters(in: .whitespacesAndNewlines)
        let startISO = CalendarLogic.isoString(from: effectiveStart)
        let endISO = CalendarLogic.isoString(from: effectiveEnd)

        saving = true
        defer { saving = false }

        let ok: Bool
        if let existing {
            let clearedCoords = hadInitialCoords && locationLat == nil && locationLng == nil
            let body = UpdateCalendarEventBody(
                calendarName: calendarName,
                calendarColor: calendarColor,
                title: trimmedTitle,
                notes: trimmedNotes,
                location: trimmedLoc,
                locationTitle: trimmedLocTitle,
                locationLat: locationLat,
                locationLng: locationLng,
                clearCoords: clearedCoords ? true : nil,
                url: trimmedURL,
                startAt: startISO,
                endAt: endISO,
                allDay: allDay,
                timezone: TimeZone.current.identifier
            )
            ok = await onUpdate(existing.id, existing.title, body)
        } else {
            let body = CreateCalendarEventBody(
                calendarName: calendarName,
                calendarColor: calendarColor,
                title: trimmedTitle,
                notes: trimmedNotes.isEmpty ? nil : trimmedNotes,
                location: trimmedLoc.isEmpty ? nil : trimmedLoc,
                locationTitle: trimmedLocTitle.isEmpty ? nil : trimmedLocTitle,
                locationLat: locationLat,
                locationLng: locationLng,
                url: trimmedURL.isEmpty ? nil : trimmedURL,
                startAt: startISO,
                endAt: endISO,
                allDay: allDay,
                timezone: TimeZone.current.identifier
            )
            ok = await onCreate(body)
        }
        if ok { dismiss() }
    }
}

// MARK: - Reminder Create / Edit Sheet

struct CalendarReminderEditorSheet: View {
    @Environment(\.dismiss) private var dismiss

    let existing: CalendarReminder?
    let knownLists: [String]
    let isOnline: Bool
    let onCreate: (CreateCalendarReminderBody) async -> Bool
    let onUpdate: (String, String?, UpdateCalendarReminderBody) async -> Bool
    let onDelete: ((CalendarReminder) async -> Bool)?

    @State private var title: String
    @State private var listName: String
    @State private var hasDueDate: Bool
    @State private var dueDate: Date
    @State private var priority: Int
    @State private var completed: Bool
    @State private var notes: String
    @State private var hadInitialDueDate: Bool
    @State private var saving = false
    @State private var confirmDelete = false

    init(
        existing: CalendarReminder? = nil,
        knownLists: [String] = [],
        isOnline: Bool,
        onCreate: @escaping (CreateCalendarReminderBody) async -> Bool,
        onUpdate: @escaping (String, String?, UpdateCalendarReminderBody) async -> Bool,
        onDelete: ((CalendarReminder) async -> Bool)? = nil
    ) {
        self.existing = existing
        self.knownLists = knownLists
        self.isOnline = isOnline
        self.onCreate = onCreate
        self.onUpdate = onUpdate
        self.onDelete = onDelete

        let parsedDue = existing?.dueAt.flatMap { APIDate.parse($0) }
        _title = State(initialValue: existing?.title ?? "")
        _listName = State(initialValue: existing?.listName.isEmpty == false ? (existing?.listName ?? "Reminders") : (knownLists.first ?? "Reminders"))
        _hasDueDate = State(initialValue: parsedDue != nil)
        _dueDate = State(initialValue: parsedDue ?? Date().addingTimeInterval(3600))
        _priority = State(initialValue: existing?.priority ?? 0)
        _completed = State(initialValue: existing?.completed ?? false)
        _notes = State(initialValue: existing?.notes ?? "")
        _hadInitialDueDate = State(initialValue: parsedDue != nil)
    }

    var body: some View {
        NavigationStack {
            Form {
                if !isOnline {
                    Section {
                        Label(
                            "Offline mode — changes save locally and sync automatically when your Mac reconnects.",
                            systemImage: "icloud.slash"
                        )
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    }
                }

                Section("Reminder") {
                    TextField("Title", text: $title)
                    TextField("List (e.g. Reminders, Errands)", text: $listName)
                    if !knownLists.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 8) {
                                ForEach(knownLists, id: \.self) { name in
                                    Button(name) {
                                        listName = name
                                    }
                                    .font(.caption.weight(.medium))
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 5)
                                    .background(
                                        listName.caseInsensitiveCompare(name) == .orderedSame
                                            ? Color.accentColor.opacity(0.18)
                                            : Color(.secondarySystemBackground),
                                        in: Capsule()
                                    )
                                    .buttonStyle(.plain)
                                }
                            }
                            .padding(.vertical, 2)
                        }
                    }
                    if existing != nil {
                        Toggle("Completed", isOn: $completed)
                    }
                }

                Section("Schedule & Priority") {
                    Toggle("Due date", isOn: $hasDueDate)
                    if hasDueDate {
                        DatePicker("Due", selection: $dueDate, displayedComponents: [.date, .hourAndMinute])
                    }
                    Picker("Priority", selection: $priority) {
                        Text("None").tag(0)
                        Text("High").tag(1)
                        Text("Medium").tag(5)
                        Text("Low").tag(9)
                    }
                }

                Section("Notes") {
                    TextEditor(text: $notes)
                        .frame(minHeight: 84)
                }

                if let existing, onDelete != nil {
                    Section {
                        Button(role: .destructive) {
                            confirmDelete = true
                        } label: {
                            Label("Delete Reminder", systemImage: "trash")
                                .frame(maxWidth: .infinity)
                        }
                        .disabled(saving)
                        .confirmationDialog(
                            "Delete \"\(existing.title.isEmpty ? "this reminder" : existing.title)\"?",
                            isPresented: $confirmDelete,
                            titleVisibility: .visible
                        ) {
                            Button("Delete Reminder", role: .destructive) {
                                Task {
                                    saving = true
                                    defer { saving = false }
                                    if let onDelete, await onDelete(existing) {
                                        dismiss()
                                    }
                                }
                            }
                            Button("Cancel", role: .cancel) {}
                        }
                    }
                }
            }
            .navigationTitle(existing == nil ? "New Reminder" : "Edit Reminder")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(existing == nil ? "Add" : "Save") {
                        Task { await save() }
                    }
                    .disabled(saving || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
        }
    }

    private func save() async {
        let trimmedTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedTitle.isEmpty else { return }
        let trimmedList = listName.trimmingCharacters(in: .whitespacesAndNewlines)
        let effectiveList = trimmedList.isEmpty ? "Reminders" : trimmedList
        let trimmedNotes = notes.trimmingCharacters(in: .whitespacesAndNewlines)
        let dueISO = hasDueDate ? CalendarLogic.isoString(from: dueDate) : nil

        saving = true
        defer { saving = false }

        let ok: Bool
        if let existing {
            let body = UpdateCalendarReminderBody(
                listName: effectiveList,
                title: trimmedTitle,
                notes: trimmedNotes,
                dueAt: dueISO,
                clearDue: (hadInitialDueDate && !hasDueDate) ? true : nil,
                priority: priority,
                completed: completed
            )
            ok = await onUpdate(existing.id, existing.title, body)
        } else {
            let body = CreateCalendarReminderBody(
                listName: effectiveList,
                title: trimmedTitle,
                notes: trimmedNotes.isEmpty ? nil : trimmedNotes,
                dueAt: dueISO,
                priority: priority,
                completed: completed
            )
            ok = await onCreate(body)
        }
        if ok { dismiss() }
    }
}

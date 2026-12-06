import CoreLocation
import MapKit
import SwiftUI
import VesperCore

/// Native iOS create/edit sheet for `SavedPlace` (Home, Work, Trip Stay, Favorite).
/// Works both online (with live `MKLocalSearch` autocomplete) and offline (using map center or manual coordinates).
struct SavedPlaceEditorSheet: View {
    @Environment(\.dismiss) private var dismiss

    let existing: SavedPlace?
    let defaultKind: String
    let fallbackCoordinate: CLLocationCoordinate2D?
    let isOnline: Bool
    let onSave: (UpsertSavedPlaceBody) async -> Bool
    let onDelete: ((SavedPlace) async -> Bool)?

    @State private var kind: String
    @State private var label: String
    @State private var locationTitle: String
    @State private var address: String
    @State private var latText: String
    @State private var lngText: String
    @State private var hasStayDates: Bool
    @State private var activeFrom: Date
    @State private var activeTo: Date
    @State private var notes: String

    @State private var searcher = IOSPlaceSearcher()
    @State private var saving = false
    @State private var validationError: String? = nil
    @State private var confirmDelete = false

    init(
        existing: SavedPlace? = nil,
        defaultKind: String = "saved",
        fallbackCoordinate: CLLocationCoordinate2D? = nil,
        isOnline: Bool,
        onSave: @escaping (UpsertSavedPlaceBody) async -> Bool,
        onDelete: ((SavedPlace) async -> Bool)? = nil
    ) {
        self.existing = existing
        self.defaultKind = defaultKind
        self.fallbackCoordinate = fallbackCoordinate
        self.isOnline = isOnline
        self.onSave = onSave
        self.onDelete = onDelete

        let effectiveKind = existing?.kind ?? defaultKind
        let initLat = existing?.lat ?? fallbackCoordinate?.latitude
        let initLng = existing?.lng ?? fallbackCoordinate?.longitude
        let parsedFrom = existing?.activeFrom.flatMap { CalendarLogic.date(fromDayKey: $0) }
        let parsedTo = existing?.activeTo.flatMap { CalendarLogic.date(fromDayKey: $0) }

        _kind = State(initialValue: effectiveKind)
        _label = State(initialValue: existing?.label ?? Self.defaultLabel(for: effectiveKind))
        _locationTitle = State(initialValue: existing?.locationTitle ?? "")
        _address = State(initialValue: existing?.address ?? "")
        _latText = State(initialValue: initLat.map { String(format: "%.5f", $0) } ?? "")
        _lngText = State(initialValue: initLng.map { String(format: "%.5f", $0) } ?? "")
        _hasStayDates = State(initialValue: effectiveKind == "stay" || parsedFrom != nil || parsedTo != nil)
        _activeFrom = State(initialValue: parsedFrom ?? Calendar.current.startOfDay(for: Date()))
        _activeTo = State(initialValue: parsedTo ?? Calendar.current.date(byAdding: .day, value: 3, to: Date()) ?? Date())
        _notes = State(initialValue: existing?.notes ?? "")
    }

    private static func defaultLabel(for kind: String) -> String {
        switch kind {
        case "home": return "Home"
        case "work": return "Work"
        default: return ""
        }
    }

    private var parsedLat: Double? { Double(latText.trimmingCharacters(in: .whitespacesAndNewlines)) }
    private var parsedLng: Double? { Double(lngText.trimmingCharacters(in: .whitespacesAndNewlines)) }

    private var canSave: Bool {
        guard !saving else { return false }
        guard !label.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return false }
        guard let lat = parsedLat, let lng = parsedLng else { return false }
        return (-90...90).contains(lat) && (-180...180).contains(lng)
    }

    var body: some View {
        NavigationStack {
            Form {
                if !isOnline {
                    Section {
                        Label(
                            "Offline mode — saved places queue locally and sync to your Mac once reconnected.",
                            systemImage: "icloud.slash"
                        )
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    }
                }

                Section("Place") {
                    Picker("Type", selection: $kind) {
                        Text("Home").tag("home")
                        Text("Work").tag("work")
                        Text("Trip Stay").tag("stay")
                        Text("Favorite").tag("saved")
                    }
                    .pickerStyle(.segmented)
                    .onChange(of: kind) { _, next in
                        if next == "stay" { hasStayDates = true }
                        if existing == nil && (label.isEmpty || label == "Home" || label == "Work") {
                            label = Self.defaultLabel(for: next)
                        }
                    }

                    TextField("Label (e.g. Home, Hotel Monaco)", text: $label)
                }

                Section("Location & Address") {
                    HStack {
                        TextField("Address or place name", text: $address)
                        if isOnline && !address.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                            Button {
                                Task { await searcher.search(query: address) }
                            } label: {
                                if searcher.isSearching {
                                    ProgressView().controlSize(.small)
                                } else {
                                    Image(systemName: "magnifyingglass")
                                }
                            }
                            .buttonStyle(.borderless)
                            .accessibilityLabel("Search address")
                        }
                    }

                    if !searcher.results.isEmpty {
                        ForEach(searcher.results) { item in
                            Button {
                                locationTitle = item.title
                                address = item.address.isEmpty ? item.title : item.address
                                latText = String(format: "%.5f", item.lat)
                                lngText = String(format: "%.5f", item.lng)
                                if label.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                                    label = item.title
                                }
                                searcher.results = []
                                validationError = nil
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

                    if let msg = searcher.errorMessage {
                        Text(msg)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }

                    HStack(spacing: 12) {
                        TextField("Latitude", text: $latText)
                            .keyboardType(.numbersAndPunctuation)
                        TextField("Longitude", text: $lngText)
                            .keyboardType(.numbersAndPunctuation)
                    }
                    .font(.callout.monospacedDigit())

                    if let fallbackCoordinate {
                        Button {
                            latText = String(format: "%.5f", fallbackCoordinate.latitude)
                            lngText = String(format: "%.5f", fallbackCoordinate.longitude)
                            validationError = nil
                        } label: {
                            Label("Use Current Map Center", systemImage: "scope")
                                .font(.caption.weight(.medium))
                        }
                    }
                }

                if kind == "stay" {
                    Section("Stay Dates") {
                        Toggle("Limit to trip dates", isOn: $hasStayDates)
                        if hasStayDates {
                            DatePicker("Check-in", selection: $activeFrom, displayedComponents: .date)
                                .onChange(of: activeFrom) { _, next in
                                    if activeTo < next { activeTo = next }
                                }
                            DatePicker("Check-out", selection: $activeTo, in: activeFrom..., displayedComponents: .date)
                        }
                    }
                }

                Section("Notes") {
                    TextEditor(text: $notes)
                        .frame(minHeight: 72)
                }

                if let validationError {
                    Section {
                        Text(validationError)
                            .font(.caption)
                            .foregroundStyle(.red)
                    }
                }

                if let existing, onDelete != nil {
                    Section {
                        Button(role: .destructive) {
                            confirmDelete = true
                        } label: {
                            Label("Delete Saved Place", systemImage: "trash")
                                .frame(maxWidth: .infinity)
                        }
                        .disabled(saving)
                        .confirmationDialog(
                            "Delete \"\(existing.label)\"?",
                            isPresented: $confirmDelete,
                            titleVisibility: .visible
                        ) {
                            Button("Delete Place", role: .destructive) {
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
            .navigationTitle(existing == nil ? "Save Place" : "Edit Saved Place")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(existing == nil ? "Save" : "Update") {
                        Task { await submit() }
                    }
                    .disabled(!canSave)
                }
            }
        }
    }

    private func submit() async {
        let trimmedLabel = label.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedLabel.isEmpty else {
            validationError = "Enter a label for this place."
            return
        }
        guard let lat = parsedLat, let lng = parsedLng, (-90...90).contains(lat), (-180...180).contains(lng) else {
            validationError = "Search an address or enter valid latitude and longitude."
            return
        }

        let fmt = DateFormatter()
        fmt.locale = Locale(identifier: "en_US_POSIX")
        fmt.dateFormat = "yyyy-MM-dd"

        let fromStr = (kind == "stay" && hasStayDates) ? fmt.string(from: activeFrom) : nil
        let toStr = (kind == "stay" && hasStayDates) ? fmt.string(from: activeTo) : nil
        let trimmedTitle = locationTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedAddr = address.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedNotes = notes.trimmingCharacters(in: .whitespacesAndNewlines)

        let body = UpsertSavedPlaceBody(
            id: existing?.id,
            label: trimmedLabel,
            kind: kind,
            locationTitle: trimmedTitle.isEmpty ? nil : trimmedTitle,
            address: trimmedAddr.isEmpty ? nil : trimmedAddr,
            lat: lat,
            lng: lng,
            activeFrom: fromStr,
            activeTo: toStr,
            notes: trimmedNotes.isEmpty ? nil : trimmedNotes
        )

        saving = true
        defer { saving = false }
        if await onSave(body) {
            dismiss()
        }
    }
}

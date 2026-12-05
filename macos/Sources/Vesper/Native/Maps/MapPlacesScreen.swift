import CoreLocation
import MapKit
import SwiftUI
import VesperCore

/// First-class Map & Places screen (`/maps`, under Calendar in the Home menu).
/// Combines Calendar day routes (using the 4-tier Home/Trip anchor cascade + MKDirections)
/// with general place search, exploration pins, and a docked Location Assistant for
/// location questions outside of calendars.
struct MapPlacesScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var selectedDate = Calendar.current.startOfDay(for: Date())
    @State private var events: [CalendarEvent] = []
    @State private var savedPlaces: [SavedPlace] = []
    @State private var routeLegs: [RouteLegEstimate] = []
    @State private var loading = true
    @State private var errorMessage: String?

    // Map layers & transport
    @State private var showCalendarLayer = true
    @State private var showRoutesLayer = true
    @State private var showSavedLayer = true
    @State private var showExplorationLayer = true
    @State private var transportMode: TransportMode = .driving
    @State private var showAssistant = true
    @State private var assistantScope: AssistantScope = .allPlaces

    // Search & exploration pins
    @State private var searchText = ""
    @State private var placeCompleter = MapPlaceCompleter()
    @State private var explorationPins: [ResolvedMapPlace] = []
    @State private var selectedPlace: ResolvedMapPlace? = nil
    @State private var cameraPosition: MapCameraPosition = .automatic

    // Anchor & sheets
    @State private var setPlaceSheetOpen = false
    @State private var setPlaceKind = "home"
    @State private var newEventForPlace: ResolvedMapPlace? = nil

    // Location Assistant quick Q&A state
    @State private var assistantInput = ""
    @State private var assistantMessages: [AssistantMessage] = []

    enum TransportMode: String, CaseIterable {
        case driving = "Drive"
        case walking = "Walk"
        case transit = "Transit"

        var mkType: MKDirectionsTransportType {
            switch self {
            case .driving: return .automobile
            case .walking: return .walking
            case .transit: return .transit
            }
        }
    }

    enum AssistantScope: String, CaseIterable {
        case allPlaces = "All Places & Routes"
        case calendarOnly = "Calendar Only"
    }

    struct AssistantMessage: Identifiable, Equatable {
        let id = UUID()
        let isUser: Bool
        let text: String
    }

    private var dayKey: String {
        let df = DateFormatter()
        df.locale = Locale(identifier: "en_US_POSIX")
        df.dateFormat = "yyyy-MM-dd"
        return df.string(from: selectedDate)
    }

    private var physicalEvents: [CalendarEvent] {
        events.filter { ev in
            ev.status.lowercased() != "cancelled"
                && ev.locationLat != nil
                && ev.locationLng != nil
                && !MapAnchorLogic.isVirtualLocation(ev.location)
        }
    }

    private var resolvedAnchor: MapAnchorLogic.ResolvedAnchor {
        MapAnchorLogic.resolveDayAnchor(
            dayKey: dayKey,
            isToday: Calendar.current.isDateInToday(selectedDate),
            events: events,
            savedPlaces: savedPlaces,
            currentLocation: nil
        )
    }

    private var totalDriveMinutes: Int {
        routeLegs.reduce(0) { $0 + $1.travelMinutes }
    }

    private var totalDriveMiles: Double {
        routeLegs.reduce(0) { $0 + $1.distanceMiles }
    }

    var body: some View {
        HStack(spacing: 0) {
            leftItineraryRail
                .frame(width: 260)
                .background(theme.swiftUIColor("bg-sidebar", fallback: theme.palette.surface))

            Divider().overlay(theme.palette.border)

            centerMapCanvas
                .frame(maxWidth: .infinity, maxHeight: .infinity)

            if showAssistant {
                Divider().overlay(theme.palette.border)
                locationAssistantDrawer
                    .frame(width: 340)
                    .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.background))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(theme.palette.background)
        .task(id: dayKey) {
            await reloadData()
        }
        .onChange(of: transportMode) { _, _ in
            Task { await recomputeRoutes() }
        }
        .sheet(item: $newEventForPlace) { place in
            NewCalendarEventSheet(
                initialStart: selectedDate.addingTimeInterval(10 * 3600),
                initialEnd: selectedDate.addingTimeInterval(11 * 3600),
                initialPlace: place
            ) { _ in
                Task { await reloadData() }
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .sheet(isPresented: $setPlaceSheetOpen) {
            SaveAnchorPlaceSheet(defaultKind: setPlaceKind) { _ in
                Task { await reloadData() }
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
    }

    // MARK: - Left Rail: Layers, 4-Tier Anchor & Chronological Itinerary

    private var leftItineraryRail: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                HStack {
                    Text("Map & Places")
                        .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                        .foregroundStyle(theme.palette.text)
                    Spacer()
                    Button {
                        showAssistant.toggle()
                    } label: {
                        Image(systemName: "sparkles")
                            .foregroundStyle(showAssistant ? theme.palette.accent : theme.palette.secondaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Toggle Location Assistant")
                }

                // Day switcher
                HStack(spacing: 6) {
                    Button {
                        selectedDate = Calendar.current.date(byAdding: .day, value: -1, to: selectedDate) ?? selectedDate
                    } label: { Image(systemName: "chevron.left") }
                    .buttonStyle(.vesper())

                    Button("Today") {
                        selectedDate = Calendar.current.startOfDay(for: Date())
                    }
                    .buttonStyle(.vesper())

                    Button {
                        selectedDate = Calendar.current.date(byAdding: .day, value: 1, to: selectedDate) ?? selectedDate
                    } label: { Image(systemName: "chevron.right") }
                    .buttonStyle(.vesper())

                    Spacer()
                    Text(dayKey)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(theme.palette.secondaryText)
                }

                // 4-tier Routing Anchor Card
                VStack(alignment: .leading, spacing: 6) {
                    Text("STARTING ANCHOR")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(theme.palette.tertiaryText)

                    HStack(spacing: 8) {
                        Circle()
                            .fill(resolvedAnchor.coordinate != nil ? Color.green : Color.orange)
                            .frame(width: 8, height: 8)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(resolvedAnchor.label)
                                .font(.system(size: 12.5, weight: .semibold))
                                .foregroundStyle(theme.palette.text)
                            Text(resolvedAnchor.subtitle)
                                .font(.system(size: 11))
                                .foregroundStyle(theme.palette.secondaryText)
                                .lineLimit(1)
                        }
                        Spacer()
                    }

                    HStack(spacing: 6) {
                        Button("Set Home") {
                            setPlaceKind = "home"
                            setPlaceSheetOpen = true
                        }
                        .buttonStyle(.vesper())
                        Button("Add Hotel / Stay") {
                            setPlaceKind = "stay"
                            setPlaceSheetOpen = true
                        }
                        .buttonStyle(.vesper())
                    }
                }
                .padding(10)
                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))

                // Layers
                VStack(alignment: .leading, spacing: 6) {
                    Text("LAYERS")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Toggle("Calendar Events (\(physicalEvents.count))", isOn: $showCalendarLayer)
                        .toggleStyle(.checkbox)
                        .vesperText(.small, theme)
                    Toggle("Driving Routes", isOn: $showRoutesLayer)
                        .toggleStyle(.checkbox)
                        .vesperText(.small, theme)
                    Toggle("Saved Places (\(savedPlaces.count))", isOn: $showSavedLayer)
                        .toggleStyle(.checkbox)
                        .vesperText(.small, theme)
                    Toggle("Search & AI Pins (\(explorationPins.count))", isOn: $showExplorationLayer)
                        .toggleStyle(.checkbox)
                        .vesperText(.small, theme)
                }

                Divider().overlay(theme.palette.border)

                // Day Route Itinerary
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text("DAY ROUTE")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(theme.palette.tertiaryText)
                        Spacer()
                        if totalDriveMinutes > 0 {
                            Text("\(totalDriveMinutes)m · \(String(format: "%.1f mi", totalDriveMiles))")
                                .font(.system(size: 10.5, design: .monospaced))
                                .foregroundStyle(theme.palette.accent)
                        }
                    }

                    if physicalEvents.isEmpty {
                        Text("No geocoded events on \(dayKey). Search places on the map or ask the Location Assistant.")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                    } else {
                        ForEach(Array(physicalEvents.enumerated()), id: \.element.id) { idx, ev in
                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 6) {
                                    Text("\(idx + 1)")
                                        .font(.system(size: 10, weight: .bold))
                                        .foregroundStyle(.white)
                                        .frame(width: 18, height: 18)
                                        .background(Color(cssHex: ev.calendarColor) ?? theme.palette.accent, in: Circle())
                                    Text(ev.title)
                                        .font(.system(size: 12, weight: .semibold))
                                        .foregroundStyle(theme.palette.text)
                                        .lineLimit(1)
                                }
                                Text(ev.locationTitle.isEmpty ? ev.location : ev.locationTitle)
                                    .font(.system(size: 11))
                                    .foregroundStyle(theme.palette.secondaryText)
                                    .lineLimit(1)
                                    .padding(.leading, 24)

                                if idx < routeLegs.count {
                                    let leg = routeLegs[idx]
                                    Text("↓ \(leg.formattedDuration) · \(leg.formattedDistance)\(leg.isTightTransfer ? " · ⚠ Tight" : "")")
                                        .font(.system(size: 10.5, weight: leg.isTightTransfer ? .semibold : .regular))
                                        .foregroundStyle(leg.isTightTransfer ? .red : theme.palette.accent)
                                        .padding(.leading, 24)
                                }
                            }
                        }

                        Button("Send Route to Apple Maps ↗") {
                            var stops: [(String, Double, Double)] = []
                            if let origin = resolvedAnchor.coordinate {
                                stops.append((resolvedAnchor.label, origin.lat, origin.lng))
                            }
                            for ev in physicalEvents {
                                if let lat = ev.locationLat, let lng = ev.locationLng {
                                    stops.append((ev.locationTitle.isEmpty ? ev.title : ev.locationTitle, lat, lng))
                                }
                            }
                            VesperMapKit.openRouteInAppleMaps(stops: stops)
                        }
                        .buttonStyle(.vesper(.primary))
                        .padding(.top, 4)
                    }
                }
            }
            .padding(14)
        }
    }

    // MARK: - Center Interactive MapKit Canvas

    private var centerMapCanvas: some View {
        ZStack(alignment: .topLeading) {
            Map(position: $cameraPosition) {
                if showSavedLayer {
                    ForEach(savedPlaces) { place in
                        Annotation(place.label, coordinate: CLLocationCoordinate2D(latitude: place.lat, longitude: place.lng)) {
                            Circle()
                                .fill(place.kind == "home" ? Color.green : Color.orange)
                                .frame(width: 22, height: 22)
                                .overlay(
                                    Image(systemName: place.kind == "home" ? "house.fill" : "bed.double.fill")
                                        .font(.system(size: 10))
                                        .foregroundStyle(.white)
                                )
                        }
                    }
                }

                if showCalendarLayer {
                    ForEach(Array(physicalEvents.enumerated()), id: \.element.id) { idx, ev in
                        if let lat = ev.locationLat, let lng = ev.locationLng {
                            Annotation(ev.title, coordinate: CLLocationCoordinate2D(latitude: lat, longitude: lng)) {
                                Circle()
                                    .fill(Color(cssHex: ev.calendarColor) ?? theme.palette.accent)
                                    .frame(width: 24, height: 24)
                                    .overlay(
                                        Text("\(idx + 1)")
                                            .font(.system(size: 11, weight: .bold))
                                            .foregroundStyle(.white)
                                    )
                                    .overlay(Circle().stroke(Color.white, lineWidth: 1.5))
                            }
                        }
                    }
                }

                if showRoutesLayer {
                    ForEach(routeLegs) { leg in
                        let coords = leg.polylineCoords.map { CLLocationCoordinate2D(latitude: $0.lat, longitude: $0.lng) }
                        if coords.count >= 2 {
                            MapPolyline(coordinates: coords)
                                .stroke(leg.isTightTransfer ? Color.red : Color.blue, lineWidth: 4)
                        }
                    }
                }

                if showExplorationLayer {
                    ForEach(Array(explorationPins.enumerated()), id: \.element.id) { idx, place in
                        let letter = String(UnicodeScalar(65 + (idx % 26)) ?? "A")
                        Annotation(place.title, coordinate: place.coordinate) {
                            Button {
                                selectedPlace = place
                            } label: {
                                Circle()
                                    .fill(Color.teal)
                                    .frame(width: 24, height: 24)
                                    .overlay(
                                        Text(letter)
                                            .font(.system(size: 11, weight: .bold))
                                            .foregroundStyle(.white)
                                    )
                                    .overlay(Circle().stroke(Color.white, lineWidth: 1.5))
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
            .mapStyle(.standard(elevation: .flat, emphasis: .muted))

            // Floating Search + Transport Bar
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    HStack(spacing: 6) {
                        Image(systemName: "magnifyingglass")
                            .foregroundStyle(theme.palette.accent)
                        TextField("Search places, addresses, or neighborhoods…", text: $searchText)
                            .textFieldStyle(.plain)
                            .onSubmit {
                                Task { await runMapSearch(searchText) }
                            }
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .frame(width: 340)
                    .background(theme.palette.surface.opacity(0.95), in: RoundedRectangle(cornerRadius: 9))
                    .overlay(RoundedRectangle(cornerRadius: 9).stroke(theme.palette.border))

                    Picker("", selection: $transportMode) {
                        ForEach(TransportMode.allCases, id: \.self) { mode in
                            Text(mode.rawValue).tag(mode)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: 210)
                    .padding(4)
                    .background(theme.palette.surface.opacity(0.95), in: RoundedRectangle(cornerRadius: 8))
                }

                HStack(spacing: 6) {
                    ForEach(["Coffee", "Food", "Parking", "EV Charging"], id: \.self) { chip in
                        Button(chip) {
                            searchText = chip
                            Task { await runMapSearch(chip) }
                        }
                        .buttonStyle(.vesper())
                    }
                }
            }
            .padding(14)

            // Selected Exploration Place Popover
            if let place = selectedPlace {
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text(place.title)
                            .font(.system(size: 13.5, weight: .semibold))
                            .foregroundStyle(theme.palette.text)
                        Spacer()
                        Button { selectedPlace = nil } label: {
                            Image(systemName: "xmark")
                                .font(.system(size: 11))
                                .foregroundStyle(theme.palette.secondaryText)
                        }
                        .buttonStyle(.plain)
                    }
                    Text(place.address)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    HStack(spacing: 8) {
                        Button("+ Add to Calendar") {
                            newEventForPlace = place
                        }
                        .buttonStyle(.vesper(.primary))
                        Button("Save Place") {
                            Task { await saveExplorationPlace(place) }
                        }
                        .buttonStyle(.vesper())
                        Button("Apple Maps ↗") {
                            VesperMapKit.openInAppleMaps(title: place.title, lat: place.lat, lng: place.lng)
                        }
                        .buttonStyle(.vesper())
                    }
                }
                .padding(12)
                .frame(width: 340)
                .background(theme.palette.surface.opacity(0.96), in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.teal.opacity(0.5)))
                .padding(16)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
            }
        }
    }

    // MARK: - Right Docked Drawer: General Location Assistant

    private var locationAssistantDrawer: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Location Assistant")
                    .font(.system(size: 13.5, weight: .semibold))
                    .foregroundStyle(theme.palette.text)
                Spacer()
            }

            Picker("", selection: $assistantScope) {
                ForEach(AssistantScope.allCases, id: \.self) { scope in
                    Text(scope.rawValue).tag(scope)
                }
            }
            .labelsHidden()
            .pickerStyle(.segmented)

            ScrollView {
                VStack(alignment: .leading, spacing: 10) {
                    if assistantMessages.isEmpty {
                        Text("Ask general location questions outside your calendar — drive times, stops along a highway, or places near your current map view.")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                            .padding(.top, 8)
                    } else {
                        ForEach(assistantMessages) { msg in
                            Text(msg.text)
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.text)
                                .padding(10)
                                .frame(maxWidth: .infinity, alignment: msg.isUser ? .trailing : .leading)
                                .background(
                                    msg.isUser ? theme.palette.selected : theme.palette.surface,
                                    in: RoundedRectangle(cornerRadius: 9)
                                )
                        }
                    }
                }
            }

            HStack(spacing: 6) {
                TextField("Ask about any place or route…", text: $assistantInput)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit {
                        Task { await submitAssistantQuery() }
                    }
                Button("Search") {
                    Task { await submitAssistantQuery() }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(assistantInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(14)
    }

    // MARK: - Data & Routing

    private func reloadData() async {
        guard let client = context.store.client else { return }
        loading = true
        defer { loading = false }
        let start = selectedDate
        let end = Calendar.current.date(byAdding: .day, value: 1, to: start) ?? start.addingTimeInterval(86_400)
        do {
            async let evResp = client.send(CalendarAPI.listEvents(
                start: CalendarLogic.isoString(from: start),
                end: CalendarLogic.isoString(from: end)
            ))
            async let plResp = client.send(CalendarAPI.listPlaces())
            let (e, p) = try await (evResp, plResp)
            events = e.events
            savedPlaces = p.places
            await recomputeRoutes()
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func recomputeRoutes() async {
        var legs: [RouteLegEstimate] = []
        let stops = physicalEvents
        guard !stops.isEmpty else {
            routeLegs = []
            return
        }

        var prevCoord = resolvedAnchor.coordinate
        var prevLabel = resolvedAnchor.label
        var prevEnd: Date? = nil

        for ev in stops {
            guard let lat = ev.locationLat, let lng = ev.locationLng else { continue }
            let curCoord = MapAnchorLogic.Coordinate(lat: lat, lng: lng)
            let curLabel = ev.locationTitle.isEmpty ? ev.title : ev.locationTitle
            if let from = prevCoord {
                let gapMins: Int? = {
                    guard let pEnd = prevEnd, let curStart = APIDate.parse(ev.startAt) else { return nil }
                    return Int(curStart.timeIntervalSince(pEnd) / 60.0)
                }()
                if let leg = await VesperMapKit.calculateRoute(
                    from: from,
                    to: curCoord,
                    fromLabel: prevLabel,
                    toLabel: curLabel,
                    transport: transportMode.mkType,
                    gapMinutes: gapMins
                ) {
                    legs.append(leg)
                }
            }
            prevCoord = curCoord
            prevLabel = curLabel
            prevEnd = APIDate.parse(ev.endAt)
        }
        routeLegs = legs
    }

    private func runMapSearch(_ query: String) async {
        let results = await placeCompleter.search(query: query)
        explorationPins = results
        if let first = results.first {
            selectedPlace = first
            cameraPosition = .region(MKCoordinateRegion(
                center: first.coordinate,
                span: MKCoordinateSpan(latitudeDelta: 0.06, longitudeDelta: 0.06)
            ))
        }
    }

    private func saveExplorationPlace(_ place: ResolvedMapPlace) async {
        guard let client = context.store.client else { return }
        _ = try? await client.send(CalendarAPI.upsertPlace(
            UpsertSavedPlaceBody(
                label: place.title,
                kind: "saved",
                locationTitle: place.title,
                address: place.address,
                lat: place.lat,
                lng: place.lng
            )
        ))
        await reloadData()
    }

    private func submitAssistantQuery() async {
        let q = assistantInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { return }
        assistantInput = ""
        assistantMessages.append(AssistantMessage(isUser: true, text: q))
        let results = await placeCompleter.search(query: q)
        if results.isEmpty {
            assistantMessages.append(AssistantMessage(
                isUser: false,
                text: "No direct MapKit matches for \"\(q)\". Try a place name, neighborhood, or open a full chat with Judy for multi-stop trip planning."
            ))
        } else {
            explorationPins = results
            selectedPlace = results.first
            let summary = results.prefix(4).enumerated().map { idx, p in
                let letter = String(UnicodeScalar(65 + idx) ?? "A")
                return "\(letter). \(p.title) — \(p.address)"
            }.joined(separator: "\n")
            assistantMessages.append(AssistantMessage(
                isUser: false,
                text: "Pinned \(results.count) place\(results.count == 1 ? "" : "s") on the map:\n\(summary)"
            ))
        }
    }
}

/// Compact sheet to set Home, Work, or a dated hotel/trip Stay anchor via MapKit autocomplete.
private struct SaveAnchorPlaceSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let defaultKind: String
    let onSaved: (SavedPlace) -> Void

    @State private var kind: String = "home"
    @State private var label: String = ""
    @State private var query: String = ""
    @State private var completer = MapPlaceCompleter()
    @State private var resolved: ResolvedMapPlace? = nil
    @State private var useDates = false
    @State private var activeFrom = Date()
    @State private var activeTo = Date().addingTimeInterval(3 * 86_400)
    @State private var saving = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text(kind == "home" ? "Set Home Address" : "Add Hotel / Saved Place")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
            }

            Picker("Type", selection: $kind) {
                Text("Home").tag("home")
                Text("Hotel / Trip Stay").tag("stay")
                Text("Work").tag("work")
                Text("Favorite").tag("saved")
            }
            .pickerStyle(.segmented)

            TextField("Label (e.g. Home, Hotel Monaco Seattle)", text: $label)
                .textFieldStyle(.roundedBorder)

            TextField("Search address or hotel…", text: $query)
                .textFieldStyle(.roundedBorder)
                .onChange(of: query) { _, next in
                    completer.query = next
                }

            if !completer.suggestions.isEmpty {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(Array(completer.suggestions.prefix(4).enumerated()), id: \.offset) { _, item in
                        Button {
                            Task {
                                if let r = await completer.resolve(item) {
                                    resolved = r
                                    query = r.address.isEmpty ? r.title : r.address
                                    if label.isEmpty { label = kind == "home" ? "Home" : r.title }
                                    completer.suggestions = []
                                }
                            }
                        } label: {
                            VStack(alignment: .leading, spacing: 1) {
                                Text(item.title).font(.system(size: 12, weight: .semibold))
                                Text(item.subtitle).font(.system(size: 10.5)).foregroundStyle(theme.palette.secondaryText)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(6)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
            }

            if kind == "stay" {
                HStack(spacing: 12) {
                    DatePicker("From", selection: $activeFrom, displayedComponents: [.date])
                    DatePicker("To", selection: $activeTo, in: activeFrom..., displayedComponents: [.date])
                }
            }

            HStack {
                Spacer()
                Button(saving ? "Saving…" : "Save Place") {
                    Task { await save() }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving || resolved == nil)
            }
        }
        .padding(18)
        .frame(width: 440)
        .onAppear {
            kind = defaultKind
            if kind == "home" { label = "Home" }
        }
    }

    private func save() async {
        guard let resolved, let client = context.store.client else { return }
        saving = true
        defer { saving = false }
        let df = DateFormatter()
        df.locale = Locale(identifier: "en_US_POSIX")
        df.dateFormat = "yyyy-MM-dd"
        let body = UpsertSavedPlaceBody(
            label: label.isEmpty ? resolved.title : label,
            kind: kind,
            locationTitle: resolved.title,
            address: resolved.address,
            lat: resolved.lat,
            lng: resolved.lng,
            activeFrom: kind == "stay" ? df.string(from: activeFrom) : nil,
            activeTo: kind == "stay" ? df.string(from: activeTo) : nil
        )
        if let saved = try? await client.send(CalendarAPI.upsertPlace(body)) {
            onSaved(saved)
            dismiss()
        }
    }
}

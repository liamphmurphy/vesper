import CoreLocation
import MapKit
import SwiftUI
import VesperCore

/// Offline-first iOS Map & Places screen.
/// Shows the day's geocoded calendar itinerary (using `MapAnchorLogic`'s 4-tier anchor cascade),
/// live `MKDirections` routes when online (with straight-line distance fallback offline), and
/// cached/editable Saved Places synced automatically to the paired Mac.
struct MapPlacesView: View {
    let connection: CompanionConnectionManager

    @Environment(\.openURL) private var openURL

    private enum TabMode: String, CaseIterable {
        case itinerary = "Itinerary"
        case places = "Saved Places"
    }

    private enum TransportMode: String, CaseIterable {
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

        var icon: String {
            switch self {
            case .driving: return "car.fill"
            case .walking: return "figure.walk"
            case .transit: return "tram.fill"
            }
        }

        var handoffMode: AppleMapsHandoff.Mode {
            switch self {
            case .driving: return .driving
            case .walking: return .walking
            case .transit: return .transit
            }
        }
    }

    private struct DayStop: Identifiable, Equatable {
        let id: String
        let index: Int
        let event: CalendarEvent
        let location: ResolvedEventLocation
        let isPending: Bool
    }

    private struct ComputedLeg: Identifiable, Equatable {
        let id: String
        let fromLabel: String
        let toLabel: String
        let minutes: Int
        let miles: Double
        let isEstimate: Bool
        let coords: [MapAnchorLogic.Coordinate]
    }

    @State private var tab: TabMode = .itinerary
    @State private var selectedDate = Calendar.current.startOfDay(for: Date())
    @State private var transport: TransportMode = .driving
    @State private var placeKindFilter: String = "all"
    @State private var searchQuery = ""
    @State private var mapExpanded = false

    @State private var cameraPosition: MapCameraPosition = .automatic
    @State private var visibleCenter: CLLocationCoordinate2D? = nil
    @State private var legs: [ComputedLeg] = []
    @State private var selectedStopId: String? = nil

    @State private var showNewPlaceSheet = false
    @State private var newPlaceDefaultKind = "saved"
    @State private var editingPlace: SavedPlace? = nil
    @State private var editingEvent: CalendarEvent? = nil

    @State private var statusBanner: String? = nil
    @State private var errorMessage: String? = nil
    @State private var hapticTick = 0

    private var eventsRequest: APIRequest<CalendarEventListResponse> {
        CompanionOfflineCalendarMapsLogic.offlineEventsRequest(referenceDate: selectedDate)
    }

    private var prevEventsRequest: APIRequest<CalendarEventListResponse> {
        CompanionOfflineCalendarMapsLogic.previousMonthEventsRequest(referenceDate: selectedDate)
    }

    private static let placesRequest = CompanionOfflineCalendarMapsLogic.offlinePlacesRequest()
    private static let sourcesRequest = CompanionOfflineCalendarMapsLogic.offlineSourcesRequest()

    private var isOnline: Bool { connection.apiClient != nil }

    private var cachedEvents: [CalendarEvent] {
        if let data = connection.queryStore.entry(eventsRequest).data { return data.events }
        if let fallback = connection.queryStore.entry(prevEventsRequest).data { return fallback.events }
        return []
    }

    private var eventOverlay: OfflineOverlayResult<CalendarEvent> {
        CompanionOfflineCalendarMapsLogic.applyEventOverlay(
            cached: cachedEvents,
            queue: connection.offlineQueue.items
        )
    }

    private var placeOverlay: OfflineOverlayResult<SavedPlace> {
        CompanionOfflineCalendarMapsLogic.applyPlaceOverlay(
            cached: connection.queryStore.entry(Self.placesRequest).data?.places ?? [],
            queue: connection.offlineQueue.items
        )
    }

    private var knownCalendars: [(name: String, color: String)] {
        let sources = connection.queryStore.entry(Self.sourcesRequest).data?.sources ?? []
        return CalendarLogic.knownCalendars(from: eventOverlay.items, sources: sources)
    }

    private var dayEvents: [CalendarEvent] {
        CompanionOfflineCalendarMapsLogic.eventsOnDay(eventOverlay.items, date: selectedDate)
            .filter { $0.status.lowercased() != "cancelled" }
    }

    private var dayStops: [DayStop] {
        var idx = 0
        var out: [DayStop] = []
        for ev in dayEvents {
            guard let resolved = CompanionOfflineCalendarMapsLogic.resolveLocation(for: ev, places: placeOverlay.items) else {
                continue
            }
            idx += 1
            out.append(
                DayStop(
                    id: ev.id,
                    index: idx,
                    event: ev,
                    location: resolved,
                    isPending: eventOverlay.pendingIds.contains(ev.id)
                )
            )
        }
        return out
    }

    private var unmappedDayEvents: [CalendarEvent] {
        let mappedIds = Set(dayStops.map(\.id))
        return dayEvents.filter { ev in
            !mappedIds.contains(ev.id) && !MapAnchorLogic.isVirtualLocation(ev.location)
        }
    }

    private var dayKey: String {
        let fmt = DateFormatter()
        fmt.locale = Locale(identifier: "en_US_POSIX")
        fmt.dateFormat = "yyyy-MM-dd"
        return fmt.string(from: selectedDate)
    }

    private var resolvedAnchor: MapAnchorLogic.ResolvedAnchor {
        MapAnchorLogic.resolveDayAnchor(
            dayKey: dayKey,
            isToday: Calendar.current.isDateInToday(selectedDate),
            events: dayEvents,
            savedPlaces: placeOverlay.items
        )
    }

    private var filteredPlaces: [SavedPlace] {
        let byKind = placeKindFilter == "all"
            ? placeOverlay.items
            : placeOverlay.items.filter { $0.kind.lowercased() == placeKindFilter }
        let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return byKind }
        return byKind.filter {
            $0.label.lowercased().contains(q)
                || $0.address.lowercased().contains(q)
                || $0.locationTitle.lowercased().contains(q)
                || $0.notes.lowercased().contains(q)
        }
    }

    private var pendingOfflineCount: Int {
        connection.offlineQueue.items.filter { $0.category == .places || $0.category == .calendar }.count
    }

    /// Stops still ahead on the selected day (ended events dropped), for the day-route handoff.
    private var remainingRouteStops: [MapAnchorLogic.Coordinate] {
        AppleMapsHandoff.remainingStops(
            dayStops.map {
                AppleMapsHandoff.TimedStop(
                    coordinate: MapAnchorLogic.Coordinate(lat: $0.location.lat, lng: $0.location.lng),
                    endISO: $0.event.endAt,
                    allDay: $0.event.allDay
                )
            },
            now: Date()
        )
    }

    private var routeComputeKey: String {
        let stopSig = dayStops.map { "\($0.id):\($0.location.lat),\($0.location.lng)" }.joined(separator: "|")
        let anchorSig = resolvedAnchor.coordinate.map { "\($0.lat),\($0.lng)" } ?? "none"
        return "\(dayKey)|\(transport.rawValue)|\(isOnline)|\(anchorSig)|\(stopSig)"
    }

    var body: some View {
        VStack(spacing: 0) {
            mapHeader

            List {
                if !isOnline || pendingOfflineCount > 0 {
                    offlineBannerSection
                }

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
                            Button { self.statusBanner = nil } label: {
                                Image(systemName: "xmark")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }

                Section {
                    Picker("Mode", selection: $tab) {
                        ForEach(TabMode.allCases, id: \.self) { m in
                            Text(m.rawValue).tag(m)
                        }
                    }
                    .pickerStyle(.segmented)
                    .listRowInsets(EdgeInsets(top: 6, leading: 16, bottom: 6, trailing: 16))
                }

                if tab == .itinerary {
                    itineraryControlsSection
                    anchorSection
                    stopsSection
                    if !unmappedDayEvents.isEmpty {
                        unmappedEventsSection
                    }
                } else {
                    savedPlacesFilterSection
                    savedPlacesListSection
                }
            }
            .listStyle(.insetGrouped)
            .refreshable { await refreshAll() }
        }
        .navigationTitle("Map & Places")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Button {
                        newPlaceDefaultKind = "saved"
                        showNewPlaceSheet = true
                    } label: {
                        Label("Save Favorite Place", systemImage: "star.fill")
                    }
                    Button {
                        newPlaceDefaultKind = "home"
                        showNewPlaceSheet = true
                    } label: {
                        Label("Set Home Address", systemImage: "house.fill")
                    }
                    Button {
                        newPlaceDefaultKind = "work"
                        showNewPlaceSheet = true
                    } label: {
                        Label("Set Work Address", systemImage: "briefcase.fill")
                    }
                    Button {
                        newPlaceDefaultKind = "stay"
                        showNewPlaceSheet = true
                    } label: {
                        Label("Add Trip Stay / Hotel", systemImage: "bed.double.fill")
                    }
                } label: {
                    Image(systemName: "plus")
                }
                .accessibilityLabel("Add saved place")
            }
        }
        .sensoryFeedback(.success, trigger: hapticTick)
        .task(id: "\(connection.state)|\(String(describing: eventsRequest.key))") {
            await refreshAll()
        }
        .task(id: routeComputeKey) {
            await computeRoutesAndFitCamera()
        }
        .onChange(of: connection.eventVersion) { _, _ in
            Task { await refreshAll() }
        }
        .sheet(isPresented: $showNewPlaceSheet) {
            SavedPlaceEditorSheet(
                existing: nil,
                defaultKind: newPlaceDefaultKind,
                fallbackCoordinate: visibleCenter,
                isOnline: isOnline,
                onSave: { body in await upsertPlace(body) }
            )
        }
        .sheet(item: $editingPlace) { place in
            SavedPlaceEditorSheet(
                existing: place,
                defaultKind: place.kind,
                fallbackCoordinate: visibleCenter,
                isOnline: isOnline,
                onSave: { body in await upsertPlace(body) },
                onDelete: { target in await deletePlace(target) }
            )
        }
        .sheet(item: $editingEvent) { ev in
            CalendarEventEditorSheet(
                existing: ev,
                initialDate: selectedDate,
                knownCalendars: knownCalendars,
                savedPlaces: placeOverlay.items,
                isOnline: isOnline,
                onCreate: { _ in false },
                onUpdate: { id, title, body in await updateEvent(id: id, title: title, body: body) },
                onDelete: { target in await deleteEvent(target) }
            )
        }
    }

    // MARK: - Map Canvas

    private var mapHeader: some View {
        ZStack(alignment: .bottomTrailing) {
            Map(position: $cameraPosition) {
                if let anchorCoord = resolvedAnchor.coordinate {
                    Annotation(
                        resolvedAnchor.label,
                        coordinate: CLLocationCoordinate2D(latitude: anchorCoord.lat, longitude: anchorCoord.lng)
                    ) {
                        ZStack {
                            Circle()
                                .fill(Color.indigo)
                                .frame(width: 28, height: 28)
                                .overlay(Circle().stroke(.white, lineWidth: 2))
                            Image(systemName: anchorIcon(resolvedAnchor.source))
                                .font(.caption2.bold())
                                .foregroundStyle(.white)
                        }
                    }
                }

                ForEach(placeOverlay.items) { place in
                    let isPending = placeOverlay.pendingIds.contains(place.id)
                    Annotation(
                        place.label,
                        coordinate: CLLocationCoordinate2D(latitude: place.lat, longitude: place.lng)
                    ) {
                        Button {
                            editingPlace = place
                        } label: {
                            ZStack {
                                Circle()
                                    .fill(placeKindColor(place.kind))
                                    .frame(width: 24, height: 24)
                                    .overlay(
                                        Circle().stroke(isPending ? Color.orange : .white, lineWidth: isPending ? 2.5 : 1.5)
                                    )
                                Image(systemName: SavedPlaceMatcher.kindSymbol(place.kind))
                                    .font(.system(size: 10, weight: .bold))
                                    .foregroundStyle(.white)
                            }
                        }
                        .buttonStyle(.plain)
                    }
                }

                ForEach(dayStops) { stop in
                    let isSelected = selectedStopId == stop.id
                    Annotation(
                        stop.event.title,
                        coordinate: CLLocationCoordinate2D(latitude: stop.location.lat, longitude: stop.location.lng)
                    ) {
                        Button {
                            selectedStopId = stop.id
                            focusMap(lat: stop.location.lat, lng: stop.location.lng)
                        } label: {
                            ZStack {
                                Circle()
                                    .fill(IOSCalendarStyle.color(from: stop.event.calendarColor))
                                    .frame(width: isSelected ? 32 : 26, height: isSelected ? 32 : 26)
                                    .overlay(
                                        Circle().stroke(stop.isPending ? Color.orange : .white, lineWidth: 2)
                                    )
                                Text("\(stop.index)")
                                    .font(.caption2.bold())
                                    .foregroundStyle(.white)
                            }
                        }
                        .buttonStyle(.plain)
                    }
                }

                ForEach(legs) { leg in
                    let points = leg.coords.map { CLLocationCoordinate2D(latitude: $0.lat, longitude: $0.lng) }
                    if points.count >= 2 {
                        MapPolyline(coordinates: points)
                            .stroke(
                                leg.isEstimate ? Color.orange.opacity(0.75) : Color.accentColor,
                                style: StrokeStyle(
                                    lineWidth: leg.isEstimate ? 3 : 4,
                                    lineCap: .round,
                                    lineJoin: .round,
                                    dash: leg.isEstimate ? [6, 5] : []
                                )
                            )
                    }
                }
            }
            .onMapCameraChange(frequency: .onEnd) { ctx in
                visibleCenter = ctx.region.center
            }
            .frame(height: mapExpanded ? 420 : 250)

            HStack(spacing: 8) {
                Button {
                    fitAllVisiblePins()
                } label: {
                    Image(systemName: "arrow.up.left.and.arrow.down.right")
                        .font(.caption.weight(.semibold))
                        .padding(8)
                        .background(.ultraThinMaterial, in: Circle())
                }
                .accessibilityLabel("Fit map to pins")

                Button {
                    withAnimation(.easeInOut(duration: 0.2)) {
                        mapExpanded.toggle()
                    }
                } label: {
                    Image(systemName: mapExpanded ? "chevron.up" : "chevron.down")
                        .font(.caption.weight(.semibold))
                        .padding(8)
                        .background(.ultraThinMaterial, in: Circle())
                }
                .accessibilityLabel(mapExpanded ? "Collapse map" : "Expand map")
            }
            .padding(10)
        }
    }

    // MARK: - List Sections

    private var offlineBannerSection: some View {
        Section {
            HStack(spacing: 10) {
                Image(systemName: isOnline ? "arrow.triangle.2.circlepath.circle.fill" : "icloud.slash.fill")
                    .foregroundStyle(isOnline ? .orange : .secondary)
                VStack(alignment: .leading, spacing: 2) {
                    Text(isOnline ? "\(pendingOfflineCount) Pending Sync" : "Offline Map & Places")
                        .font(.subheadline.weight(.semibold))
                    Text(
                        isOnline
                            ? "Offline changes are waiting to sync to your Mac."
                            : "Using cached places & calendar stops with straight-line distance estimates."
                    )
                    .font(.caption)
                    .foregroundStyle(.secondary)
                }
                Spacer()
                if isOnline && pendingOfflineCount > 0 {
                    Button {
                        Task { await syncPendingNow() }
                    } label: {
                        if connection.offlineQueue.isFlushing {
                            ProgressView().controlSize(.small)
                        } else {
                            Text("Sync").font(.caption.weight(.semibold))
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                } else if pendingOfflineCount > 0 {
                    NavigationLink(value: MoreRoute.offlineQueue) {
                        Text("Queue").font(.caption.weight(.semibold))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
            }
        }
    }

    private var itineraryControlsSection: some View {
        Section {
            VStack(spacing: 10) {
                HStack {
                    Button {
                        stepDay(by: -1)
                    } label: {
                        Image(systemName: "chevron.left")
                            .frame(width: 28, height: 28)
                    }
                    .buttonStyle(.bordered)
                    .accessibilityLabel("Previous day")

                    Spacer()

                    Text(CalendarLogic.formatDayHeader(dayKey))
                        .font(.subheadline.weight(.semibold))

                    Spacer()

                    Button("Today") {
                        selectedDate = Calendar.current.startOfDay(for: Date())
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)

                    Button {
                        stepDay(by: 1)
                    } label: {
                        Image(systemName: "chevron.right")
                            .frame(width: 28, height: 28)
                    }
                    .buttonStyle(.bordered)
                    .accessibilityLabel("Next day")
                }

                Picker("Transport", selection: $transport) {
                    ForEach(TransportMode.allCases, id: \.self) { mode in
                        Label(mode.rawValue, systemImage: mode.icon).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
            }
            .padding(.vertical, 2)
        }
    }

    private var anchorSection: some View {
        Section("Starting Anchor") {
            HStack(spacing: 12) {
                Image(systemName: anchorIcon(resolvedAnchor.source))
                    .font(.headline)
                    .foregroundStyle(.indigo)
                    .frame(width: 28)
                VStack(alignment: .leading, spacing: 2) {
                    Text(resolvedAnchor.label)
                        .font(.subheadline.weight(.semibold))
                    Text(resolvedAnchor.subtitle)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                if resolvedAnchor.coordinate == nil {
                    Button("Set Home") {
                        newPlaceDefaultKind = "home"
                        showNewPlaceSheet = true
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                } else if let coord = resolvedAnchor.coordinate {
                    Button {
                        focusMap(lat: coord.lat, lng: coord.lng)
                    } label: {
                        Image(systemName: "scope")
                    }
                    .buttonStyle(.borderless)
                    .accessibilityLabel("Focus anchor")
                }
            }
        }
    }

    @ViewBuilder
    private var stopsSection: some View {
        let totalMins = legs.reduce(0) { $0 + $1.minutes }
        let totalMiles = legs.reduce(0.0) { $0 + $1.miles }
        let headerSuffix = legs.isEmpty
            ? ""
            : " · \(totalMins) min (\(String(format: "%.1f", totalMiles)) mi\(legs.contains(where: \.isEstimate) ? " est." : ""))"

        Section("Day Stops (\(dayStops.count))\(headerSuffix)") {
            if dayStops.isEmpty {
                ContentUnavailableView(
                    "No Mapped Stops",
                    systemImage: "map",
                    description: Text("Calendar events with physical locations or saved-place names for this day appear here.")
                )
            } else {
                let remaining = remainingRouteStops
                if !remaining.isEmpty,
                   let routeURL = AppleMapsHandoff.directionsURL(through: remaining, mode: transport.handoffMode) {
                    Button {
                        openURL(routeURL)
                    } label: {
                        Label(
                            remaining.count == 1
                                ? "Navigate to Next Stop in Maps"
                                : "Start Route in Maps (\(remaining.count) stops)",
                            systemImage: "arrow.triangle.turn.up.right.diamond.fill"
                        )
                        .font(.subheadline.weight(.semibold))
                    }
                }
                ForEach(dayStops) { stop in
                    let leg = legs.first(where: { $0.id == "leg->\(stop.id)" })
                    let stopDirectionsURL = IOSCalendarStyle.appleMapsDirectionsURL(
                        lat: stop.location.lat,
                        lng: stop.location.lng,
                        mode: transport.handoffMode
                    )
                    Button {
                        selectedStopId = stop.id
                        focusMap(lat: stop.location.lat, lng: stop.location.lng)
                    } label: {
                        HStack(alignment: .top, spacing: 10) {
                            ZStack {
                                Circle()
                                    .fill(IOSCalendarStyle.color(from: stop.event.calendarColor))
                                    .frame(width: 24, height: 24)
                                Text("\(stop.index)")
                                    .font(.caption2.bold())
                                    .foregroundStyle(.white)
                            }

                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 6) {
                                    Text(stop.event.title.isEmpty ? "Untitled Event" : stop.event.title)
                                        .font(.body.weight(.semibold))
                                        .foregroundStyle(.primary)
                                        .lineLimit(1)
                                    if stop.isPending {
                                        Image(systemName: "arrow.triangle.2.circlepath")
                                            .font(.caption2)
                                            .foregroundStyle(.orange)
                                    }
                                }
                                Text(CalendarLogic.formatTimeRange(startISO: stop.event.startAt, endISO: stop.event.endAt, allDay: stop.event.allDay))
                                    .font(.caption.monospacedDigit())
                                    .foregroundStyle(.secondary)
                                Text(stop.location.address.isEmpty ? stop.location.title : stop.location.address)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                if let leg {
                                    Label(
                                        "\(leg.minutes) min · \(String(format: "%.1f mi", leg.miles))\(leg.isEstimate ? " (offline direct)" : "") from \(leg.fromLabel)",
                                        systemImage: leg.isEstimate ? "point.topleft.down.curvedto.point.bottomright.up" : transport.icon
                                    )
                                    .font(.caption2)
                                    .foregroundStyle(leg.isEstimate ? .orange : Color.accentColor)
                                }
                            }
                            Spacer()
                            if let stopDirectionsURL {
                                Button {
                                    openURL(stopDirectionsURL)
                                } label: {
                                    Image(systemName: "arrow.triangle.turn.up.right.circle.fill")
                                        .font(.title3)
                                        .foregroundStyle(Color.accentColor)
                                }
                                .buttonStyle(.borderless)
                                .accessibilityLabel("Navigate in Apple Maps")
                            }
                            Button {
                                editingEvent = stop.event
                            } label: {
                                Image(systemName: "pencil.circle")
                                    .foregroundStyle(.secondary)
                            }
                            .buttonStyle(.borderless)
                            .accessibilityLabel("Edit event")
                        }
                        .padding(.vertical, 2)
                    }
                    .buttonStyle(.plain)
                    .swipeActions(edge: .leading, allowsFullSwipe: true) {
                        if let stopDirectionsURL {
                            Button {
                                openURL(stopDirectionsURL)
                            } label: {
                                Label("Directions", systemImage: "arrow.triangle.turn.up.right.diamond.fill")
                            }
                            .tint(.blue)
                        }
                    }
                }
            }
        }
    }

    private var unmappedEventsSection: some View {
        Section("Other Events Today (No Pin)") {
            ForEach(unmappedDayEvents) { ev in
                Button {
                    editingEvent = ev
                } label: {
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(ev.title)
                                .font(.subheadline.weight(.medium))
                                .foregroundStyle(.primary)
                            Text(CalendarLogic.formatTimeRange(startISO: ev.startAt, endISO: ev.endAt, allDay: ev.allDay))
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Text("Add Location")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(Color.accentColor)
                    }
                }
                .buttonStyle(.plain)
            }
        }
    }

    private var savedPlacesFilterSection: some View {
        Section {
            TextField("Filter saved places…", text: $searchQuery)
                .autocorrectionDisabled()

            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach([
                        ("all", "All"),
                        ("home", "Home"),
                        ("work", "Work"),
                        ("stay", "Trip Stays"),
                        ("saved", "Favorites"),
                    ], id: \.0) { key, title in
                        Button(title) {
                            placeKindFilter = key
                        }
                        .font(.caption.weight(.semibold))
                        .padding(.horizontal, 10)
                        .padding(.vertical, 6)
                        .background(
                            placeKindFilter == key ? Color.accentColor.opacity(0.18) : Color(.secondarySystemBackground),
                            in: Capsule()
                        )
                        .foregroundStyle(placeKindFilter == key ? Color.accentColor : .primary)
                        .buttonStyle(.plain)
                    }
                }
            }
            .listRowInsets(EdgeInsets(top: 6, leading: 16, bottom: 6, trailing: 16))
        }
    }

    private var savedPlacesListSection: some View {
        Section("Saved Places (\(filteredPlaces.count))") {
            if filteredPlaces.isEmpty {
                ContentUnavailableView(
                    "No Saved Places",
                    systemImage: "mappin.and.ellipse",
                    description: Text("Tap + to save Home, Work, a Trip Stay, or a Favorite. Works offline too.")
                )
            } else {
                ForEach(filteredPlaces) { place in
                    let isPending = placeOverlay.pendingIds.contains(place.id)
                    // No Drive/Walk/Transit picker on this tab, so Maps picks the person's default mode.
                    let placeDirectionsURL = IOSCalendarStyle.appleMapsDirectionsURL(lat: place.lat, lng: place.lng)
                    Button {
                        focusMap(lat: place.lat, lng: place.lng)
                        editingPlace = place
                    } label: {
                        HStack(spacing: 12) {
                            ZStack {
                                Circle()
                                    .fill(placeKindColor(place.kind).opacity(0.16))
                                    .frame(width: 34, height: 34)
                                Image(systemName: SavedPlaceMatcher.kindSymbol(place.kind))
                                    .foregroundStyle(placeKindColor(place.kind))
                                    .font(.subheadline)
                            }
                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 6) {
                                    Text(place.label)
                                        .font(.body.weight(.semibold))
                                        .foregroundStyle(.primary)
                                    Text(SavedPlaceMatcher.kindLabel(place.kind))
                                        .font(.caption2.weight(.medium))
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 1.5)
                                        .background(.secondary.opacity(0.14), in: Capsule())
                                        .foregroundStyle(.secondary)
                                    if isPending {
                                        Label("Pending", systemImage: "arrow.triangle.2.circlepath")
                                            .font(.caption2.weight(.semibold))
                                            .foregroundStyle(.orange)
                                    }
                                }
                                if !place.address.isEmpty {
                                    Text(place.address)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                }
                                if place.kind == "stay", let from = place.activeFrom {
                                    let span = place.activeTo.map { "\(from) → \($0)" } ?? from
                                    Text(span)
                                        .font(.caption2.monospacedDigit())
                                        .foregroundStyle(.indigo)
                                }
                            }
                            Spacer()
                            if let placeDirectionsURL {
                                Button {
                                    openURL(placeDirectionsURL)
                                } label: {
                                    Image(systemName: "arrow.triangle.turn.up.right.circle.fill")
                                        .font(.title3)
                                        .foregroundStyle(Color.accentColor)
                                }
                                .buttonStyle(.borderless)
                                .accessibilityLabel("Navigate in Apple Maps")
                            }
                        }
                        .padding(.vertical, 2)
                    }
                    .buttonStyle(.plain)
                    .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                        Button(role: .destructive) {
                            Task { _ = await deletePlace(place) }
                        } label: {
                            Label("Delete", systemImage: "trash")
                        }
                    }
                    .swipeActions(edge: .leading, allowsFullSwipe: true) {
                        if let placeDirectionsURL {
                            Button {
                                openURL(placeDirectionsURL)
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

    // MARK: - Helpers & Routing

    private func anchorIcon(_ source: MapAnchorLogic.AnchorSource) -> String {
        switch source {
        case .datedStay, .calendarLodging: return "bed.double.fill"
        case .home: return "house.fill"
        case .currentLocation: return "location.fill"
        case .firstStopOutOfTown, .firstStopNoHome: return "flag.fill"
        }
    }

    private func placeKindColor(_ kind: String) -> Color {
        switch kind.lowercased() {
        case "home": return .indigo
        case "work": return .blue
        case "stay": return .purple
        default: return .orange
        }
    }

    private func stepDay(by delta: Int) {
        if let next = Calendar.current.date(byAdding: .day, value: delta, to: selectedDate) {
            selectedDate = Calendar.current.startOfDay(for: next)
        }
    }

    private func focusMap(lat: Double, lng: Double) {
        let region = MKCoordinateRegion(
            center: CLLocationCoordinate2D(latitude: lat, longitude: lng),
            span: MKCoordinateSpan(latitudeDelta: 0.03, longitudeDelta: 0.03)
        )
        withAnimation(.easeInOut(duration: 0.25)) {
            cameraPosition = .region(region)
        }
    }

    private func fitAllVisiblePins() {
        var coords: [MapAnchorLogic.Coordinate] = dayStops.map {
            MapAnchorLogic.Coordinate(lat: $0.location.lat, lng: $0.location.lng)
        }
        if let anchor = resolvedAnchor.coordinate {
            coords.append(anchor)
        }
        if coords.isEmpty {
            coords = placeOverlay.items.map { MapAnchorLogic.Coordinate(lat: $0.lat, lng: $0.lng) }
        }
        guard let first = coords.first else { return }
        var minLat = first.lat, maxLat = first.lat
        var minLng = first.lng, maxLng = first.lng
        for c in coords {
            minLat = min(minLat, c.lat); maxLat = max(maxLat, c.lat)
            minLng = min(minLng, c.lng); maxLng = max(maxLng, c.lng)
        }
        let center = CLLocationCoordinate2D(latitude: (minLat + maxLat) / 2, longitude: (minLng + maxLng) / 2)
        let span = MKCoordinateSpan(
            latitudeDelta: max(0.03, (maxLat - minLat) * 1.45),
            longitudeDelta: max(0.03, (maxLng - minLng) * 1.45)
        )
        cameraPosition = .region(MKCoordinateRegion(center: center, span: span))
    }

    private func computeRoutesAndFitCamera() async {
        fitAllVisiblePins()
        guard !dayStops.isEmpty else {
            legs = []
            return
        }

        var pairs: [(id: String, fromLabel: String, from: MapAnchorLogic.Coordinate, toLabel: String, to: MapAnchorLogic.Coordinate)] = []
        var prevCoord = resolvedAnchor.coordinate
        var prevLabel = resolvedAnchor.label

        for stop in dayStops {
            let dest = MapAnchorLogic.Coordinate(lat: stop.location.lat, lng: stop.location.lng)
            if let origin = prevCoord {
                pairs.append((
                    id: "leg->\(stop.id)",
                    fromLabel: prevLabel,
                    from: origin,
                    toLabel: stop.location.title,
                    to: dest
                ))
            }
            prevCoord = dest
            prevLabel = stop.location.title
        }

        var computed: [ComputedLeg] = []
        for pair in pairs {
            if isOnline {
                let req = MKDirections.Request()
                req.source = MKMapItem(
                    location: CLLocation(latitude: pair.from.lat, longitude: pair.from.lng),
                    address: nil
                )
                req.destination = MKMapItem(
                    location: CLLocation(latitude: pair.to.lat, longitude: pair.to.lng),
                    address: nil
                )
                req.transportType = transport.mkType
                req.departureDate = Date()

                if let response = try? await MKDirections(request: req).calculate(),
                   let route = response.routes.first {
                    let count = route.polyline.pointCount
                    var raw = [CLLocationCoordinate2D](repeating: kCLLocationCoordinate2DInvalid, count: count)
                    route.polyline.getCoordinates(&raw, range: NSRange(location: 0, length: count))
                    let mapped = raw.map { MapAnchorLogic.Coordinate(lat: $0.latitude, lng: $0.longitude) }
                    computed.append(
                        ComputedLeg(
                            id: pair.id,
                            fromLabel: pair.fromLabel,
                            toLabel: pair.toLabel,
                            minutes: max(1, Int(round(route.expectedTravelTime / 60.0))),
                            miles: route.distance / 1609.344,
                            isEstimate: false,
                            coords: mapped
                        )
                    )
                    continue
                }
            }

            let miles = MapAnchorLogic.haversineMiles(pair.from, pair.to)
            let speedMph: Double = switch transport {
            case .driving: 28.0
            case .walking: 3.1
            case .transit: 16.0
            }
            let mins = max(1, Int(round((miles / speedMph) * 60.0)))
            computed.append(
                ComputedLeg(
                    id: pair.id,
                    fromLabel: pair.fromLabel,
                    toLabel: pair.toLabel,
                    minutes: mins,
                    miles: miles,
                    isEstimate: true,
                    coords: [pair.from, pair.to]
                )
            )
        }
        legs = computed
    }

    // MARK: - Data & Offline-First Mutations

    private func refreshAll() async {
        _ = connection.queryStore.entry(eventsRequest)
        _ = connection.queryStore.entry(Self.placesRequest)
        _ = connection.queryStore.entry(Self.sourcesRequest)

        guard connection.apiClient != nil else { return }
        if connection.offlineQueue.pendingCount > 0 {
            _ = await connection.syncOfflineQueueNow()
        }
        async let _ = connection.queryStore.refetch(eventsRequest)
        async let _ = connection.queryStore.refetch(Self.placesRequest)
        async let _ = connection.queryStore.refetch(Self.sourcesRequest)
    }

    private func syncPendingNow() async {
        let flushed = await connection.syncOfflineQueueNow()
        if flushed > 0 {
            hapticTick += 1
            statusBanner = "Synced \(flushed) offline change\(flushed == 1 ? "" : "s") to your Mac."
            await refreshAll()
        } else if let err = connection.offlineQueue.lastFlushError {
            errorMessage = err
        }
    }

    private func upsertPlace(_ body: UpsertSavedPlaceBody) async -> Bool {
        errorMessage = nil
        let isLocalTarget = body.id.map { OfflineActionQueue.isLocalId($0) } ?? false
        if !isLocalTarget, let client = connection.apiClient {
            do {
                _ = try await client.send(CalendarAPI.upsertPlace(body))
                hapticTick += 1
                statusBanner = "Saved \"\(body.label)\"."
                await refreshAll()
                return true
            } catch {
                if !OfflineActionQueue.shouldQueueOffline(for: error) {
                    errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                    return false
                }
            }
        }
        connection.offlineQueue.enqueueUpsertSavedPlace(body)
        hapticTick += 1
        statusBanner = "Saved place offline — will sync when your Mac connects."
        return true
    }

    private func deletePlace(_ place: SavedPlace) async -> Bool {
        errorMessage = nil
        if !OfflineActionQueue.isLocalId(place.id), let client = connection.apiClient {
            do {
                _ = try await client.send(CalendarAPI.deletePlace(id: place.id))
                hapticTick += 1
                statusBanner = "Deleted \"\(place.label)\"."
                await refreshAll()
                return true
            } catch {
                if !OfflineActionQueue.shouldQueueOffline(for: error) {
                    errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                    return false
                }
            }
        }
        let queued = connection.offlineQueue.enqueueDeleteSavedPlace(placeId: place.id, label: place.label)
        hapticTick += 1
        statusBanner = queued == nil ? "Removed unsynced place." : "Deletion queued offline."
        return true
    }

    private func updateEvent(id: String, title: String?, body: UpdateCalendarEventBody) async -> Bool {
        errorMessage = nil
        if !OfflineActionQueue.isLocalId(id), let client = connection.apiClient {
            do {
                _ = try await client.send(CalendarAPI.updateEvent(id: id, body: body))
                hapticTick += 1
                statusBanner = "Event updated."
                await refreshAll()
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
        statusBanner = "Event update queued offline."
        return true
    }

    private func deleteEvent(_ event: CalendarEvent) async -> Bool {
        errorMessage = nil
        if !OfflineActionQueue.isLocalId(event.id), let client = connection.apiClient {
            do {
                _ = try await client.send(CalendarAPI.deleteEvent(id: event.id))
                hapticTick += 1
                statusBanner = "Deleted \"\(event.title)\"."
                await refreshAll()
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
        statusBanner = queued == nil ? "Removed unsynced event." : "Deletion queued offline."
        return true
    }
}

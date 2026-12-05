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
    @State private var transportMode: MapPlacesNav.TransportMode = .driving
    @State private var showAssistant = true
    @State private var assistantScope: AssistantScope = .allPlaces
    @State private var selectedStopId: String? = nil

    // Search & exploration pins
    @State private var searchText = ""
    @State private var placeCompleter = MapPlaceCompleter()
    @State private var explorationPins: [ResolvedMapPlace] = []
    @State private var selectedPlace: ResolvedMapPlace? = nil
    @State private var selectedSavedPlace: SavedPlace? = nil
    @State private var cameraPosition: MapCameraPosition = .automatic

    // Ad-hoc A -> B route recommendations
    @State private var showDirectionsPanel = false
    @State private var routeFromText = ""
    @State private var routeToText = ""
    @State private var routeOrigin: ResolvedMapPlace? = nil
    @State private var routeDestination: ResolvedMapPlace? = nil
    @State private var routeRecommendations: [RouteRecommendation] = []
    @State private var selectedRecommendationId: String? = nil
    @State private var calculatingDirections = false
    @State private var directionsError: String? = nil

    // Anchor & sheets
    @State private var setPlaceSheetOpen = false
    @State private var setPlaceKind = "home"
    @State private var newEventForPlace: ResolvedMapPlace? = nil

    // Location Assistant quick Q&A state
    @State private var assistantInput = ""
    @State private var assistantMessages: [AssistantMessage] = []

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

    private var dateLabel: String {
        let df = DateFormatter()
        df.locale = Locale(identifier: "en_US_POSIX")
        if Calendar.current.isDateInToday(selectedDate) {
            df.dateFormat = "MMM d"
            return "Today \u{00B7} \(df.string(from: selectedDate))"
        }
        df.dateFormat = "EEE, MMM d"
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

    private var navStops: [MapPlacesNav.StopSummary] {
        physicalEvents.enumerated().map { idx, ev in
            let leg = idx < routeLegs.count ? routeLegs[idx] : nil
            return MapPlacesNav.StopSummary(
                id: ev.id,
                index: idx + 1,
                title: ev.title,
                location: ev.locationTitle.isEmpty ? ev.location : ev.locationTitle,
                legDuration: leg?.formattedDuration,
                legDistance: leg?.formattedDistance,
                isTightTransfer: leg?.isTightTransfer ?? false
            )
        }
    }

    private var currentChrome: NativeChrome {
        let subtitle: String = {
            if totalDriveMinutes > 0 {
                return "\(dateLabel) \u{00B7} \(totalDriveMinutes)m (\(String(format: "%.1f mi", totalDriveMiles)))"
            }
            return dateLabel
        }()
        return NativeChrome(
            title: "Map & Places",
            subtitle: subtitle,
            toolbarItems: [
                ShellToolbarItem(id: "maps.calendar", label: "Calendar", icon: "calendar", kind: .button, accent: false, showsLabel: true),
                ShellToolbarItem(id: "maps.add_saved", label: "Add Favorite", icon: "star", kind: .button, accent: false, showsLabel: true),
                ShellToolbarItem(id: "maps.set_home", label: "Set Home", icon: "home", kind: .button, accent: false, showsLabel: true),
                ShellToolbarItem(id: "maps.assistant", label: "Assistant", icon: "sparkles", kind: .button, accent: showAssistant, showsLabel: true),
            ],
            navigator: MapPlacesNav.navModel(
                dayKey: dayKey,
                dateLabel: dateLabel,
                transport: transportMode,
                anchor: resolvedAnchor,
                stops: navStops,
                totalDriveMinutes: totalDriveMinutes,
                totalDriveMiles: totalDriveMiles,
                savedPlaces: savedPlaces,
                explorationCount: explorationPins.count,
                showCalendarLayer: showCalendarLayer,
                showRoutesLayer: showRoutesLayer,
                showSavedLayer: showSavedLayer,
                showExplorationLayer: showExplorationLayer,
                selectedStopId: selectedStopId
            )
        )
    }

    var body: some View {
        HStack(spacing: 0) {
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
        .onChange(of: currentChrome, initial: true) { _, next in
            context.chrome = next
        }
        .onAppear {
            context.onCommand = { command in handleCommand(command) }
        }
        .onDisappear {
            context.onCommand = nil
        }
        .task(id: dayKey) {
            await reloadData()
        }
        .onChange(of: transportMode) { _, _ in
            Task {
                await recomputeRoutes()
                if let origin = routeOrigin, let dest = routeDestination {
                    await fetchAdHocRecommendations(origin: origin, destination: dest)
                }
            }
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

    // MARK: - Left Main Nav & Toolbar Command Handling

    private func handleCommand(_ command: NativeCommand) {
        if case .toolbarAction(let itemId, _) = command {
            switch itemId {
            case "maps.calendar":
                context.navigate("/calendar")
            case "maps.add_saved":
                setPlaceKind = "saved"
                setPlaceSheetOpen = true
            case "maps.set_home":
                setPlaceKind = "home"
                setPlaceSheetOpen = true
            case "maps.assistant":
                showAssistant.toggle()
            default:
                break
            }
            return
        }
        guard let action = MapPlacesNav.action(for: command) else { return }
        switch action {
        case .setHome:
            setPlaceKind = "home"
            setPlaceSheetOpen = true
        case .addStay:
            setPlaceKind = "stay"
            setPlaceSheetOpen = true
        case .addSavedPlace:
            setPlaceKind = "saved"
            setPlaceSheetOpen = true
        case .openAppleMaps:
            openCurrentRouteInAppleMaps()
        case .shiftDay(let delta):
            selectedDate = Calendar.current.date(byAdding: .day, value: delta, to: selectedDate) ?? selectedDate
        case .jumpToday:
            selectedDate = Calendar.current.startOfDay(for: Date())
        case .setTransport(let mode):
            transportMode = mode
        case .toggleLayer(let layer):
            switch layer {
            case .calendar: showCalendarLayer.toggle()
            case .routes: showRoutesLayer.toggle()
            case .saved: showSavedLayer.toggle()
            case .exploration: showExplorationLayer.toggle()
            }
        case .focusStop(let stopId):
            selectedStopId = stopId
            if let ev = physicalEvents.first(where: { $0.id == stopId }),
               let lat = ev.locationLat, let lng = ev.locationLng {
                focusCamera(lat: lat, lng: lng)
            }
        case .focusSavedPlace(let placeId):
            if let place = savedPlaces.first(where: { $0.id == placeId }) {
                selectedPlace = nil
                selectedSavedPlace = place
                focusCamera(lat: place.lat, lng: place.lng)
            }
        }
    }

    private func focusCamera(lat: Double, lng: Double) {
        cameraPosition = .region(MKCoordinateRegion(
            center: CLLocationCoordinate2D(latitude: lat, longitude: lng),
            span: MKCoordinateSpan(latitudeDelta: 0.04, longitudeDelta: 0.04)
        ))
    }

    private func openCurrentRouteInAppleMaps() {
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

    // MARK: - Center Interactive MapKit Canvas

    private var centerMapCanvas: some View {
        ZStack(alignment: .topLeading) {
            Map(position: $cameraPosition) {
                if showSavedLayer {
                    ForEach(savedPlaces) { place in
                        Annotation(place.label, coordinate: CLLocationCoordinate2D(latitude: place.lat, longitude: place.lng)) {
                            Button {
                                selectedPlace = nil
                                selectedSavedPlace = place
                            } label: {
                                Circle()
                                    .fill(place.kind == "home" ? Color.green : (place.kind == "stay" ? Color.orange : Color.indigo))
                                    .frame(width: 24, height: 24)
                                    .overlay(
                                        Image(systemName: place.kind == "home" ? "house.fill" : (place.kind == "stay" ? "bed.double.fill" : "star.fill"))
                                            .font(.system(size: 10))
                                            .foregroundStyle(.white)
                                    )
                                    .overlay(Circle().stroke(Color.white, lineWidth: 1.5))
                            }
                            .buttonStyle(.plain)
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

                // Ad-hoc A -> B route recommendations (alternates dimmed, selected highlighted)
                ForEach(routeRecommendations) { rec in
                    let isSelected = rec.id == (selectedRecommendationId ?? routeRecommendations.first?.id)
                    let coords = rec.polylineCoords.map { CLLocationCoordinate2D(latitude: $0.lat, longitude: $0.lng) }
                    if coords.count >= 2 {
                        MapPolyline(coordinates: coords)
                            .stroke(
                                isSelected ? theme.palette.accent : Color.gray.opacity(0.55),
                                lineWidth: isSelected ? 5 : 3
                            )
                    }
                }

                if let origin = routeOrigin {
                    Annotation(origin.title, coordinate: origin.coordinate) {
                        Circle()
                            .fill(Color.green)
                            .frame(width: 24, height: 24)
                            .overlay(Text("A").font(.system(size: 11, weight: .bold)).foregroundStyle(.white))
                            .overlay(Circle().stroke(Color.white, lineWidth: 1.5))
                    }
                }

                if let dest = routeDestination {
                    Annotation(dest.title, coordinate: dest.coordinate) {
                        Circle()
                            .fill(Color.red)
                            .frame(width: 24, height: 24)
                            .overlay(Text("B").font(.system(size: 11, weight: .bold)).foregroundStyle(.white))
                            .overlay(Circle().stroke(Color.white, lineWidth: 1.5))
                    }
                }

                if showExplorationLayer {
                    ForEach(Array(explorationPins.enumerated()), id: \.element.id) { idx, place in
                        let letter = String(UnicodeScalar(65 + (idx % 26)) ?? "A")
                        Annotation(place.title, coordinate: place.coordinate) {
                            Button {
                                selectedSavedPlace = nil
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

            // Floating Search + Directions + Transport Bar
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    HStack(spacing: 6) {
                        Image(systemName: "magnifyingglass")
                            .foregroundStyle(theme.palette.accent)
                        TextField("Search places, addresses, or \"A to B\"…", text: $searchText)
                            .textFieldStyle(.plain)
                            .onSubmit {
                                Task { await runMapSearch(searchText) }
                            }
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .frame(width: 310)
                    .background(theme.palette.surface.opacity(0.95), in: RoundedRectangle(cornerRadius: 9))
                    .overlay(RoundedRectangle(cornerRadius: 9).stroke(theme.palette.border))

                    Button {
                        withAnimation(.easeInOut(duration: 0.15)) {
                            showDirectionsPanel.toggle()
                        }
                        if showDirectionsPanel && routeFromText.isEmpty && resolvedAnchor.coordinate != nil {
                            routeFromText = resolvedAnchor.label
                        }
                    } label: {
                        Label("Directions", systemImage: "arrow.triangle.turn.up.right.diamond")
                    }
                    .buttonStyle(.vesper(showDirectionsPanel ? .primary : .outline))

                    Picker("", selection: $transportMode) {
                        ForEach(MapPlacesNav.TransportMode.allCases, id: \.self) { mode in
                            Text(mode.rawValue).tag(mode)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: 196)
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
                    Button("+ Favorite") {
                        setPlaceKind = "saved"
                        setPlaceSheetOpen = true
                    }
                    .buttonStyle(.vesper())
                }

                if showDirectionsPanel {
                    directionsPanelCard
                }
            }
            .padding(14)

            // Selected Exploration Place Popover
            if let place = selectedPlace {
                let alreadySaved = isPlaceAlreadySaved(place)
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
                    HStack(spacing: 6) {
                        Button("Directions") {
                            Task { await startDirectionsTo(place) }
                        }
                        .buttonStyle(.vesper(.primary))
                        Button("+ Calendar") {
                            newEventForPlace = place
                        }
                        .buttonStyle(.vesper())
                        Button(alreadySaved ? "Saved \u{2713}" : "Save Place") {
                            Task { await saveExplorationPlace(place) }
                        }
                        .buttonStyle(.vesper())
                        .disabled(alreadySaved)
                        Button("Maps \u{2197}") {
                            VesperMapKit.openInAppleMaps(title: place.title, lat: place.lat, lng: place.lng)
                        }
                        .buttonStyle(.vesper())
                    }
                }
                .padding(12)
                .frame(width: 390)
                .background(theme.palette.surface.opacity(0.96), in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.teal.opacity(0.5)))
                .padding(16)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
            } else if let saved = selectedSavedPlace {
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Label(saved.label, systemImage: saved.kind == "home" ? "house.fill" : (saved.kind == "stay" ? "bed.double.fill" : "star.fill"))
                            .font(.system(size: 13.5, weight: .semibold))
                            .foregroundStyle(theme.palette.text)
                        Spacer()
                        Button { selectedSavedPlace = nil } label: {
                            Image(systemName: "xmark")
                                .font(.system(size: 11))
                                .foregroundStyle(theme.palette.secondaryText)
                        }
                        .buttonStyle(.plain)
                    }
                    if !saved.address.isEmpty {
                        Text(saved.address)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                    HStack(spacing: 6) {
                        Button("Directions") {
                            let target = ResolvedMapPlace(
                                id: saved.id,
                                title: saved.label,
                                address: saved.address,
                                lat: saved.lat,
                                lng: saved.lng
                            )
                            Task { await startDirectionsTo(target) }
                        }
                        .buttonStyle(.vesper(.primary))
                        Button("+ Calendar") {
                            newEventForPlace = ResolvedMapPlace(
                                id: saved.id,
                                title: saved.label,
                                address: saved.address,
                                lat: saved.lat,
                                lng: saved.lng
                            )
                        }
                        .buttonStyle(.vesper())
                        Button("Maps \u{2197}") {
                            VesperMapKit.openInAppleMaps(title: saved.label, lat: saved.lat, lng: saved.lng)
                        }
                        .buttonStyle(.vesper())
                        Button("Remove") {
                            Task { await deleteSavedPlace(saved) }
                        }
                        .buttonStyle(.vesper(.danger))
                    }
                }
                .padding(12)
                .frame(width: 390)
                .background(theme.palette.surface.opacity(0.96), in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.indigo.opacity(0.5)))
                .padding(16)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
            }
        }
    }

    private var directionsPanelCard: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                VStack(spacing: 6) {
                    HStack(spacing: 6) {
                        Circle().fill(Color.green).frame(width: 8, height: 8)
                        TextField("From (e.g. Home, address, or place)…", text: $routeFromText)
                            .textFieldStyle(.roundedBorder)
                            .onSubmit { Task { await computeAdHocRouteFromInputs() } }
                    }
                    HStack(spacing: 6) {
                        Circle().fill(Color.red).frame(width: 8, height: 8)
                        TextField("To (destination address or place)…", text: $routeToText)
                            .textFieldStyle(.roundedBorder)
                            .onSubmit { Task { await computeAdHocRouteFromInputs() } }
                    }
                }
                Button {
                    swap(&routeFromText, &routeToText)
                    swap(&routeOrigin, &routeDestination)
                    if let o = routeOrigin, let d = routeDestination {
                        Task { await fetchAdHocRecommendations(origin: o, destination: d) }
                    }
                } label: {
                    Image(systemName: "arrow.up.arrow.down")
                }
                .buttonStyle(.vesper())
                .help("Swap start and destination")
            }

            HStack(spacing: 6) {
                Button(calculatingDirections ? "Routing\u{2026}" : "Get Routes") {
                    Task { await computeAdHocRouteFromInputs() }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(calculatingDirections || routeToText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)

                if resolvedAnchor.coordinate != nil && routeFromText.caseInsensitiveCompare(resolvedAnchor.label) != .orderedSame {
                    Button("Use \(resolvedAnchor.label)") {
                        routeFromText = resolvedAnchor.label
                    }
                    .buttonStyle(.vesper())
                }

                Spacer()

                if !routeRecommendations.isEmpty {
                    Button("Apple Maps \u{2197}") {
                        if let o = routeOrigin, let d = routeDestination {
                            VesperMapKit.openRouteInAppleMaps(stops: [
                                (o.title, o.lat, o.lng),
                                (d.title, d.lat, d.lng),
                            ])
                        }
                    }
                    .buttonStyle(.vesper())
                }

                Button("Clear") {
                    clearAdHocRoute()
                }
                .buttonStyle(.vesper())
            }

            if let directionsError {
                Text(directionsError)
                    .vesperText(.small, theme)
                    .foregroundStyle(.red)
            }

            if !routeRecommendations.isEmpty {
                Divider().overlay(theme.palette.border)
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(routeRecommendations) { rec in
                        let isSelected = rec.id == (selectedRecommendationId ?? routeRecommendations.first?.id)
                        Button {
                            selectedRecommendationId = rec.id
                        } label: {
                            HStack(spacing: 8) {
                                VStack(alignment: .leading, spacing: 2) {
                                    HStack(spacing: 6) {
                                        Text(rec.formattedDuration)
                                            .font(.system(size: 12.5, weight: .semibold))
                                            .foregroundStyle(theme.palette.text)
                                        Text(rec.formattedDistance)
                                            .font(.system(size: 11, design: .monospaced))
                                            .foregroundStyle(theme.palette.secondaryText)
                                        if rec.isFastest {
                                            Text("Fastest")
                                                .font(.system(size: 10, weight: .semibold))
                                                .padding(.horizontal, 5)
                                                .padding(.vertical, 1)
                                                .background(Color.green.opacity(0.18), in: Capsule())
                                                .foregroundStyle(.green)
                                        }
                                        if rec.hasTolls {
                                            Text("Tolls")
                                                .font(.system(size: 10, weight: .semibold))
                                                .padding(.horizontal, 5)
                                                .padding(.vertical, 1)
                                                .background(Color.orange.opacity(0.18), in: Capsule())
                                                .foregroundStyle(.orange)
                                        }
                                    }
                                    Text("via \(rec.name)")
                                        .vesperText(.small, theme)
                                        .foregroundStyle(theme.palette.secondaryText)
                                        .lineLimit(1)
                                }
                                Spacer()
                                if isSelected {
                                    Image(systemName: "checkmark.circle.fill")
                                        .foregroundStyle(theme.palette.accent)
                                }
                            }
                            .padding(8)
                            .background(
                                isSelected ? theme.palette.selected : theme.palette.background.opacity(0.6),
                                in: RoundedRectangle(cornerRadius: 7)
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: 7)
                                    .stroke(isSelected ? theme.palette.accent : theme.palette.border)
                            )
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
        .padding(12)
        .frame(width: 400)
        .background(theme.palette.surface.opacity(0.96), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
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
                        Text("Ask for driving routes or places outside your calendar — e.g. \"drive from Home to Guardian Games\", \"Portland to Cannon Beach\", or \"coffee near Pearl District\".")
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
        // Also support typing "A to B" directly in the top search box.
        if let parsed = MapRouteQueryParser.parse(query) {
            await runParsedRouteQuery(parsed, logToAssistant: false)
            return
        }
        let results = await placeCompleter.search(query: query)
        explorationPins = results
        selectedSavedPlace = nil
        if let first = results.first {
            selectedPlace = first
            cameraPosition = .region(MKCoordinateRegion(
                center: first.coordinate,
                span: MKCoordinateSpan(latitudeDelta: 0.06, longitudeDelta: 0.06)
            ))
        }
    }

    private func isPlaceAlreadySaved(_ place: ResolvedMapPlace) -> Bool {
        savedPlaces.contains { existing in
            let dist = MapAnchorLogic.haversineMiles(
                .init(lat: existing.lat, lng: existing.lng),
                .init(lat: place.lat, lng: place.lng)
            )
            return dist < 0.05 || existing.label.caseInsensitiveCompare(place.title) == .orderedSame
        }
    }

    private func saveExplorationPlace(_ place: ResolvedMapPlace) async {
        guard let client = context.store.client else {
            context.showToast(ToastItemModel(
                id: "maps.save.noclient",
                title: "Couldn\u{2019}t save place",
                description: "Not connected to Vesper server.",
                tone: .error
            ))
            return
        }
        do {
            let saved = try await client.send(CalendarAPI.upsertPlace(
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
            context.showToast(ToastItemModel(
                id: "maps.save.ok.\(saved.id)",
                title: "Saved to Places",
                description: saved.label,
                tone: .success
            ))
        } catch {
            context.showToast(ToastItemModel(
                id: "maps.save.err",
                title: "Couldn\u{2019}t save place",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
    }

    private func deleteSavedPlace(_ place: SavedPlace) async {
        guard let client = context.store.client else { return }
        do {
            _ = try await client.send(CalendarAPI.deletePlace(id: place.id))
            if selectedSavedPlace?.id == place.id {
                selectedSavedPlace = nil
            }
            await reloadData()
            context.showToast(ToastItemModel(
                id: "maps.del.ok.\(place.id)",
                title: "Removed place",
                description: place.label,
                tone: .success
            ))
        } catch {
            context.showToast(ToastItemModel(
                id: "maps.del.err",
                title: "Couldn\u{2019}t remove place",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
    }

    private func clearAdHocRoute() {
        routeOrigin = nil
        routeDestination = nil
        routeRecommendations = []
        selectedRecommendationId = nil
        directionsError = nil
        routeToText = ""
    }

    private func startDirectionsTo(_ destination: ResolvedMapPlace) async {
        showDirectionsPanel = true
        routeDestination = destination
        routeToText = destination.title
        directionsError = nil

        if let anchorCoord = resolvedAnchor.coordinate {
            let origin = ResolvedMapPlace(
                id: "anchor-origin",
                title: resolvedAnchor.label,
                address: resolvedAnchor.subtitle,
                lat: anchorCoord.lat,
                lng: anchorCoord.lng
            )
            routeOrigin = origin
            routeFromText = origin.title
            await fetchAdHocRecommendations(origin: origin, destination: destination)
        } else if !routeFromText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            await computeAdHocRouteFromInputs()
        } else {
            directionsError = "Enter a starting point above (or set Home) and click Get Routes."
        }
    }

    private func resolveEndpoint(_ rawQuery: String?) async -> ResolvedMapPlace? {
        let trimmed = (rawQuery ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            if let anchorCoord = resolvedAnchor.coordinate {
                return ResolvedMapPlace(
                    id: "anchor-origin",
                    title: resolvedAnchor.label,
                    address: resolvedAnchor.subtitle,
                    lat: anchorCoord.lat,
                    lng: anchorCoord.lng
                )
            }
            return nil
        }

        let lower = trimmed.lowercased()
        if lower == "home" || lower == "my home",
           let home = savedPlaces.first(where: { $0.kind == "home" }) {
            return ResolvedMapPlace(id: home.id, title: home.label, address: home.address, lat: home.lat, lng: home.lng)
        }
        if lower == "work" || lower == "my work",
           let work = savedPlaces.first(where: { $0.kind == "work" }) {
            return ResolvedMapPlace(id: work.id, title: work.label, address: work.address, lat: work.lat, lng: work.lng)
        }
        if let savedMatch = savedPlaces.first(where: { $0.label.caseInsensitiveCompare(trimmed) == .orderedSame }) {
            return ResolvedMapPlace(id: savedMatch.id, title: savedMatch.label, address: savedMatch.address, lat: savedMatch.lat, lng: savedMatch.lng)
        }
        if let anchorCoord = resolvedAnchor.coordinate,
           resolvedAnchor.label.caseInsensitiveCompare(trimmed) == .orderedSame {
            return ResolvedMapPlace(id: "anchor-origin", title: resolvedAnchor.label, address: resolvedAnchor.subtitle, lat: anchorCoord.lat, lng: anchorCoord.lng)
        }
        return await placeCompleter.search(query: trimmed).first
    }

    private func computeAdHocRouteFromInputs() async {
        let destQuery = routeToText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !destQuery.isEmpty else {
            directionsError = "Enter a destination address or place."
            return
        }
        calculatingDirections = true
        directionsError = nil
        defer { calculatingDirections = false }

        let fromQuery = routeFromText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let origin = await resolveEndpoint(fromQuery.isEmpty ? nil : fromQuery) else {
            directionsError = fromQuery.isEmpty
                ? "Set a Home address or enter a starting point in From."
                : "Couldn\u{2019}t find starting point \"\(fromQuery)\"."
            return
        }
        guard let destination = await resolveEndpoint(destQuery) else {
            directionsError = "Couldn\u{2019}t find destination \"\(destQuery)\"."
            return
        }

        routeOrigin = origin
        routeDestination = destination
        routeFromText = origin.title
        routeToText = destination.title
        await fetchAdHocRecommendations(origin: origin, destination: destination)
    }

    private func fetchAdHocRecommendations(origin: ResolvedMapPlace, destination: ResolvedMapPlace) async {
        calculatingDirections = true
        directionsError = nil
        defer { calculatingDirections = false }

        let recs = await VesperMapKit.calculateRouteRecommendations(
            from: origin.anchorCoordinate,
            to: destination.anchorCoordinate,
            transport: transportMode.mkType
        )
        routeRecommendations = recs
        selectedRecommendationId = recs.first?.id

        var fitCoords: [MapAnchorLogic.Coordinate] = [origin.anchorCoordinate, destination.anchorCoordinate]
        if let firstPoly = recs.first?.polylineCoords {
            fitCoords.append(contentsOf: firstPoly)
        }
        if let region = VesperMapKit.regionFitting(fitCoords) {
            cameraPosition = .region(region)
        }
    }

    private func runParsedRouteQuery(_ parsed: MapRouteQueryParser.ParsedRouteQuery, logToAssistant: Bool) async {
        if let hint = parsed.transportHint {
            transportMode = hint
        }
        showDirectionsPanel = true
        calculatingDirections = true
        directionsError = nil
        defer { calculatingDirections = false }

        guard let origin = await resolveEndpoint(parsed.originQuery) else {
            let msg = parsed.originQuery == nil
                ? "Set a Home address or specify a starting point (e.g. \"drive from Portland to \(parsed.destinationQuery)\")."
                : "Couldn\u{2019}t find starting point \"\(parsed.originQuery ?? "")\"."
            directionsError = msg
            if logToAssistant {
                assistantMessages.append(AssistantMessage(isUser: false, text: msg))
            }
            return
        }
        guard let destination = await resolveEndpoint(parsed.destinationQuery) else {
            let msg = "Couldn\u{2019}t find destination \"\(parsed.destinationQuery)\"."
            directionsError = msg
            if logToAssistant {
                assistantMessages.append(AssistantMessage(isUser: false, text: msg))
            }
            return
        }

        routeOrigin = origin
        routeDestination = destination
        routeFromText = origin.title
        routeToText = destination.title
        await fetchAdHocRecommendations(origin: origin, destination: destination)

        if logToAssistant {
            let lines = routeRecommendations.enumerated().map { idx, rec -> String in
                var tags: [String] = []
                if rec.isFastest { tags.append("Fastest") }
                if rec.hasTolls { tags.append("Tolls") }
                let tagSuffix = tags.isEmpty ? "" : " [\(tags.joined(separator: ", "))]"
                return "\(idx + 1). \(rec.formattedDuration) (\(rec.formattedDistance)) via \(rec.name)\(tagSuffix)"
            }.joined(separator: "\n")
            assistantMessages.append(AssistantMessage(
                isUser: false,
                text: "\(transportMode.rawValue) routes from \(origin.title) to \(destination.title):\n\(lines)"
            ))
        }
    }

    private func submitAssistantQuery() async {
        let q = assistantInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { return }
        assistantInput = ""
        assistantMessages.append(AssistantMessage(isUser: true, text: q))

        if let parsed = MapRouteQueryParser.parse(q) {
            await runParsedRouteQuery(parsed, logToAssistant: true)
            return
        }

        let results = await placeCompleter.search(query: q)
        if results.isEmpty {
            assistantMessages.append(AssistantMessage(
                isUser: false,
                text: "No direct MapKit matches for \"\(q)\". Try a place name, \"drive from A to B\", or open a full chat with Judy for multi-stop trip planning."
            ))
        } else {
            explorationPins = results
            selectedSavedPlace = nil
            selectedPlace = results.first
            if let first = results.first {
                focusCamera(lat: first.lat, lng: first.lng)
            }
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

private extension MapPlacesNav.TransportMode {
    var mkType: MKDirectionsTransportType {
        switch self {
        case .driving: return .automobile
        case .walking: return .walking
        case .transit: return .transit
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
    @State private var activeFrom = Date()
    @State private var activeTo = Date().addingTimeInterval(3 * 86_400)
    @State private var saving = false
    @State private var saveError: String? = nil
    @State private var ignoreNextQueryChange = false

    private var sheetTitle: String {
        switch kind {
        case "home": return "Set Home Address"
        case "stay": return "Add Hotel / Trip Stay"
        case "work": return "Set Work Address"
        default: return "Save Favorite Place"
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(sheetTitle)
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
            }

            Picker("", selection: $kind) {
                Text("Home").tag("home")
                Text("Hotel / Stay").tag("stay")
                Text("Work").tag("work")
                Text("Favorite").tag("saved")
            }
            .labelsHidden()
            .pickerStyle(.segmented)
            .frame(maxWidth: .infinity)

            VStack(alignment: .leading, spacing: 4) {
                Text("Label")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("e.g. Home, Hotel Monaco Seattle", text: $label)
                    .textFieldStyle(.roundedBorder)
                    .frame(maxWidth: .infinity)
            }

            VStack(alignment: .leading, spacing: 4) {
                Text("Address")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("Search address or hotel\u{2026}", text: $query)
                    .textFieldStyle(.roundedBorder)
                    .frame(maxWidth: .infinity)
                    .onChange(of: query) { _, next in
                        if ignoreNextQueryChange {
                            ignoreNextQueryChange = false
                            return
                        }
                        resolved = nil
                        saveError = nil
                        completer.query = next
                    }
                    .onSubmit {
                        Task {
                            await resolveTypedAddress()
                        }
                    }
            }

            if let saveError {
                Text(saveError)
                    .vesperText(.small, theme)
                    .foregroundStyle(.red)
            }

            if let resolved {
                HStack(spacing: 6) {
                    Image(systemName: "checkmark.circle.fill")
                        .foregroundStyle(.green)
                        .font(.system(size: 12))
                    Text(resolved.address.isEmpty ? resolved.title : resolved.address)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .lineLimit(1)
                }
            }

            if !completer.suggestions.isEmpty {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(Array(completer.suggestions.prefix(4).enumerated()), id: \.offset) { _, item in
                        Button {
                            Task {
                                if let r = await completer.resolve(item) {
                                    resolved = r
                                    saveError = nil
                                    ignoreNextQueryChange = true
                                    query = r.address.isEmpty ? r.title : r.address
                                    if label.isEmpty { label = kind == "home" ? "Home" : r.title }
                                    completer.suggestions = []
                                }
                            }
                        } label: {
                            VStack(alignment: .leading, spacing: 1) {
                                Text(item.title)
                                    .font(.system(size: 12, weight: .semibold))
                                    .foregroundStyle(theme.palette.text)
                                Text(item.subtitle)
                                    .font(.system(size: 10.5))
                                    .foregroundStyle(theme.palette.secondaryText)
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
                Button(saving ? "Saving\u{2026}" : "Save Place") {
                    Task { await save() }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving || (resolved == nil && query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty))
            }
        }
        .padding(20)
        .frame(width: 480, alignment: .topLeading)
        .background(theme.palette.background)
        .onAppear {
            kind = defaultKind
            if kind == "home" { label = "Home" }
        }
    }

    @discardableResult
    private func resolveTypedAddress() async -> ResolvedMapPlace? {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        let matches = await completer.search(query: trimmed)
        if let first = matches.first {
            resolved = first
            saveError = nil
            ignoreNextQueryChange = true
            query = first.address.isEmpty ? first.title : first.address
            if label.isEmpty { label = kind == "home" ? "Home" : first.title }
            completer.suggestions = []
            return first
        }
        saveError = "Couldn\u{2019}t find that address in Apple Maps \u{2014} try adding a city or picking a suggestion."
        return nil
    }

    private func save() async {
        guard let client = context.store.client else {
            saveError = "Not connected to Vesper server."
            return
        }
        saving = true
        saveError = nil
        defer { saving = false }

        let target: ResolvedMapPlace
        if let existing = resolved {
            target = existing
        } else if let geocoded = await resolveTypedAddress() {
            target = geocoded
        } else {
            return
        }

        let df = DateFormatter()
        df.locale = Locale(identifier: "en_US_POSIX")
        df.dateFormat = "yyyy-MM-dd"
        let trimmedLabel = label.trimmingCharacters(in: .whitespacesAndNewlines)
        let body = UpsertSavedPlaceBody(
            label: trimmedLabel.isEmpty ? target.title : trimmedLabel,
            kind: kind,
            locationTitle: target.title,
            address: target.address,
            lat: target.lat,
            lng: target.lng,
            activeFrom: kind == "stay" ? df.string(from: activeFrom) : nil,
            activeTo: kind == "stay" ? df.string(from: activeTo) : nil
        )
        do {
            let saved = try await client.send(CalendarAPI.upsertPlace(body))
            onSaved(saved)
            context.showToast(ToastItemModel(
                id: "maps.place.saved.\(saved.id)",
                title: "Saved \(saved.label)",
                description: saved.address.isEmpty ? nil : saved.address,
                tone: .success
            ))
            dismiss()
        } catch {
            saveError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

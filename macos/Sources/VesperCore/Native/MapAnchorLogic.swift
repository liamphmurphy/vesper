import Foundation

/// Pure Swift routing-anchor resolution (4-tier cascade), virtual location filtering,
/// and flexible-stop route optimization for Calendar and Map & Places.
public enum MapAnchorLogic: Sendable {
    /// Out-of-town threshold in miles. When all of a day's physical events are farther
    /// than this from Home and no hotel/stay anchor is set, we suppress the Home leg.
    public static let outOfTownMiles: Double = 50.0

    public struct Coordinate: Sendable, Equatable, Hashable {
        public var lat: Double
        public var lng: Double

        public init(lat: Double, lng: Double) {
            self.lat = lat
            self.lng = lng
        }
    }

    public enum AnchorSource: String, Sendable, Equatable, Hashable {
        case datedStay
        case calendarLodging
        case currentLocation
        case home
        case firstStopOutOfTown
        case firstStopNoHome
    }

    public struct ResolvedAnchor: Sendable, Equatable, Hashable {
        public var source: AnchorSource
        public var label: String
        public var subtitle: String
        public var coordinate: Coordinate?

        public init(source: AnchorSource, label: String, subtitle: String, coordinate: Coordinate?) {
            self.source = source
            self.label = label
            self.subtitle = subtitle
            self.coordinate = coordinate
        }
    }

    /// Great-circle distance in miles between two WGS84 coordinates.
    public static func haversineMiles(_ a: Coordinate, _ b: Coordinate) -> Double {
        let r = 3958.7613 // Earth radius in miles
        let dLat = (b.lat - a.lat) * .pi / 180.0
        let dLng = (b.lng - a.lng) * .pi / 180.0
        let lat1 = a.lat * .pi / 180.0
        let lat2 = b.lat * .pi / 180.0
        let h = sin(dLat / 2) * sin(dLat / 2)
            + cos(lat1) * cos(lat2) * sin(dLng / 2) * sin(dLng / 2)
        return 2 * r * asin(min(1.0, sqrt(max(0.0, h))))
    }

    /// Returns true if a location string looks like a virtual meeting link or non-geocodable room.
    public static func isVirtualLocation(_ location: String) -> Bool {
        let trimmed = location.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return false }
        let lower = trimmed.lowercased()
        let virtualTokens = [
            "zoom.us", "zoom", "meet.google.com", "google meet",
            "teams.microsoft.com", "microsoft teams", "webex", "facetime",
            "discord.gg", "huddle", "slack", "whereby.com", "http://", "https://",
        ]
        if virtualTokens.contains(where: { lower.contains($0) }) {
            return true
        }
        return false
    }

    /// Returns true if an all-day or multi-day event looks like a hotel/lodging stay.
    public static func isLodgingEvent(_ event: CalendarEvent) -> Bool {
        guard event.locationLat != nil, event.locationLng != nil else { return false }
        let haystack = "\(event.title) \(event.locationTitle) \(event.location)".lowercased()
        let keywords = [
            "hotel", "airbnb", "vrbo", "check-in", "check in", "stay at",
            "resort", "inn ", " inn", "suites", "motel", "marriott",
            "hilton", "hyatt", "kimpton", "westin", "sheraton", "fairmont",
            "four seasons", "ritz-carlton", "courtyard", "hampton",
        ]
        return keywords.contains(where: { haystack.contains($0) })
    }

    /// Resolves the starting routing anchor for a given day (YYYY-MM-DD) using the 4-tier cascade:
    /// 1. Dated `stay` in `savedPlaces` covering `dayKey`
    /// 2. Auto-detected geocoded lodging event on that day
    /// 3. 50-mile out-of-town guardrail + `currentLocation` fallback for `isToday`
    /// 4. Saved `home` address when within 50 miles of the day's physical events
    public static func resolveDayAnchor(
        dayKey: String,
        isToday: Bool,
        events: [CalendarEvent],
        savedPlaces: [SavedPlace],
        currentLocation: Coordinate? = nil
    ) -> ResolvedAnchor {
        // Tier 1: Dated stay covering dayKey
        if let stay = savedPlaces.first(where: { place in
            guard place.kind == "stay" else { return false }
            if let from = place.activeFrom, !from.isEmpty, dayKey < from { return false }
            if let to = place.activeTo, !to.isEmpty, dayKey > to { return false }
            return place.activeFrom != nil || place.activeTo != nil
        }) {
            let sub = stay.locationTitle.isEmpty ? stay.address : stay.locationTitle
            return ResolvedAnchor(
                source: .datedStay,
                label: stay.label,
                subtitle: sub.isEmpty ? "Trip stay" : sub,
                coordinate: Coordinate(lat: stay.lat, lng: stay.lng)
            )
        }

        // Tier 2: Auto-detected lodging event on calendar
        if let lodging = events.first(where: { ($0.allDay || isLodgingEvent($0)) && isLodgingEvent($0) }),
           let lat = lodging.locationLat, let lng = lodging.locationLng {
            let name = lodging.locationTitle.isEmpty ? lodging.title : lodging.locationTitle
            return ResolvedAnchor(
                source: .calendarLodging,
                label: name,
                subtitle: "From calendar stay",
                coordinate: Coordinate(lat: lat, lng: lng)
            )
        }

        let physicalCoords: [Coordinate] = events.compactMap { ev in
            guard let lat = ev.locationLat, let lng = ev.locationLng, !isVirtualLocation(ev.location) else {
                return nil
            }
            return Coordinate(lat: lat, lng: lng)
        }

        let home = savedPlaces.first(where: { $0.kind == "home" })

        // Check whether events are out of town (> 50 miles from Home)
        let isOutOfTown: Bool = {
            guard let home else { return false }
            let homeCoord = Coordinate(lat: home.lat, lng: home.lng)
            guard !physicalCoords.isEmpty else {
                if isToday, let cur = currentLocation {
                    return haversineMiles(homeCoord, cur) > outOfTownMiles
                }
                return false
            }
            let minDist = physicalCoords.map { haversineMiles(homeCoord, $0) }.min() ?? 0
            return minDist > outOfTownMiles
        }()

        // Tier 3: Out-of-town guardrail + Current Location for Today
        if isOutOfTown {
            if isToday, let cur = currentLocation {
                let nearEvents = physicalCoords.isEmpty ||
                    (physicalCoords.map { haversineMiles(cur, $0) }.min() ?? 0) <= outOfTownMiles
                if nearEvents {
                    return ResolvedAnchor(
                        source: .currentLocation,
                        label: "Current Location",
                        subtitle: "Away from Home",
                        coordinate: cur
                    )
                }
            }
            return ResolvedAnchor(
                source: .firstStopOutOfTown,
                label: "Start at Stop 1",
                subtitle: "Out of town · Set hotel or origin",
                coordinate: nil
            )
        }

        // Tier 4: Saved Home address (everyday default)
        if let home {
            let sub = home.locationTitle.isEmpty ? home.address : home.locationTitle
            return ResolvedAnchor(
                source: .home,
                label: home.label.isEmpty ? "Home" : home.label,
                subtitle: sub.isEmpty ? "Home anchor" : sub,
                coordinate: Coordinate(lat: home.lat, lng: home.lng)
            )
        }

        // No Home configured yet
        if isToday, let cur = currentLocation {
            return ResolvedAnchor(
                source: .currentLocation,
                label: "Current Location",
                subtitle: "Set Home address to customize",
                coordinate: cur
            )
        }
        return ResolvedAnchor(
            source: .firstStopNoHome,
            label: "Start at Stop 1",
            subtitle: "Set Home address for departure times",
            coordinate: nil
        )
    }

    /// Reorders flexible stops using greedy nearest-neighbor from `origin` (or first stop)
    /// to minimize total straight-line distance for errand runs.
    public static func optimizeStopOrder<T>(
        _ stops: [T],
        origin: Coordinate?,
        coordinate: (T) -> Coordinate
    ) -> [T] {
        guard stops.count > 2 else { return stops }
        var remaining = stops
        var ordered: [T] = []
        var cursor: Coordinate
        if let origin {
            cursor = origin
        } else {
            let first = remaining.removeFirst()
            ordered.append(first)
            cursor = coordinate(first)
        }
        while !remaining.isEmpty {
            var bestIdx = 0
            var bestDist = Double.greatestFiniteMagnitude
            for (idx, item) in remaining.enumerated() {
                let d = haversineMiles(cursor, coordinate(item))
                if d < bestDist {
                    bestDist = d
                    bestIdx = idx
                }
            }
            let next = remaining.remove(at: bestIdx)
            ordered.append(next)
            cursor = coordinate(next)
        }
        return ordered
    }
}

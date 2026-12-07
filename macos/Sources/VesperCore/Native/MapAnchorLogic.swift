import Foundation
import VesperClient

/// Pure routing-anchor resolution (4-tier cascade), virtual location filtering,
/// and flexible-stop route optimization for Calendar and Map & Places.
/// Backed by `vesper-client` (`domains/personal/comms/map_anchor.rs`).
public enum MapAnchorLogic: Sendable {
    /// Out-of-town threshold in miles. When all of a day's physical events are farther
    /// than this from Home and no hotel/stay anchor is set, we suppress the Home leg.
    public static let outOfTownMiles: Double = 50.0

    public typealias Coordinate = PeMapCoordinate
    public typealias AnchorSource = PeMapAnchorSource
    public typealias ResolvedAnchor = PeMapResolvedAnchor

    private static func rustEvent(_ ev: CalendarEvent) -> PeMapAnchorEventInput {
        PeMapAnchorEventInput(
            title: ev.title,
            location: ev.location,
            locationTitle: ev.locationTitle,
            locationLat: ev.locationLat.flatMap { $0.isFinite ? $0 : nil },
            locationLng: ev.locationLng.flatMap { $0.isFinite ? $0 : nil },
            allDay: ev.allDay
        )
    }

    private static func rustPlace(_ place: SavedPlace) -> PeMapAnchorSavedPlaceInput {
        PeMapAnchorSavedPlaceInput(
            label: place.label,
            kind: place.kind,
            locationTitle: place.locationTitle,
            address: place.address,
            lat: place.lat.isFinite ? place.lat : 0,
            lng: place.lng.isFinite ? place.lng : 0,
            activeFrom: place.activeFrom,
            activeTo: place.activeTo
        )
    }

    /// Great-circle distance in miles between two WGS84 coordinates.
    public static func haversineMiles(_ a: Coordinate, _ b: Coordinate) -> Double {
        peMapHaversineMiles(a: a, b: b)
    }

    /// Returns true if a location string looks like a virtual meeting link or non-geocodable room.
    public static func isVirtualLocation(_ location: String) -> Bool {
        peMapIsVirtualLocation(location: location)
    }

    /// Returns true if an all-day or multi-day event looks like a hotel/lodging stay.
    public static func isLodgingEvent(_ event: CalendarEvent) -> Bool {
        peMapIsLodgingEvent(event: rustEvent(event))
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
        peMapResolveDayAnchor(
            dayKey: dayKey,
            isToday: isToday,
            events: events.map(rustEvent),
            savedPlaces: savedPlaces.map(rustPlace),
            currentLocation: currentLocation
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
        let coords = stops.map(coordinate)
        let indices = peMapOptimizeStopOrder(coords: coords, origin: origin).map(Int.init)
        guard indices.count == stops.count else { return stops }
        return indices.compactMap { stops.indices.contains($0) ? stops[$0] : nil }
    }
}

public extension PeMapAnchorSource {
    var rawValue: String {
        switch self {
        case .datedStay: "datedStay"
        case .calendarLodging: "calendarLodging"
        case .currentLocation: "currentLocation"
        case .home: "home"
        case .firstStopOutOfTown: "firstStopOutOfTown"
        case .firstStopNoHome: "firstStopNoHome"
        }
    }

    init?(rawValue: String) {
        switch rawValue {
        case "datedStay": self = .datedStay
        case "calendarLodging": self = .calendarLodging
        case "currentLocation": self = .currentLocation
        case "home": self = .home
        case "firstStopOutOfTown": self = .firstStopOutOfTown
        case "firstStopNoHome": self = .firstStopNoHome
        default: return nil
        }
    }
}

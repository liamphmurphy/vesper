import Foundation
import VesperClient

/// Pure routing-anchor resolution (4-tier cascade), virtual location filtering,
/// and flexible-stop route optimization for Calendar and Map & Places.
/// Backed by `vesper-client` (`domains/personal/comms/map_anchor.rs`).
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

    private struct WireCoord: Codable {
        let lat: Double
        let lng: Double
    }

    private struct WireEvent: Encodable {
        let title: String
        let location: String
        let locationTitle: String
        let locationLat: Double?
        let locationLng: Double?
        let allDay: Bool
    }

    private struct WireSavedPlace: Encodable {
        let label: String
        let kind: String
        let locationTitle: String
        let address: String
        let lat: Double
        let lng: Double
        let activeFrom: String?
        let activeTo: String?
    }

    private struct HaversineReq: Encodable {
        let a: WireCoord
        let b: WireCoord
    }

    private struct MilesRes: Decodable {
        let miles: Double
    }

    private struct LocationReq: Encodable {
        let location: String
    }

    private struct LodgingReq: Encodable {
        let event: WireEvent
    }

    private struct BoolRes: Decodable {
        let value: Bool
    }

    private struct ResolveAnchorReq: Encodable {
        let dayKey: String
        let isToday: Bool
        let events: [WireEvent]
        let savedPlaces: [WireSavedPlace]
        let currentLocation: WireCoord?
    }

    private struct ResolveAnchorRes: Decodable {
        let source: String
        let label: String
        let subtitle: String
        let coordinate: WireCoord?
    }

    private struct OptimizeReq: Encodable {
        let coords: [WireCoord]
        let origin: WireCoord?
    }

    private struct IndicesRes: Decodable {
        let indices: [Int]
    }

    private static func safeCoord(_ c: Coordinate) -> WireCoord? {
        guard c.lat.isFinite, c.lng.isFinite else { return nil }
        return WireCoord(lat: c.lat, lng: c.lng)
    }

    private static func wireEvent(_ ev: CalendarEvent) -> WireEvent {
        WireEvent(
            title: ev.title,
            location: ev.location,
            locationTitle: ev.locationTitle,
            locationLat: ev.locationLat.flatMap { $0.isFinite ? $0 : nil },
            locationLng: ev.locationLng.flatMap { $0.isFinite ? $0 : nil },
            allDay: ev.allDay
        )
    }

    private static func wirePlace(_ place: SavedPlace) -> WireSavedPlace {
        WireSavedPlace(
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
        guard let wa = safeCoord(a), let wb = safeCoord(b) else { return 0 }
        let json = peCommsCall(
            op: "map_anchor.haversine_miles",
            inputJson: RustBridge.encode(HaversineReq(a: wa, b: wb))
        )
        return RustBridge.decode(MilesRes.self, from: json)?.miles ?? 0
    }

    /// Returns true if a location string looks like a virtual meeting link or non-geocodable room.
    public static func isVirtualLocation(_ location: String) -> Bool {
        let json = peCommsCall(
            op: "map_anchor.is_virtual_location",
            inputJson: RustBridge.encode(LocationReq(location: location))
        )
        return RustBridge.decode(BoolRes.self, from: json)?.value ?? false
    }

    /// Returns true if an all-day or multi-day event looks like a hotel/lodging stay.
    public static func isLodgingEvent(_ event: CalendarEvent) -> Bool {
        let json = peCommsCall(
            op: "map_anchor.is_lodging_event",
            inputJson: RustBridge.encode(LodgingReq(event: wireEvent(event)))
        )
        return RustBridge.decode(BoolRes.self, from: json)?.value ?? false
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
        let req = ResolveAnchorReq(
            dayKey: dayKey,
            isToday: isToday,
            events: events.map(wireEvent),
            savedPlaces: savedPlaces.map(wirePlace),
            currentLocation: currentLocation.flatMap(safeCoord)
        )
        let json = peCommsCall(
            op: "map_anchor.resolve_day_anchor",
            inputJson: RustBridge.encode(req)
        )
        if let res = RustBridge.decode(ResolveAnchorRes.self, from: json),
           let source = AnchorSource(rawValue: res.source) {
            return ResolvedAnchor(
                source: source,
                label: res.label,
                subtitle: res.subtitle,
                coordinate: res.coordinate.map { Coordinate(lat: $0.lat, lng: $0.lng) }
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
        let wireCoords = stops.map { stop -> WireCoord in
            let c = coordinate(stop)
            return WireCoord(lat: c.lat.isFinite ? c.lat : 0, lng: c.lng.isFinite ? c.lng : 0)
        }
        let json = peCommsCall(
            op: "map_anchor.optimize_stop_order",
            inputJson: RustBridge.encode(
                OptimizeReq(coords: wireCoords, origin: origin.flatMap(safeCoord))
            )
        )
        guard let indices = RustBridge.decode(IndicesRes.self, from: json)?.indices,
              indices.count == stops.count
        else { return stops }
        return indices.compactMap { stops.indices.contains($0) ? stops[$0] : nil }
    }
}

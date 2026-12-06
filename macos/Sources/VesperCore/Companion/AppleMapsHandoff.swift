import Foundation

/// Builds Apple Maps unified `/directions` URLs so Vesper hands turn-by-turn navigation to
/// Apple Maps (voice guidance, background updates, CarPlay) instead of reimplementing it.
///
/// The URL form is used over `MKMapItem.openMaps(with:launchOptions:)` because it honors walking
/// and transit as well as driving, and takes ordered `waypoint`s, so a whole day's stops become
/// one multi-stop route. `openMaps` with a directions mode routes only between its first two items.
/// Omitting `source` makes Maps start from the person's current location.
///
/// Stops are sent as coordinates rather than address text: Vesper's resolved `address` is sometimes
/// only a city or a saved-place label ("Home"), and the coordinate is exactly what the map plotted.
public enum AppleMapsHandoff: Sendable {
    public static let directionsBaseURL = "https://maps.apple.com/directions"

    /// Apple Maps `mode` values Vesper's Drive / Walk / Transit picker maps onto.
    public enum Mode: String, Sendable, Equatable, CaseIterable {
        case driving
        case walking
        case transit
    }

    /// A day stop with what's needed to decide whether it's still ahead of the person.
    public struct TimedStop: Sendable, Equatable {
        public var coordinate: MapAnchorLogic.Coordinate
        public var endISO: String
        public var allDay: Bool

        public init(coordinate: MapAnchorLogic.Coordinate, endISO: String, allDay: Bool) {
            self.coordinate = coordinate
            self.endISO = endISO
            self.allDay = allDay
        }
    }

    /// Directions through `stops` in order: the last stop is the destination and the earlier ones
    /// are waypoints. Starts at `source`, or at the person's current location when it's nil.
    /// A nil `mode` leaves the choice to the person's default transport in Maps.
    /// Returns nil when there are no stops.
    public static func directionsURL(
        through stops: [MapAnchorLogic.Coordinate],
        mode: Mode?,
        from source: MapAnchorLogic.Coordinate? = nil
    ) -> URL? {
        guard let destination = stops.last else { return nil }
        var items: [URLQueryItem] = []
        if let source {
            items.append(URLQueryItem(name: "source", value: coordinateValue(source)))
        }
        items.append(URLQueryItem(name: "destination", value: coordinateValue(destination)))
        for waypoint in stops.dropLast() {
            items.append(URLQueryItem(name: "waypoint", value: coordinateValue(waypoint)))
        }
        if let mode {
            items.append(URLQueryItem(name: "mode", value: mode.rawValue))
        }
        var components = URLComponents(string: directionsBaseURL)
        components?.queryItems = items
        return components?.url
    }

    /// Stops still worth routing to at `now`: drops timed events that have already ended, so
    /// starting the day route mid-afternoon doesn't send the person back to the morning's stops.
    /// All-day events and events without a parseable end stay. Order is preserved.
    public static func remainingStops(_ stops: [TimedStop], now: Date) -> [MapAnchorLogic.Coordinate] {
        stops.compactMap { stop in
            if !stop.allDay, let end = APIDate.parse(stop.endISO), end <= now {
                return nil
            }
            return stop.coordinate
        }
    }

    /// `lat,lng` with six decimals (~0.1 m), independent of the device locale's decimal separator.
    static func coordinateValue(_ coordinate: MapAnchorLogic.Coordinate) -> String {
        String(format: "%.6f,%.6f", coordinate.lat, coordinate.lng)
    }
}

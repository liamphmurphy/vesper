import Foundation
import VesperClient

/// Pure natural-language parser for point-to-point route queries in Map & Places
/// (e.g., "drive from Home to Guardian Games", "route from Portland to Seattle",
/// "directions to PDX airport", "Portland to Cannon Beach").
/// Backed by `vesper-client` (`domains/personal/comms/map_route.rs`).
public enum MapRouteQueryParser: Sendable {
    public typealias ParsedRouteQuery = PeMapParsedRouteQuery

    public static func parse(_ raw: String) -> ParsedRouteQuery? {
        peMapParseRouteQuery(raw: raw)
    }
}

public extension PeMapParsedRouteQuery {
    var transportHint: MapPlacesNav.TransportMode? {
        get { transportHintRaw.flatMap { MapPlacesNav.TransportMode(rawValue: $0) } }
        set { transportHintRaw = newValue?.rawValue }
    }

    init(
        originQuery: String?,
        destinationQuery: String,
        transportHint: MapPlacesNav.TransportMode? = nil
    ) {
        self.init(
            originQuery: originQuery,
            destinationQuery: destinationQuery,
            transportHintRaw: transportHint?.rawValue
        )
    }
}

import Foundation
import VesperClient

/// Pure natural-language parser for point-to-point route queries in Map & Places
/// (e.g., "drive from Home to Guardian Games", "route from Portland to Seattle",
/// "directions to PDX airport", "Portland to Cannon Beach").
/// Backed by `vesper-client` (`domains/personal/comms/map_route.rs`).
public enum MapRouteQueryParser: Sendable {
    public struct ParsedRouteQuery: Sendable, Equatable, Hashable {
        /// Optional origin text. `nil` means "use the user's current resolved anchor (Home / Hotel / Current Location)".
        public var originQuery: String?
        public var destinationQuery: String
        public var transportHint: MapPlacesNav.TransportMode?

        public init(
            originQuery: String?,
            destinationQuery: String,
            transportHint: MapPlacesNav.TransportMode? = nil
        ) {
            self.originQuery = originQuery
            self.destinationQuery = destinationQuery
            self.transportHint = transportHint
        }
    }

    private struct ParseReq: Encodable {
        let raw: String
    }

    private struct ParsedWire: Decodable {
        let originQuery: String?
        let destinationQuery: String
        let transportHint: String?
    }

    private struct ParseRes: Decodable {
        let parsed: ParsedWire?
    }

    public static func parse(_ raw: String) -> ParsedRouteQuery? {
        let json = peCommsCall(
            op: "map_route.parse",
            inputJson: RustBridge.encode(ParseReq(raw: raw))
        )
        guard let wire = RustBridge.decode(ParseRes.self, from: json)?.parsed else {
            return nil
        }
        return ParsedRouteQuery(
            originQuery: wire.originQuery,
            destinationQuery: wire.destinationQuery,
            transportHint: wire.transportHint.flatMap { MapPlacesNav.TransportMode(rawValue: $0) }
        )
    }
}

import Foundation
import VesperClient

/// Pure Swift parser/validator for ```map JSON specs rendered with native MapKit on macOS and iOS.
public struct ChatMapPin: Sendable, Equatable, Hashable, Identifiable {
    public let id: String
    public let label: String
    public let lat: Double
    public let lon: Double
    public let detail: String?
    public let color: String?

    public init(id: String, label: String, lat: Double, lon: Double, detail: String? = nil, color: String? = nil) {
        self.id = id
        self.label = label
        self.lat = lat
        self.lon = lon
        self.detail = detail
        self.color = color
    }
}

public struct ChatMapCoord: Sendable, Equatable, Hashable {
    public let lat: Double
    public let lon: Double

    public init(lat: Double, lon: Double) {
        self.lat = lat
        self.lon = lon
    }
}

public struct ChatMapRoute: Sendable, Equatable, Hashable, Identifiable {
    public let id: String
    public let label: String
    public let points: [ChatMapCoord]
    public let color: String?

    public init(id: String, label: String, points: [ChatMapCoord], color: String? = nil) {
        self.id = id
        self.label = label
        self.points = points
        self.color = color
    }

    /// Great-circle total route distance in kilometers (Haversine).
    public var distanceKm: Double {
        guard points.count >= 2 else { return 0 }
        var total = 0.0
        for i in 0..<(points.count - 1) {
            total += ChatMapSpec.haversineKm(points[i], points[i + 1])
        }
        return total
    }
}

public struct ChatMapBounds: Sendable, Equatable {
    public let centerLat: Double
    public let centerLon: Double
    public let latDelta: Double
    public let lonDelta: Double
}

public struct ChatMapSpec: Sendable, Equatable, Hashable {
    public enum Limits {
        public static let pins = 100
        public static let routes = 12
        public static let routePoints = 500
    }

    public let title: String?
    public let subtitle: String?
    public let pins: [ChatMapPin]
    public let routes: [ChatMapRoute]

    public init(title: String? = nil, subtitle: String? = nil, pins: [ChatMapPin] = [], routes: [ChatMapRoute] = []) {
        self.title = title
        self.subtitle = subtitle
        self.pins = pins
        self.routes = routes
    }

    public var totalRouteKm: Double {
        routes.reduce(0) { $0 + $1.distanceKm }
    }

    public var bounds: ChatMapBounds {
        var all: [ChatMapCoord] = pins.map { ChatMapCoord(lat: $0.lat, lon: $0.lon) }
        for r in routes { all.append(contentsOf: r.points) }
        guard let first = all.first else {
            return ChatMapBounds(centerLat: 37.7749, centerLon: -122.4194, latDelta: 0.2, lonDelta: 0.2)
        }
        var minLat = first.lat, maxLat = first.lat
        var minLon = first.lon, maxLon = first.lon
        for c in all {
            minLat = min(minLat, c.lat)
            maxLat = max(maxLat, c.lat)
            minLon = min(minLon, c.lon)
            maxLon = max(maxLon, c.lon)
        }
        let latSpan = max(0.03, (maxLat - minLat) * 1.45)
        let lonSpan = max(0.03, (maxLon - minLon) * 1.45)
        return ChatMapBounds(
            centerLat: (minLat + maxLat) / 2,
            centerLon: (minLon + maxLon) / 2,
            latDelta: min(160, latSpan),
            lonDelta: min(340, lonSpan)
        )
    }

    public static func haversineKm(_ a: ChatMapCoord, _ b: ChatMapCoord) -> Double {
        let r = 6371.0
        let dLat = (b.lat - a.lat) * .pi / 180
        let dLon = (b.lon - a.lon) * .pi / 180
        let lat1 = a.lat * .pi / 180
        let lat2 = b.lat * .pi / 180
        let h = sin(dLat / 2) * sin(dLat / 2) + cos(lat1) * cos(lat2) * sin(dLon / 2) * sin(dLon / 2)
        return 2 * r * asin(min(1, sqrt(max(0, h))))
    }

    public static func isMapFence(_ info: String?) -> Bool {
        let first = (info ?? "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .split(whereSeparator: \.isWhitespace)
            .first
        return first?.lowercased() == "map"
    }

    /// Parsed by the Rust core (`rich_blocks/charts/map.rs`).
    public static func parse(_ code: String) -> Result<ChatMapSpec, ChatChartError> {
        ChatChartError.parseRust({ try parseRbMap(source: code) }, map: { map in
            ChatMapSpec(
                title: map.title,
                subtitle: map.subtitle,
                pins: map.pins.map {
                    ChatMapPin(
                        id: $0.id,
                        label: $0.label,
                        lat: $0.lat,
                        lon: $0.lon,
                        detail: $0.detail,
                        color: $0.color
                    )
                },
                routes: map.routes.map {
                    ChatMapRoute(
                        id: $0.id,
                        label: $0.label,
                        points: $0.points.map { ChatMapCoord(lat: $0.lat, lon: $0.lon) },
                        color: $0.color
                    )
                }
            )
        })
    }
}

// MARK: - Live MapKit Canvas Overlay (supports coordinates + MapKit query/address geocoding)

public struct MapCanvasOverlayPin: Sendable, Equatable, Hashable, Identifiable {
    public let id: String
    public let label: String
    public let lat: Double?
    public let lon: Double?
    public let query: String?
    public let detail: String?
    public let color: String?

    public init(
        id: String,
        label: String,
        lat: Double? = nil,
        lon: Double? = nil,
        query: String? = nil,
        detail: String? = nil,
        color: String? = nil
    ) {
        self.id = id
        self.label = label
        self.lat = lat
        self.lon = lon
        self.query = query
        self.detail = detail
        self.color = color
    }
}

public struct MapCanvasOverlayWaypoint: Sendable, Equatable, Hashable {
    public let label: String?
    public let lat: Double?
    public let lon: Double?
    public let query: String?

    public init(label: String? = nil, lat: Double? = nil, lon: Double? = nil, query: String? = nil) {
        self.label = label
        self.lat = lat
        self.lon = lon
        self.query = query
    }
}

public struct MapCanvasOverlayRoute: Sendable, Equatable, Hashable, Identifiable {
    public let id: String
    public let label: String
    public let waypoints: [MapCanvasOverlayWaypoint]
    public let color: String?
    public let transport: String?

    public init(
        id: String,
        label: String,
        waypoints: [MapCanvasOverlayWaypoint],
        color: String? = nil,
        transport: String? = nil
    ) {
        self.id = id
        self.label = label
        self.waypoints = waypoints
        self.color = color
        self.transport = transport
    }
}

/// Flexible ` ```map ` specification extracted from a persona reply to draw live pins and
/// MapKit-routed polylines on `MapPlacesScreen`. Accepts exact coordinates as well as
/// `query`/`address` strings that native MapKit (`MKLocalSearch`) geocodes on-device.
public struct MapCanvasOverlaySpec: Sendable, Equatable, Hashable {
    public let title: String?
    public let subtitle: String?
    public let transport: String?
    public let pins: [MapCanvasOverlayPin]
    public let routes: [MapCanvasOverlayRoute]

    public init(
        title: String? = nil,
        subtitle: String? = nil,
        transport: String? = nil,
        pins: [MapCanvasOverlayPin] = [],
        routes: [MapCanvasOverlayRoute] = []
    ) {
        self.title = title
        self.subtitle = subtitle
        self.transport = transport
        self.pins = pins
        self.routes = routes
    }

    /// Parses a single `map` JSON block via the Rust core (`rich_blocks/charts/map.rs`),
    /// accepting coordinate pins/waypoints as well as `query`/`address` strings for MapKit geocoding.
    public static func parse(_ code: String) -> MapCanvasOverlaySpec? {
        guard let overlay = parseRbMapCanvasOverlay(source: code) else { return nil }
        return MapCanvasOverlaySpec(
            title: overlay.title,
            subtitle: overlay.subtitle,
            transport: overlay.transport,
            pins: overlay.pins.map {
                MapCanvasOverlayPin(
                    id: $0.id,
                    label: $0.label,
                    lat: $0.lat,
                    lon: $0.lon,
                    query: $0.query,
                    detail: $0.detail,
                    color: $0.color
                )
            },
            routes: overlay.routes.map {
                MapCanvasOverlayRoute(
                    id: $0.id,
                    label: $0.label,
                    waypoints: $0.waypoints.map {
                        MapCanvasOverlayWaypoint(
                            label: $0.label,
                            lat: $0.lat,
                            lon: $0.lon,
                            query: $0.query
                        )
                    },
                    color: $0.color,
                    transport: $0.transport
                )
            }
        )
    }

    /// Scans a markdown reply for fenced ` ```map ` blocks and returns the last valid overlay spec.
    public static func extractLatest(from markdown: String) -> MapCanvasOverlaySpec? {
        let lines = markdown.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        var latest: MapCanvasOverlaySpec? = nil
        var i = 0
        while i < lines.count {
            let trimmed = lines[i].trimmingCharacters(in: .whitespaces)
            let fenceChar: Character?
            if trimmed.hasPrefix("```") {
                fenceChar = "`"
            } else if trimmed.hasPrefix("~~~") {
                fenceChar = "~"
            } else {
                fenceChar = nil
            }
            if let ch = fenceChar {
                let fenceLen = trimmed.prefix(while: { $0 == ch }).count
                let info = String(trimmed.dropFirst(fenceLen))
                if ChatMapSpec.isMapFence(info) {
                    var bodyLines: [String] = []
                    i += 1
                    while i < lines.count {
                        let closing = lines[i].trimmingCharacters(in: .whitespaces)
                        if closing.prefix(while: { $0 == ch }).count >= fenceLen,
                           closing.drop(while: { $0 == ch }).trimmingCharacters(in: .whitespaces).isEmpty {
                            break
                        }
                        bodyLines.append(lines[i])
                        i += 1
                    }
                    if let parsed = parse(bodyLines.joined(separator: "\n")) {
                        latest = parsed
                    }
                }
            }
            i += 1
        }
        return latest
    }
}

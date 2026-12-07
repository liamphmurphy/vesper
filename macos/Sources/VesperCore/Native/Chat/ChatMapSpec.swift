import Foundation
import VesperClient

/// Pure Swift parser/validator for ```map JSON specs rendered with native MapKit on macOS and iOS.
public typealias ChatMapPin = RbMapPin

extension RbMapPin: Identifiable {}

public typealias ChatMapCoord = RbMapCoord

public typealias ChatMapRoute = RbMapRoute

extension RbMapRoute: Identifiable {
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

public typealias ChatMapSpec = RbMapSpec

extension RbMapSpec {
    public enum Limits {
        public static let pins = 100
        public static let routes = 12
        public static let routePoints = 500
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
        ChatChartError.parseRust({ try parseRbMap(source: code) }, map: { $0 })
    }
}

// MARK: - Live MapKit Canvas Overlay (supports coordinates + MapKit query/address geocoding)

public typealias MapCanvasOverlayPin = RbMapCanvasOverlayPin

extension RbMapCanvasOverlayPin: Identifiable {}

public typealias MapCanvasOverlayWaypoint = RbMapCanvasOverlayWaypoint

public typealias MapCanvasOverlayRoute = RbMapCanvasOverlayRoute

extension RbMapCanvasOverlayRoute: Identifiable {}

/// Flexible ` ```map ` specification extracted from a persona reply to draw live pins and
/// MapKit-routed polylines on `MapPlacesScreen`. Accepts exact coordinates as well as
/// `query`/`address` strings that native MapKit (`MKLocalSearch`) geocodes on-device.
public typealias MapCanvasOverlaySpec = RbMapCanvasOverlaySpec

extension RbMapCanvasOverlaySpec {
    /// Parses a single `map` JSON block via the Rust core (`rich_blocks/charts/map.rs`),
    /// accepting coordinate pins/waypoints as well as `query`/`address` strings for MapKit geocoding.
    public static func parse(_ code: String) -> MapCanvasOverlaySpec? {
        parseRbMapCanvasOverlay(source: code)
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

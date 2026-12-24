import Foundation
import VesperClient

extension RbMapPin: Identifiable {}

public typealias ChatMapCoord = RbMapCoord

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

public typealias ChatMapSpec = RbMapSpec

extension RbMapSpec {
    public enum Limits {
        public static let pins = 100
        public static let routes = 12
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

extension RbMapCanvasOverlayPin: Identifiable {}

extension RbMapCanvasOverlayRoute: Identifiable {}


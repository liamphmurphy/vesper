import CoreLocation
import Foundation
import MapKit
import SwiftUI
import VesperCore

/// A resolved physical place selected via MapKit (`MKLocalSearchCompleter` + `MKLocalSearch`).
struct ResolvedMapPlace: Identifiable, Sendable, Equatable, Hashable {
    let id: String
    let title: String
    let address: String
    let lat: Double
    let lng: Double

    init(
        id: String = UUID().uuidString,
        title: String,
        address: String,
        lat: Double,
        lng: Double
    ) {
        self.id = id
        self.title = title
        self.address = address
        self.lat = lat
        self.lng = lng
    }

    var coordinate: CLLocationCoordinate2D {
        CLLocationCoordinate2D(latitude: lat, longitude: lng)
    }

    var anchorCoordinate: MapAnchorLogic.Coordinate {
        MapAnchorLogic.Coordinate(lat: lat, lng: lng)
    }
}

/// Live route leg calculated via native `MKDirections` (driving, walking, or transit).
struct RouteLegEstimate: Identifiable, Sendable, Equatable {
    let id: String
    let fromLabel: String
    let toLabel: String
    let travelSeconds: TimeInterval
    let distanceMeters: Double
    let polylineCoords: [MapAnchorLogic.Coordinate]
    let gapMinutes: Int?

    var travelMinutes: Int {
        max(1, Int(round(travelSeconds / 60.0)))
    }

    var distanceMiles: Double {
        distanceMeters / 1609.344
    }

    var isTightTransfer: Bool {
        guard let gapMinutes else { return false }
        return travelMinutes > gapMinutes
    }

    var formattedDistance: String {
        String(format: "%.1f mi", distanceMiles)
    }

    var formattedDuration: String {
        let mins = travelMinutes
        if mins >= 60 {
            let h = mins / 60
            let m = mins % 60
            return m == 0 ? "\(h)h" : "\(h)h \(m)m"
        }
        return "\(mins) min"
    }
}

/// Observable `MKLocalSearchCompleter` bridge for live place autocomplete in New Event & Map search.
@MainActor
@Observable
final class MapPlaceCompleter: NSObject, MKLocalSearchCompleterDelegate {
    var query: String = "" {
        didSet {
            let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.isEmpty {
                suggestions = []
                completer.cancel()
            } else {
                completer.queryFragment = trimmed
            }
        }
    }

    var suggestions: [MKLocalSearchCompletion] = []
    var isResolving = false

    @ObservationIgnored private let completer = MKLocalSearchCompleter()

    override init() {
        super.init()
        completer.delegate = self
        completer.resultTypes = [.address, .pointOfInterest]
    }

    nonisolated func completerDidUpdateResults(_ completer: MKLocalSearchCompleter) {
        let results = Array(completer.results.prefix(6))
        Task { @MainActor [weak self] in
            self?.suggestions = results
        }
    }

    nonisolated func completer(_ completer: MKLocalSearchCompleter, didFailWithError error: any Error) {
        Task { @MainActor [weak self] in
            self?.suggestions = []
        }
    }

    func resolve(_ completion: MKLocalSearchCompletion) async -> ResolvedMapPlace? {
        isResolving = true
        defer { isResolving = false }
        let request = MKLocalSearch.Request(completion: completion)
        do {
            let response = try await MKLocalSearch(request: request).start()
            guard let item = response.mapItems.first else { return nil }
            let coord = item.placemark.coordinate
            let title = item.name ?? completion.title
            let addr = [
                item.placemark.subThoroughfare,
                item.placemark.thoroughfare,
                item.placemark.locality,
                item.placemark.administrativeArea,
            ]
            .compactMap { $0 }
            .joined(separator: " ")
            return ResolvedMapPlace(
                title: title,
                address: addr.isEmpty ? completion.subtitle : addr,
                lat: coord.latitude,
                lng: coord.longitude
            )
        } catch {
            return nil
        }
    }

    func search(query: String, region: MKCoordinateRegion? = nil) async -> [ResolvedMapPlace] {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return [] }
        isResolving = true
        defer { isResolving = false }
        let request = MKLocalSearch.Request()
        request.naturalLanguageQuery = trimmed
        if let region {
            request.region = region
        }
        do {
            let response = try await MKLocalSearch(request: request).start()
            return response.mapItems.prefix(8).map { item in
                let coord = item.placemark.coordinate
                let addr = [
                    item.placemark.subThoroughfare,
                    item.placemark.thoroughfare,
                    item.placemark.locality,
                    item.placemark.administrativeArea,
                ]
                .compactMap { $0 }
                .joined(separator: " ")
                return ResolvedMapPlace(
                    title: item.name ?? trimmed,
                    address: addr.isEmpty ? (item.placemark.title ?? "") : addr,
                    lat: coord.latitude,
                    lng: coord.longitude
                )
            }
        } catch {
            return []
        }
    }
}

/// Shared native MapKit routing and Apple Maps handoff helpers.
enum VesperMapKit {
    static func calculateRoute(
        from origin: MapAnchorLogic.Coordinate,
        to destination: MapAnchorLogic.Coordinate,
        fromLabel: String,
        toLabel: String,
        transport: MKDirectionsTransportType = .automobile,
        gapMinutes: Int? = nil
    ) async -> RouteLegEstimate? {
        let req = MKDirections.Request()
        req.source = MKMapItem(placemark: MKPlacemark(coordinate: CLLocationCoordinate2D(latitude: origin.lat, longitude: origin.lng)))
        req.destination = MKMapItem(placemark: MKPlacemark(coordinate: CLLocationCoordinate2D(latitude: destination.lat, longitude: destination.lng)))
        req.transportType = transport
        req.departureDate = Date()

        do {
            let response = try await MKDirections(request: req).calculate()
            guard let route = response.routes.first else { return nil }
            let count = route.polyline.pointCount
            var coords = [CLLocationCoordinate2D](repeating: kCLLocationCoordinate2DInvalid, count: count)
            route.polyline.getCoordinates(&coords, range: NSRange(location: 0, length: count))
            let mapped = coords.map { MapAnchorLogic.Coordinate(lat: $0.latitude, lng: $0.longitude) }
            return RouteLegEstimate(
                id: "\(fromLabel)->\(toLabel)",
                fromLabel: fromLabel,
                toLabel: toLabel,
                travelSeconds: route.expectedTravelTime,
                distanceMeters: route.distance,
                polylineCoords: mapped,
                gapMinutes: gapMinutes
            )
        } catch {
            // Fallback to straight-line estimate if MKDirections is unavailable offline.
            let miles = MapAnchorLogic.haversineMiles(origin, destination)
            let estSeconds = max(120, (miles / 28.0) * 3600.0)
            return RouteLegEstimate(
                id: "\(fromLabel)->\(toLabel)",
                fromLabel: fromLabel,
                toLabel: toLabel,
                travelSeconds: estSeconds,
                distanceMeters: miles * 1609.344,
                polylineCoords: [origin, destination],
                gapMinutes: gapMinutes
            )
        }
    }

    static func openInAppleMaps(title: String, lat: Double, lng: Double) {
        let item = MKMapItem(placemark: MKPlacemark(coordinate: CLLocationCoordinate2D(latitude: lat, longitude: lng)))
        item.name = title
        item.openInMaps(launchOptions: [
            MKLaunchOptionsDirectionsModeKey: MKLaunchOptionsDirectionsModeDriving,
        ])
    }

    static func openRouteInAppleMaps(stops: [(title: String, lat: Double, lng: Double)]) {
        let items = stops.map { stop -> MKMapItem in
            let item = MKMapItem(placemark: MKPlacemark(coordinate: CLLocationCoordinate2D(latitude: stop.lat, longitude: stop.lng)))
            item.name = stop.title
            return item
        }
        guard !items.isEmpty else { return }
        MKMapItem.openMaps(with: items, launchOptions: [
            MKLaunchOptionsDirectionsModeKey: MKLaunchOptionsDirectionsModeDriving,
        ])
    }
}

/// Compact inline MapKit thumbnail for geocoded calendar event cards.
struct EventMiniMapThumbnail: View {
    let lat: Double
    let lng: Double
    let pinColor: Color

    var body: some View {
        let coord = CLLocationCoordinate2D(latitude: lat, longitude: lng)
        let region = MKCoordinateRegion(
            center: coord,
            span: MKCoordinateSpan(latitudeDelta: 0.012, longitudeDelta: 0.012)
        )
        Map(initialPosition: .region(region), interactionModes: []) {
            Annotation("", coordinate: coord) {
                Circle()
                    .fill(pinColor)
                    .frame(width: 10, height: 10)
                    .overlay(Circle().stroke(Color.white, lineWidth: 1.5))
            }
        }
        .mapStyle(.standard(elevation: .flat, emphasis: .muted))
        .frame(width: 118, height: 62)
        .clipShape(RoundedRectangle(cornerRadius: 7))
        .allowsHitTesting(false)
    }
}

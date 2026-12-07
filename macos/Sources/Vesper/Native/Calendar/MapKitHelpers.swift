import CoreLocation
import MapKit
import SwiftUI

/// Shared native MapKit Apple Maps handoff helper (used by in-chat calendar proposal cards).
enum VesperMapKit {
    static func openInAppleMaps(title: String, lat: Double, lng: Double) {
        let item = MKMapItem(location: CLLocation(latitude: lat, longitude: lng), address: nil)
        item.name = title
        item.openInMaps(launchOptions: [
            MKLaunchOptionsDirectionsModeKey: MKLaunchOptionsDirectionsModeDriving,
        ])
    }
}

/// Compact inline MapKit thumbnail for geocoded calendar proposal cards in chat.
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

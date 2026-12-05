import Foundation
import Testing
@testable import VesperCore

@Suite("MapRouteQueryParser")
struct MapRouteQueryParserTests {
    @Test("parses explicit from-to route queries with transport hints")
    func parsesExplicitFromTo() {
        let drive = MapRouteQueryParser.parse("drive from Home to Guardian Games")
        #expect(drive == .init(originQuery: "Home", destinationQuery: "Guardian Games", transportHint: .driving))

        let walk = MapRouteQueryParser.parse("walking route from Powell's Books to Pioneer Square?")
        #expect(walk == .init(originQuery: "Powell's Books", destinationQuery: "Pioneer Square", transportHint: .walking))

        let transit = MapRouteQueryParser.parse("transit directions from Pearl District to PDX airport")
        #expect(transit == .init(originQuery: "Pearl District", destinationQuery: "PDX airport", transportHint: .transit))
    }

    @Test("parses destination-only route queries with nil origin (uses current anchor)")
    func parsesDestinationOnly() {
        let q1 = MapRouteQueryParser.parse("directions to Guardian Games")
        #expect(q1 == .init(originQuery: nil, destinationQuery: "Guardian Games", transportHint: nil))

        let q2 = MapRouteQueryParser.parse("drive to Cannon Beach")
        #expect(q2 == .init(originQuery: nil, destinationQuery: "Cannon Beach", transportHint: .driving))

        let q3 = MapRouteQueryParser.parse("how long to PDX?")
        #expect(q3 == .init(originQuery: nil, destinationQuery: "PDX", transportHint: nil))
    }

    @Test("parses direct A to B and arrow syntax")
    func parsesDirectOriginToDestination() {
        let q1 = MapRouteQueryParser.parse("Portland to Cannon Beach")
        #expect(q1 == .init(originQuery: "Portland", destinationQuery: "Cannon Beach", transportHint: nil))

        let q2 = MapRouteQueryParser.parse("Home -> Seattle")
        #expect(q2 == .init(originQuery: "Home", destinationQuery: "Seattle", transportHint: nil))
    }

    @Test("returns nil for plain place searches")
    func ignoresPlainPlaceSearches() {
        #expect(MapRouteQueryParser.parse("coffee near Pearl District") == nil)
        #expect(MapRouteQueryParser.parse("Guardian Games") == nil)
        #expect(MapRouteQueryParser.parse("   ") == nil)
    }
}

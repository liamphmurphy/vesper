import Foundation
import Testing
@testable import VesperCore

@Suite("MapPlacesNav")
struct MapPlacesNavTests {
    @Test("builds anchor, day route, layers, and saved places sections for the left main nav rail")
    func buildsFullNavModel() {
        let anchor = MapAnchorLogic.ResolvedAnchor(
            source: .home,
            label: "Home",
            subtitle: "123 Main St, Portland, OR",
            coordinate: .init(lat: 45.52, lng: -122.68)
        )
        let stops: [MapPlacesNav.StopSummary] = [
            .init(
                id: "ev-1",
                index: 1,
                title: "Dentist",
                location: "Pearl District",
                legDuration: "12 min",
                legDistance: "3.4 mi",
                isTightTransfer: false
            ),
            .init(
                id: "ev-2",
                index: 2,
                title: "Coffee",
                location: "Hawthorne",
                legDuration: "24 min",
                legDistance: "6.1 mi",
                isTightTransfer: true
            ),
        ]
        let saved: [SavedPlace] = [
            SavedPlace(id: "pl-1", label: "Home", kind: "home", address: "123 Main St", lat: 45.52, lng: -122.68),
            SavedPlace(id: "pl-2", label: "Kimpton", kind: "stay", address: "Austin, TX", lat: 30.26, lng: -97.74, activeFrom: "2026-12-10", activeTo: "2026-12-14"),
        ]

        let nav = MapPlacesNav.navModel(
            dayKey: "2026-12-05",
            dateLabel: "Today \u{00B7} Dec 5",
            transport: .driving,
            anchor: anchor,
            stops: stops,
            totalDriveMinutes: 36,
            totalDriveMiles: 9.5,
            savedPlaces: saved,
            explorationCount: 3,
            showCalendarLayer: true,
            showRoutesLayer: true,
            showSavedLayer: false,
            showExplorationLayer: true,
            selectedStopId: "ev-2"
        )

        #expect(nav.id == MapPlacesNav.navId)
        #expect(nav.title == "Map & Places")
        #expect(nav.picker?.id == MapPlacesNav.transportPickerId)
        #expect(nav.picker?.value == "Drive")
        #expect(nav.selectedId == "stop:ev-2")
        #expect(nav.sections.map(\.id) == ["anchor", "day_route", "layers", "saved_places"])

        let anchorItem = nav.sections[0].items.first
        #expect(anchorItem?.id == MapPlacesNav.anchorItemId)
        #expect(anchorItem?.title == "Home")
        #expect(anchorItem?.status == .done)

        let routeSection = nav.sections[1]
        #expect(routeSection.badge == NavBadge(text: "36m \u{00B7} 9.5 mi", tone: .accent))
        #expect(routeSection.items.count == 3) // 2 stops + Apple Maps action
        #expect(routeSection.items[1].badge == NavBadge(text: "Tight", tone: .danger))
        #expect(routeSection.items[2].id == MapPlacesNav.appleMapsItemId)

        let layersSection = nav.sections[2]
        #expect(layersSection.items.first(where: { $0.id == MapPlacesNav.layerCalendarItemId })?.badge == NavBadge(text: "On", tone: .accent))
        #expect(layersSection.items.first(where: { $0.id == MapPlacesNav.layerSavedItemId })?.badge == nil)
        #expect(layersSection.items.first(where: { $0.id == MapPlacesNav.layerExplorationItemId })?.trailing == "3")

        let savedSection = nav.sections[3]
        #expect(savedSection.items.count == 2)
        #expect(savedSection.items[1].trailing == "2026-12-10")
        #expect(savedSection.actions?.first?.id == MapPlacesNav.addSavedActionId)
    }

    @Test("maps nav commands to MapPlacesNav actions")
    func parsesCommands() {
        #expect(MapPlacesNav.action(for: .navAction(navigatorId: MapPlacesNav.navId, actionId: MapPlacesNav.setHomeActionId, itemId: nil, menuItemId: nil)) == .setHome)
        #expect(MapPlacesNav.action(for: .navAction(navigatorId: MapPlacesNav.navId, actionId: MapPlacesNav.addMenuActionId, itemId: nil, menuItemId: MapPlacesNav.addStayActionId)) == .addStay)
        #expect(MapPlacesNav.action(for: .navAction(navigatorId: MapPlacesNav.navId, actionId: MapPlacesNav.addMenuActionId, itemId: nil, menuItemId: MapPlacesNav.addSavedActionId)) == .addSavedPlace)
        #expect(MapPlacesNav.action(for: .navAction(navigatorId: MapPlacesNav.navId, actionId: MapPlacesNav.prevDayActionId, itemId: nil, menuItemId: nil)) == .shiftDay(-1))
        #expect(MapPlacesNav.action(for: .navAction(navigatorId: MapPlacesNav.navId, actionId: MapPlacesNav.todayActionId, itemId: nil, menuItemId: nil)) == .jumpToday)
        #expect(MapPlacesNav.action(for: .navAction(navigatorId: MapPlacesNav.navId, actionId: MapPlacesNav.nextDayActionId, itemId: nil, menuItemId: nil)) == .shiftDay(1))
        #expect(MapPlacesNav.action(for: .navPicker(navigatorId: MapPlacesNav.navId, pickerId: MapPlacesNav.transportPickerId, value: "Walk")) == .setTransport(.walking))
        #expect(MapPlacesNav.action(for: .navActivate(navigatorId: MapPlacesNav.navId, itemId: MapPlacesNav.anchorItemId, newTab: false)) == .setHome)
        #expect(MapPlacesNav.action(for: .navActivate(navigatorId: MapPlacesNav.navId, itemId: MapPlacesNav.layerRoutesItemId, newTab: false)) == .toggleLayer(.routes))
        #expect(MapPlacesNav.action(for: .navActivate(navigatorId: MapPlacesNav.navId, itemId: "stop:ev-42", newTab: false)) == .focusStop("ev-42"))
        #expect(MapPlacesNav.action(for: .navActivate(navigatorId: MapPlacesNav.navId, itemId: "place:pl-9", newTab: false)) == .focusSavedPlace("pl-9"))
        #expect(MapPlacesNav.action(for: .navActivate(navigatorId: MapPlacesNav.navId, itemId: MapPlacesNav.appleMapsItemId, newTab: false)) == .openAppleMaps)
        #expect(MapPlacesNav.action(for: .navActivate(navigatorId: "calendar", itemId: MapPlacesNav.anchorItemId, newTab: false)) == nil)
    }
}

import Foundation

/// Pure `NavModel` builder and `NativeCommand` parser for Map & Places (`/maps`),
/// populating Vesper's shared left main navigation rail.
public enum MapPlacesNav: Sendable {
    public static let navId = "maps"
    public static let transportPickerId = "maps.transport"

    public static let addMenuActionId = "maps.add"
    public static let setHomeActionId = "maps.set_home"
    public static let addStayActionId = "maps.add_stay"
    public static let addSavedActionId = "maps.add_saved"
    public static let openAppleMapsActionId = "maps.open_apple_maps"
    public static let prevDayActionId = "maps.prev_day"
    public static let todayActionId = "maps.today"
    public static let nextDayActionId = "maps.next_day"

    public static let anchorItemId = "anchor:current"
    public static let stopPrefix = "stop:"
    public static let savedPlacePrefix = "place:"
    public static let layerCalendarItemId = "layer:calendar"
    public static let layerRoutesItemId = "layer:routes"
    public static let layerSavedItemId = "layer:saved"
    public static let layerExplorationItemId = "layer:exploration"
    public static let appleMapsItemId = "action:apple_maps"

    public enum TransportMode: String, CaseIterable, Sendable, Equatable, Hashable {
        case driving = "Drive"
        case walking = "Walk"
        case transit = "Transit"
    }

    public enum Layer: String, Sendable, Equatable, Hashable {
        case calendar
        case routes
        case saved
        case exploration
    }

    public struct StopSummary: Sendable, Equatable, Hashable {
        public var id: String
        public var index: Int
        public var title: String
        public var location: String
        public var legDuration: String?
        public var legDistance: String?
        public var isTightTransfer: Bool

        public init(
            id: String,
            index: Int,
            title: String,
            location: String,
            legDuration: String? = nil,
            legDistance: String? = nil,
            isTightTransfer: Bool = false
        ) {
            self.id = id
            self.index = index
            self.title = title
            self.location = location
            self.legDuration = legDuration
            self.legDistance = legDistance
            self.isTightTransfer = isTightTransfer
        }
    }

    public enum Action: Sendable, Equatable {
        case setHome
        case addStay
        case addSavedPlace
        case openAppleMaps
        case shiftDay(Int)
        case jumpToday
        case setTransport(TransportMode)
        case toggleLayer(Layer)
        case focusStop(String)
        case focusSavedPlace(String)
    }

    public static func navModel(
        dayKey: String,
        dateLabel: String,
        transport: TransportMode,
        anchor: MapAnchorLogic.ResolvedAnchor,
        stops: [StopSummary],
        totalDriveMinutes: Int,
        totalDriveMiles: Double,
        savedPlaces: [SavedPlace],
        explorationCount: Int,
        showCalendarLayer: Bool,
        showRoutesLayer: Bool,
        showSavedLayer: Bool,
        showExplorationLayer: Bool,
        selectedStopId: String? = nil
    ) -> NavModel {
        let addMenu: [MenuItem] = [
            MenuItem(id: setHomeActionId, label: "Set Home Address", icon: "home"),
            MenuItem(id: addStayActionId, label: "Add Hotel / Trip Stay", icon: "bed"),
            MenuItem(id: addSavedActionId, label: "Save Favorite Place", icon: "pin"),
        ]

        let anchorIcon: String = {
            switch anchor.source {
            case .home: return "home"
            case .datedStay, .calendarLodging: return "bed"
            case .currentLocation: return "location"
            case .firstStopOutOfTown, .firstStopNoHome: return "pin"
            }
        }()

        let anchorItems: [NavItem] = [
            NavItem(
                id: anchorItemId,
                title: anchor.label,
                subtitle: anchor.subtitle,
                icon: anchorIcon,
                status: anchor.coordinate != nil ? .done : .blocked
            ),
        ]

        var routeItems: [NavItem] = stops.map { stop in
            var subtitleParts: [String] = []
            if !stop.location.isEmpty {
                subtitleParts.append(stop.location)
            }
            if let dur = stop.legDuration, let dist = stop.legDistance {
                subtitleParts.append("\u{2193} \(dur) \u{00B7} \(dist)")
            }
            return NavItem(
                id: "\(stopPrefix)\(stop.id)",
                title: "\(stop.index). \(stop.title)",
                subtitle: subtitleParts.isEmpty ? nil : subtitleParts.joined(separator: " \u{00B7} "),
                icon: "pin",
                badge: stop.isTightTransfer ? NavBadge(text: "Tight", tone: .danger) : nil,
                trailing: stop.legDuration
            )
        }
        if !stops.isEmpty {
            routeItems.append(
                NavItem(
                    id: appleMapsItemId,
                    title: "Send Route to Apple Maps",
                    icon: "external"
                )
            )
        }

        let layerItems: [NavItem] = [
            NavItem(
                id: layerCalendarItemId,
                title: "Calendar Events",
                icon: showCalendarLayer ? "check" : "calendar",
                badge: showCalendarLayer ? NavBadge(text: "On", tone: .accent) : nil,
                trailing: "\(stops.count)"
            ),
            NavItem(
                id: layerRoutesItemId,
                title: "Driving Routes",
                icon: showRoutesLayer ? "check" : "compass",
                badge: showRoutesLayer ? NavBadge(text: "On", tone: .accent) : nil
            ),
            NavItem(
                id: layerSavedItemId,
                title: "Saved Places",
                icon: showSavedLayer ? "check" : "home",
                badge: showSavedLayer ? NavBadge(text: "On", tone: .accent) : nil,
                trailing: "\(savedPlaces.count)"
            ),
            NavItem(
                id: layerExplorationItemId,
                title: "Search & AI Pins",
                icon: showExplorationLayer ? "check" : "sparkles",
                badge: showExplorationLayer ? NavBadge(text: "On", tone: .accent) : nil,
                trailing: "\(explorationCount)"
            ),
        ]

        let routeBadge: NavBadge? = totalDriveMinutes > 0
            ? NavBadge(text: "\(totalDriveMinutes)m \u{00B7} \(String(format: "%.1f mi", totalDriveMiles))", tone: .accent)
            : nil

        var sections: [NavSection] = [
            NavSection(
                id: "anchor",
                title: "Starting Anchor",
                items: anchorItems,
                actions: [
                    NavAction(id: setHomeActionId, label: "Set Home", icon: "home"),
                    NavAction(id: addStayActionId, label: "Add Hotel / Stay", icon: "plus"),
                ]
            ),
            NavSection(
                id: "day_route",
                title: dateLabel.isEmpty ? dayKey : dateLabel,
                items: routeItems,
                actions: [
                    NavAction(id: prevDayActionId, label: "Previous Day", icon: "chevl"),
                    NavAction(id: todayActionId, label: "Today", icon: "calendar"),
                    NavAction(id: nextDayActionId, label: "Next Day", icon: "chevr"),
                ],
                badge: routeBadge,
                emptyText: "No geocoded events on \(dayKey)."
            ),
            NavSection(
                id: "layers",
                title: "Layers",
                items: layerItems,
                collapsible: true
            ),
        ]

        let placeItems: [NavItem] = savedPlaces.map { place in
            let icon: String = {
                switch place.kind {
                case "home": return "home"
                case "stay": return "bed"
                case "work": return "briefcase"
                default: return "star"
                }
            }()
            let subtitle = place.address.isEmpty ? place.locationTitle : place.address
            return NavItem(
                id: "\(savedPlacePrefix)\(place.id)",
                title: place.label,
                subtitle: subtitle.isEmpty ? nil : subtitle,
                icon: icon,
                trailing: place.kind == "stay" ? place.activeFrom : nil
            )
        }
        sections.append(
            NavSection(
                id: "saved_places",
                title: "Saved Places",
                items: placeItems,
                actions: [
                    NavAction(id: addSavedActionId, label: "Add Favorite", icon: "plus"),
                ],
                collapsible: true,
                emptyText: "No saved places yet."
            )
        )

        let selectedId: String? = selectedStopId.map { "\(stopPrefix)\($0)" }

        return NavModel(
            id: navId,
            title: "Map & Places",
            actions: [
                NavAction(
                    id: openAppleMapsActionId,
                    label: "Open in Apple Maps",
                    icon: "external",
                    disabled: stops.isEmpty
                ),
                NavAction(id: addMenuActionId, label: "Add Place", icon: "plus", accent: true, menu: addMenu),
            ],
            picker: NavPicker(
                id: transportPickerId,
                value: transport.rawValue,
                options: TransportMode.allCases.map { NavPickerOption(value: $0.rawValue, label: $0.rawValue) }
            ),
            sections: sections,
            selectedId: selectedId
        )
    }

    public static func action(for command: NativeCommand) -> Action? {
        switch command {
        case .navAction(navId, addMenuActionId, _, let menuId):
            switch menuId {
            case addStayActionId: return .addStay
            case addSavedActionId: return .addSavedPlace
            default: return .setHome
            }
        case .navAction(navId, setHomeActionId, _, _):
            return .setHome
        case .navAction(navId, addStayActionId, _, _):
            return .addStay
        case .navAction(navId, addSavedActionId, _, _):
            return .addSavedPlace
        case .navAction(navId, openAppleMapsActionId, _, _):
            return .openAppleMaps
        case .navAction(navId, prevDayActionId, _, _):
            return .shiftDay(-1)
        case .navAction(navId, todayActionId, _, _):
            return .jumpToday
        case .navAction(navId, nextDayActionId, _, _):
            return .shiftDay(1)
        case .navPicker(navId, transportPickerId, let value):
            return TransportMode(rawValue: value).map(Action.setTransport)
        case .navActivate(navId, let itemId, _):
            switch itemId {
            case anchorItemId:
                return .setHome
            case appleMapsItemId:
                return .openAppleMaps
            case layerCalendarItemId:
                return .toggleLayer(.calendar)
            case layerRoutesItemId:
                return .toggleLayer(.routes)
            case layerSavedItemId:
                return .toggleLayer(.saved)
            case layerExplorationItemId:
                return .toggleLayer(.exploration)
            default:
                if itemId.hasPrefix(stopPrefix) {
                    return .focusStop(String(itemId.dropFirst(stopPrefix.count)))
                }
                if itemId.hasPrefix(savedPlacePrefix) {
                    return .focusSavedPlace(String(itemId.dropFirst(savedPlacePrefix.count)))
                }
                return nil
            }
        default:
            return nil
        }
    }
}

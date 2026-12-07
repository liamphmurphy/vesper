import Foundation
import VesperClient

/// A saved geographic place or routing anchor (Home, Work, favorite, or dated hotel/trip stay).
public struct SavedPlace: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var label: String
    public var kind: String // "home", "work", "saved", "stay"
    public var locationTitle: String
    public var address: String
    public var lat: Double
    public var lng: Double
    public var activeFrom: String? // YYYY-MM-DD
    public var activeTo: String?   // YYYY-MM-DD
    public var notes: String
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, label, kind, address, lat, lng, notes
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case locationTitle = "location_title"
        case activeFrom = "active_from"
        case activeTo = "active_to"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        label: String,
        kind: String = "saved",
        locationTitle: String = "",
        address: String = "",
        lat: Double,
        lng: Double,
        activeFrom: String? = nil,
        activeTo: String? = nil,
        notes: String = "",
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.label = label
        self.kind = kind
        self.locationTitle = locationTitle
        self.address = address
        self.lat = lat
        self.lng = lng
        self.activeFrom = activeFrom
        self.activeTo = activeTo
        self.notes = notes
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "saved"
        locationTitle = try c.decodeIfPresent(String.self, forKey: .locationTitle) ?? ""
        address = try c.decodeIfPresent(String.self, forKey: .address) ?? ""
        lat = try c.decodeIfPresent(Double.self, forKey: .lat) ?? 0
        lng = try c.decodeIfPresent(Double.self, forKey: .lng) ?? 0
        activeFrom = try c.decodeIfPresent(String.self, forKey: .activeFrom)
        activeTo = try c.decodeIfPresent(String.self, forKey: .activeTo)
        notes = try c.decodeIfPresent(String.self, forKey: .notes) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct SavedPlaceListResponse: Codable, Sendable, Equatable, Hashable {
    public var places: [SavedPlace]

    public init(places: [SavedPlace] = []) {
        self.places = places
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        places = try c.decodeIfPresent([SavedPlace].self, forKey: .places) ?? []
    }
}

public struct UpsertSavedPlaceBody: Codable, Sendable, Equatable {
    public var id: String?
    public var label: String
    public var kind: String
    public var locationTitle: String?
    public var address: String?
    public var lat: Double
    public var lng: Double
    public var activeFrom: String?
    public var activeTo: String?
    public var notes: String?

    enum CodingKeys: String, CodingKey {
        case id, label, kind, address, lat, lng, notes
        case locationTitle = "location_title"
        case activeFrom = "active_from"
        case activeTo = "active_to"
    }

    public init(
        id: String? = nil,
        label: String,
        kind: String = "saved",
        locationTitle: String? = nil,
        address: String? = nil,
        lat: Double,
        lng: Double,
        activeFrom: String? = nil,
        activeTo: String? = nil,
        notes: String? = nil
    ) {
        self.id = id
        self.label = label
        self.kind = kind
        self.locationTitle = locationTitle
        self.address = address
        self.lat = lat
        self.lng = lng
        self.activeFrom = activeFrom
        self.activeTo = activeTo
        self.notes = notes
    }
}

public extension CalendarAPI {
    static func listPlaces(kind: String? = nil) -> APIRequest<SavedPlaceListResponse> {
        .get("/calendar/places", query: APIQuery.items(("kind", kind)))
    }

    static func upsertPlace(_ body: UpsertSavedPlaceBody) -> APIRequest<SavedPlace> {
        .post("/calendar/places", body: .json(body))
    }

    static func deletePlace(id: String) -> APIRequest<APIEmpty> {
        .delete("/calendar/places/\(APIPath.escape(id))", template: "/calendar/places/{id}", decode: .empty)
    }
}

/// Pure matching and display helpers for saved places (Home, Work, stays, favorites)
/// used by Calendar event location autocomplete and Map & Places search.
public enum SavedPlaceMatcher: Sendable {
    private static func wirePlaces(_ places: [SavedPlace]) -> [PePlaceItem] {
        places.map {
            PePlaceItem(label: $0.label, kind: $0.kind, locationTitle: $0.locationTitle, address: $0.address)
        }
    }

    public static func kindPriority(_ kind: String) -> Int {
        Int(pePlaceKindPriority(kind: kind))
    }

    public static func kindLabel(_ kind: String) -> String {
        pePlaceKindLabel(kind: kind)
    }

    public static func kindSymbol(_ kind: String) -> String {
        pePlaceKindSymbol(kind: kind)
    }

    /// Returns saved places ordered for quick-pick chips (Home, Work, Stays, Favorites).
    public static func sortedForQuickPick(_ places: [SavedPlace]) -> [SavedPlace] {
        pePlaceSortQuickPick(places: wirePlaces(places)).compactMap {
            let idx = Int($0)
            return places.indices.contains(idx) ? places[idx] : nil
        }
    }

    /// Resolves an exact saved-place alias or label (e.g. `"Home"`, `"my home"`, `"Work"`,
    /// or an exact favorite label / title / address).
    public static func exactMatch(for rawQuery: String, in places: [SavedPlace]) -> SavedPlace? {
        guard let rawIdx = pePlaceExactMatch(query: rawQuery, places: wirePlaces(places)) else {
            return nil
        }
        let idx = Int(rawIdx)
        return places.indices.contains(idx) ? places[idx] : nil
    }

    /// Returns saved places matching `rawQuery` (by label, kind alias, locationTitle, or address),
    /// ranked with exact matches first, then prefix matches, then substring matches.
    public static func matching(query rawQuery: String, in places: [SavedPlace], limit: Int = 5) -> [SavedPlace] {
        pePlaceMatching(query: rawQuery, places: wirePlaces(places), limit: Int64(limit)).compactMap {
            let idx = Int($0)
            return places.indices.contains(idx) ? places[idx] : nil
        }
    }
}

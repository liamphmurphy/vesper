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
    private struct KindReq: Encodable { let kind: String }
    private struct PlaceInput: Encodable {
        let label: String
        let kind: String
        let locationTitle: String
        let address: String
    }
    private struct PlacesReq: Encodable { let places: [PlaceInput] }
    private struct ExactMatchReq: Encodable {
        let query: String
        let places: [PlaceInput]
    }
    private struct MatchingReq: Encodable {
        let query: String
        let places: [PlaceInput]
        let limit: Int64
    }
    private struct IntRes: Decodable { let value: Int }
    private struct TextRes: Decodable { let text: String }
    private struct IndicesRes: Decodable { let indices: [Int] }
    private struct IndexRes: Decodable { let index: Int? }

    private static func wirePlaces(_ places: [SavedPlace]) -> [PlaceInput] {
        places.map {
            PlaceInput(label: $0.label, kind: $0.kind, locationTitle: $0.locationTitle, address: $0.address)
        }
    }

    public static func kindPriority(_ kind: String) -> Int {
        let json = peCommsCall(
            op: "places.kind_priority",
            inputJson: RustBridge.encode(KindReq(kind: kind))
        )
        return RustBridge.decode(IntRes.self, from: json)?.value ?? 3
    }

    public static func kindLabel(_ kind: String) -> String {
        let json = peCommsCall(
            op: "places.kind_label",
            inputJson: RustBridge.encode(KindReq(kind: kind))
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? "Favorite"
    }

    public static func kindSymbol(_ kind: String) -> String {
        let json = peCommsCall(
            op: "places.kind_symbol",
            inputJson: RustBridge.encode(KindReq(kind: kind))
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? "star.fill"
    }

    /// Returns saved places ordered for quick-pick chips (Home, Work, Stays, Favorites).
    public static func sortedForQuickPick(_ places: [SavedPlace]) -> [SavedPlace] {
        let json = peCommsCall(
            op: "places.sort_quick_pick",
            inputJson: RustBridge.encode(PlacesReq(places: wirePlaces(places)))
        )
        guard let indices = RustBridge.decode(IndicesRes.self, from: json)?.indices else {
            return places
        }
        return indices.compactMap { places.indices.contains($0) ? places[$0] : nil }
    }

    /// Resolves an exact saved-place alias or label (e.g. `"Home"`, `"my home"`, `"Work"`,
    /// or an exact favorite label / title / address).
    public static func exactMatch(for rawQuery: String, in places: [SavedPlace]) -> SavedPlace? {
        let json = peCommsCall(
            op: "places.exact_match",
            inputJson: RustBridge.encode(ExactMatchReq(query: rawQuery, places: wirePlaces(places)))
        )
        guard let idx = RustBridge.decode(IndexRes.self, from: json)?.index,
              places.indices.contains(idx)
        else { return nil }
        return places[idx]
    }

    /// Returns saved places matching `rawQuery` (by label, kind alias, locationTitle, or address),
    /// ranked with exact matches first, then prefix matches, then substring matches.
    public static func matching(query rawQuery: String, in places: [SavedPlace], limit: Int = 5) -> [SavedPlace] {
        let json = peCommsCall(
            op: "places.matching",
            inputJson: RustBridge.encode(
                MatchingReq(query: rawQuery, places: wirePlaces(places), limit: Int64(limit))
            )
        )
        guard let indices = RustBridge.decode(IndicesRes.self, from: json)?.indices else {
            return []
        }
        return indices.compactMap { places.indices.contains($0) ? places[$0] : nil }
    }
}

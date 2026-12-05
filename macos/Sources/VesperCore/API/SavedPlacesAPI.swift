import Foundation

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
        var params: [URLQueryItem] = []
        APIQuery.append(&params, "kind", kind)
        return APIRequest(
            method: "GET",
            template: "/calendar/places",
            path: "/api/v1/calendar/places",
            query: params,
            decode: .json
        )
    }

    static func upsertPlace(_ body: UpsertSavedPlaceBody) -> APIRequest<SavedPlace> {
        APIRequest(
            method: "POST",
            template: "/calendar/places",
            path: "/api/v1/calendar/places",
            body: .json(body),
            decode: .json
        )
    }

    static func deletePlace(id: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/calendar/places/{id}",
            path: "/api/v1/calendar/places/\(APIPath.escape(id))",
            decode: .empty
        )
    }
}

/// Pure matching and display helpers for saved places (Home, Work, stays, favorites)
/// used by Calendar event location autocomplete and Map & Places search.
public enum SavedPlaceMatcher: Sendable {
    public static func kindPriority(_ kind: String) -> Int {
        switch kind.lowercased() {
        case "home": return 0
        case "work": return 1
        case "stay": return 2
        default: return 3
        }
    }

    public static func kindLabel(_ kind: String) -> String {
        switch kind.lowercased() {
        case "home": return "Home"
        case "work": return "Work"
        case "stay": return "Trip Stay"
        default: return "Favorite"
        }
    }

    public static func kindSymbol(_ kind: String) -> String {
        switch kind.lowercased() {
        case "home": return "house.fill"
        case "work": return "briefcase.fill"
        case "stay": return "bed.double.fill"
        default: return "star.fill"
        }
    }

    /// Returns saved places ordered for quick-pick chips (Home, Work, Stays, Favorites).
    public static func sortedForQuickPick(_ places: [SavedPlace]) -> [SavedPlace] {
        places.sorted { lhs, rhs in
            let lp = kindPriority(lhs.kind)
            let rp = kindPriority(rhs.kind)
            if lp != rp { return lp < rp }
            return lhs.label.localizedCaseInsensitiveCompare(rhs.label) == .orderedAscending
        }
    }

    /// Resolves an exact saved-place alias or label (e.g. `"Home"`, `"my home"`, `"Work"`,
    /// or an exact favorite label / title / address).
    public static func exactMatch(for rawQuery: String, in places: [SavedPlace]) -> SavedPlace? {
        let trimmed = rawQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        let lower = trimmed.lowercased()

        if (lower == "home" || lower == "my home"),
           let home = places.first(where: { $0.kind.lowercased() == "home" }) {
            return home
        }
        if (lower == "work" || lower == "my work" || lower == "office"),
           let work = places.first(where: { $0.kind.lowercased() == "work" }) {
            return work
        }
        if let labelMatch = places.first(where: { $0.label.trimmingCharacters(in: .whitespacesAndNewlines).caseInsensitiveCompare(trimmed) == .orderedSame }) {
            return labelMatch
        }
        if let titleMatch = places.first(where: { !$0.locationTitle.isEmpty && $0.locationTitle.trimmingCharacters(in: .whitespacesAndNewlines).caseInsensitiveCompare(trimmed) == .orderedSame }) {
            return titleMatch
        }
        if let addrMatch = places.first(where: { !$0.address.isEmpty && $0.address.trimmingCharacters(in: .whitespacesAndNewlines).caseInsensitiveCompare(trimmed) == .orderedSame }) {
            return addrMatch
        }
        return nil
    }

    /// Returns saved places matching `rawQuery` (by label, kind alias, locationTitle, or address),
    /// ranked with exact matches first, then prefix matches, then substring matches.
    public static func matching(query rawQuery: String, in places: [SavedPlace], limit: Int = 5) -> [SavedPlace] {
        let trimmed = rawQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return Array(sortedForQuickPick(places).prefix(max(0, limit)))
        }
        let lower = trimmed.lowercased()

        struct Scored {
            let place: SavedPlace
            let score: Int
        }

        var scored: [Scored] = []
        for place in places {
            let label = place.label.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            let kind = place.kind.lowercased()
            let kindDisplay = kindLabel(kind).lowercased()
            let title = place.locationTitle.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            let addr = place.address.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()

            var aliases: [String] = [label, kind, kindDisplay]
            if kind == "home" { aliases.append("my home") }
            if kind == "work" { aliases.append(contentsOf: ["my work", "office"]) }
            if kind == "stay" { aliases.append("hotel") }
            if !title.isEmpty { aliases.append(title) }

            let rank: Int?
            if aliases.contains(lower) || (!addr.isEmpty && addr == lower) {
                rank = 0
            } else if aliases.contains(where: { $0.hasPrefix(lower) }) {
                rank = 1
            } else if aliases.contains(where: { $0.contains(lower) }) || (!addr.isEmpty && addr.contains(lower)) {
                rank = 2
            } else {
                rank = nil
            }

            if let rank {
                scored.append(Scored(place: place, score: rank))
            }
        }

        return scored
            .sorted { lhs, rhs in
                if lhs.score != rhs.score { return lhs.score < rhs.score }
                let lp = kindPriority(lhs.place.kind)
                let rp = kindPriority(rhs.place.kind)
                if lp != rp { return lp < rp }
                return lhs.place.label.localizedCaseInsensitiveCompare(rhs.place.label) == .orderedAscending
            }
            .prefix(max(0, limit))
            .map(\.place)
    }
}

import Foundation
import VesperClient

/// A saved geographic place or routing anchor (Home, Work, favorite, or dated hotel/trip stay).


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

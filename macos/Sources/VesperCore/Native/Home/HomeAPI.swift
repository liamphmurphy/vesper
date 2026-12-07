import Foundation
import VesperClient

/// Activity-adaptive lens on the native Vesper Home Screen (/home).
extension HomeLens {
    public var label: String {
        shWsHomeLensLabel(lens: rawValue)
    }
}


extension HomeActiveRun: Identifiable {
    public var id: String { chatId }
}


extension HomeRecentChat: Identifiable {
    public var id: String { chatId }
}

extension HomeAppSummary: Identifiable {
    public var id: String { slug }
}


public enum HomeAPI {
    public static func summary(lens: HomeLens = .all) -> APIRequest<HomeSummary> {
        APIRequest(
            method: "GET",
            template: "/home/summary",
            path: "/api/v1/home/summary",
            query: [URLQueryItem(name: "lens", value: lens.rawValue)],
            decode: .json
        )
    }

    public static func dismissCard(id: String) -> APIRequest<HomeDismissResponse> {
        APIRequest(
            method: "POST",
            template: "/home/cards/{id}/dismiss",
            path: shWsHomeDismissCardPath(id: id),
            decode: .json
        )
    }
}

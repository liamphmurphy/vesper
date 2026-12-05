import Foundation

/// Pure natural-language parser for point-to-point route queries in Map & Places
/// (e.g., "drive from Home to Guardian Games", "route from Portland to Seattle",
/// "directions to PDX airport", "Portland to Cannon Beach").
public enum MapRouteQueryParser: Sendable {
    public struct ParsedRouteQuery: Sendable, Equatable, Hashable {
        /// Optional origin text. `nil` means "use the user's current resolved anchor (Home / Hotel / Current Location)".
        public var originQuery: String?
        public var destinationQuery: String
        public var transportHint: MapPlacesNav.TransportMode?

        public init(
            originQuery: String?,
            destinationQuery: String,
            transportHint: MapPlacesNav.TransportMode? = nil
        ) {
            self.originQuery = originQuery
            self.destinationQuery = destinationQuery
            self.transportHint = transportHint
        }
    }

    public static func parse(_ raw: String) -> ParsedRouteQuery? {
        let trimmed = raw
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .trimmingCharacters(in: CharacterSet(charactersIn: "?!."))
        guard !trimmed.isEmpty else { return nil }

        let lower = trimmed.lowercased()
        let transportHint: MapPlacesNav.TransportMode? = {
            if lower.contains("walk") || lower.contains("on foot") {
                return .walking
            }
            if lower.contains("transit") || lower.contains("bus") || lower.contains("train") || lower.contains("subway") {
                return .transit
            }
            if lower.contains("drive") || lower.contains("driving") || lower.contains("car") {
                return .driving
            }
            return nil
        }()

        // 1. Explicit "from <origin> to <destination>" anywhere in the query.
        if let fromRange = lower.range(of: #"\bfrom\s+"#, options: .regularExpression) {
            let afterFrom = trimmed[fromRange.upperBound...]
            let afterFromLower = String(afterFrom).lowercased()
            if let toRange = afterFromLower.range(of: #"\s+to\s+"#, options: .regularExpression) {
                let originEnd = afterFrom.index(afterFrom.startIndex, offsetBy: afterFromLower.distance(from: afterFromLower.startIndex, to: toRange.lowerBound))
                let destStart = afterFrom.index(afterFrom.startIndex, offsetBy: afterFromLower.distance(from: afterFromLower.startIndex, to: toRange.upperBound))
                let origin = cleanEndpoint(String(afterFrom[..<originEnd]))
                let dest = cleanEndpoint(String(afterFrom[destStart...]))
                if !origin.isEmpty && !dest.isEmpty {
                    return ParsedRouteQuery(
                        originQuery: origin,
                        destinationQuery: dest,
                        transportHint: transportHint
                    )
                }
            }
        }

        // 2. Destination-only route intent: "directions to <dest>", "route to <dest>", "drive to <dest>", "how long to <dest>"
        let destOnlyPrefixes = [
            "directions to ",
            "driving directions to ",
            "walking directions to ",
            "transit directions to ",
            "route to ",
            "driving route to ",
            "drive to ",
            "walk to ",
            "navigate to ",
            "how long to ",
            "how far to ",
            "how to get to ",
        ]
        for prefix in destOnlyPrefixes {
            if lower.hasPrefix(prefix) {
                let dest = cleanEndpoint(String(trimmed.dropFirst(prefix.count)))
                if !dest.isEmpty {
                    return ParsedRouteQuery(
                        originQuery: nil,
                        destinationQuery: dest,
                        transportHint: transportHint
                    )
                }
            }
        }

        // 3. Direct "<origin> to <destination>" or "<origin> -> <destination>"
        for sep in [" -> ", " → ", " to "] {
            if let sepRange = lower.range(of: sep) {
                let lhsEnd = trimmed.index(trimmed.startIndex, offsetBy: lower.distance(from: lower.startIndex, to: sepRange.lowerBound))
                let rhsStart = trimmed.index(trimmed.startIndex, offsetBy: lower.distance(from: lower.startIndex, to: sepRange.upperBound))
                let lhsRaw = String(trimmed[..<lhsEnd])
                let rhsRaw = String(trimmed[rhsStart...])

                let origin = cleanLeadingIntent(lhsRaw)
                let dest = cleanEndpoint(rhsRaw)
                if !origin.isEmpty && !dest.isEmpty {
                    return ParsedRouteQuery(
                        originQuery: origin,
                        destinationQuery: dest,
                        transportHint: transportHint
                    )
                }
            }
        }

        return nil
    }

    private static func cleanLeadingIntent(_ raw: String) -> String {
        var s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        let prefixes = [
            "driving route between ",
            "route between ",
            "directions between ",
            "driving route ",
            "route ",
            "directions ",
            "drive ",
            "walk ",
            "transit ",
        ]
        let lower = s.lowercased()
        for p in prefixes where lower.hasPrefix(p) {
            s = String(s.dropFirst(p.count))
            break
        }
        return cleanEndpoint(s)
    }

    private static func cleanEndpoint(_ raw: String) -> String {
        raw.trimmingCharacters(in: .whitespacesAndNewlines)
            .trimmingCharacters(in: CharacterSet(charactersIn: "\"'?!.,"))
            .trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

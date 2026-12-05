import SwiftUI
import VesperCore

/// Inline chat approval card for persona calendar proposals (`create_event`, `update_event`),
/// displaying structured location metadata, a mini MapKit thumbnail when coordinates exist,
/// and direct Approve & Sync / Reject controls.
struct ChatCalendarProposalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let proposal: CalendarProposal
    var onChanged: (@MainActor () -> Void)? = nil

    @State private var busy = false
    @State private var errorMessage: String?

    private var summary: (title: String, detail: String) {
        CalendarLogic.proposalSummary(proposal)
    }

    private var locationTitle: String? {
        let s = proposal.payload["location_title"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return s.isEmpty ? nil : s
    }

    private var locationText: String? {
        let s = proposal.payload["location"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return s.isEmpty ? nil : s
    }

    private var locationCoords: (lat: Double, lng: Double)? {
        guard let lat = proposal.payload["location_lat"]?.doubleValue,
              let lng = proposal.payload["location_lng"]?.doubleValue
        else { return nil }
        return (lat, lng)
    }

    private var kindBadge: String {
        switch proposal.kind {
        case "create_event": return "PROPOSE EVENT"
        case "update_event": return "UPDATE LOCATION"
        case "delete_event": return "DELETE EVENT"
        default: return proposal.kind.uppercased()
        }
    }

    var body: some View {
        let accent = proposal.kind == "update_event"
            ? theme.swiftUIColor("pill-review-fg", fallback: .blue)
            : theme.swiftUIColor("pill-human-fg", fallback: .orange)

        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Text(kindBadge)
                    .font(.system(size: 10, weight: .bold))
                    .foregroundStyle(accent)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(accent.opacity(0.16), in: Capsule())

                Text(summary.title)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(theme.palette.text)
                    .lineLimit(1)

                Spacer()

                Text("Pending approval")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }

            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 5) {
                    if !summary.detail.isEmpty {
                        Text(summary.detail)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                            .lineLimit(2)
                    }

                    if locationTitle != nil || locationText != nil {
                        let primary = locationTitle ?? locationText ?? ""
                        HStack(spacing: 5) {
                            Image(systemName: "mappin.and.ellipse")
                                .font(.system(size: 10.5))
                                .foregroundStyle(accent)
                            Text(primary)
                                .font(.system(size: 11.5, weight: .semibold))
                                .foregroundStyle(theme.palette.text)
                                .lineLimit(1)
                            if let addr = locationText, addr != primary {
                                Text("· \(addr)")
                                    .font(.system(size: 11))
                                    .foregroundStyle(theme.palette.secondaryText)
                                    .lineLimit(1)
                            }
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 5)
                        .background(
                            theme.swiftUIColor("surface-sunken", fallback: theme.palette.background),
                            in: RoundedRectangle(cornerRadius: 6)
                        )
                    }

                    if !proposal.reason.isEmpty {
                        Text(proposal.reason)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.tertiaryText)
                            .lineLimit(2)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                if let coords = locationCoords {
                    EventMiniMapThumbnail(lat: coords.lat, lng: coords.lng, pinColor: accent)
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack(spacing: 8) {
                if let coords = locationCoords {
                    Button("Open in Apple Maps ↗") {
                        VesperMapKit.openInAppleMaps(
                            title: locationTitle ?? summary.title,
                            lat: coords.lat,
                            lng: coords.lng
                        )
                    }
                    .buttonStyle(.vesper())
                }

                Spacer()

                Button("Reject") {
                    Task { await decide(approve: false) }
                }
                .buttonStyle(.vesper())
                .disabled(busy)

                Button(proposal.kind == "update_event" ? "Apply Update" : "Approve & Sync") {
                    Task { await decide(approve: true) }
                }
                .buttonStyle(.vesper(.approve))
                .disabled(busy)
            }
        }
        .padding(12)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(accent.opacity(0.45), lineWidth: 1.2))
    }

    private func decide(approve: Bool) async {
        guard let client = context.store.client else { return }
        busy = true
        errorMessage = nil
        defer { busy = false }
        do {
            if approve {
                _ = try await client.send(CalendarAPI.approveProposal(id: proposal.id))
            } else {
                _ = try await client.send(CalendarAPI.rejectProposal(id: proposal.id))
            }
            onChanged?()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

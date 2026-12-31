import SwiftUI
import WidgetKit

@main
struct WispComplication: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: WispWatchSnapshot.widgetKind, provider: WispTimeline()) { entry in
            WispComplicationView(entry: entry)
        }
        .configurationDisplayName("Tasks")
        .description("Shows background task checks and decisions to review.")
        .supportedFamilies([.accessoryCircular, .accessoryRectangular, .accessoryInline])
    }
}

private struct WispEntry: TimelineEntry {
    let date: Date
    let status: WispWatchSnapshot?

    var currentStatus: WispWatchSnapshot? {
        guard let status, status.isCurrent(at: date) else { return nil }
        return status
    }

    var label: String {
        guard let status = currentStatus else { return "Open Tasks" }
        if status.needsYou > 0 { return "\(status.needsYou) need review" }
        if status.checking > 0 { return "\(status.checking) checking" }
        return "All caught up"
    }
}

private struct WispTimeline: TimelineProvider {
    func placeholder(in context: Context) -> WispEntry {
        WispEntry(date: .now, status: nil)
    }

    func getSnapshot(in context: Context, completion: @escaping (WispEntry) -> Void) {
        completion(WispEntry(date: .now, status: WispWatchSnapshot.read()))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<WispEntry>) -> Void) {
        let entry = WispEntry(date: .now, status: WispWatchSnapshot.read())
        var entries = [entry]
        if let status = entry.status, status.isCurrent(at: entry.date) {
            entries.append(WispEntry(date: status.expiresAt, status: nil))
        }
        completion(Timeline(entries: entries, policy: .never))
    }
}

private struct WispComplicationView: View {
    @Environment(\.widgetFamily) private var family
    let entry: WispEntry

    var body: some View {
        Group {
            switch family {
            case .accessoryCircular:
                VStack(spacing: 1) {
                    if let status = entry.currentStatus {
                        if status.needsYou > 0 {
                            Image(systemName: "hand.raised.fill")
                            Text(status.needsYou.formatted()).font(.caption2)
                        } else if status.checking > 0 {
                            Image(systemName: "sparkles")
                            Text(status.checking.formatted()).font(.caption2)
                        } else {
                            Image(systemName: "checkmark")
                        }
                    } else {
                        Image(systemName: "arrow.clockwise")
                    }
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(entry.label)
            case .accessoryRectangular:
                VStack(alignment: .leading) {
                    Label("Tasks", systemImage: "sparkles").font(.headline)
                    Text(entry.label).font(.caption)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            default:
                Label(entry.label, systemImage: "sparkles")
            }
        }
        .containerBackground(.clear, for: .widget)
    }
}

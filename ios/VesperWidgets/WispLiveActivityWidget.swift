import ActivityKit
import SwiftUI
import WidgetKit

struct WispLiveActivityWidget: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: WispActivityAttributes.self) { context in
            VStack(alignment: .leading, spacing: 5) {
                Label("Background Tasks", systemImage: "sparkles").font(.headline)
                Text(context.isStale ? "Open Vesper to refresh" : context.state.label)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding()
            .widgetURL(WispActivityAttributes.url)
        } dynamicIsland: { context in
            DynamicIsland {
                DynamicIslandExpandedRegion(.bottom) {
                    Label(context.isStale ? "Open Vesper to refresh" : context.state.label,
                          systemImage: "sparkles")
                }
            } compactLeading: {
                Image(systemName: "sparkles").accessibilityLabel("Background Tasks")
            } compactTrailing: {
                if context.isStale {
                    Image(systemName: "arrow.clockwise").accessibilityLabel("Status needs refresh")
                } else if context.state.needsYou > 0 {
                    Text(context.state.needsYou.formatted()).accessibilityLabel(context.state.label)
                } else {
                    Image(systemName: "ellipsis").accessibilityLabel(context.state.label)
                }
            } minimal: {
                Image(systemName: "sparkles").accessibilityLabel(context.isStale ? "Background Tasks" : context.state.label)
            }
            .widgetURL(WispActivityAttributes.url)
        }
    }
}

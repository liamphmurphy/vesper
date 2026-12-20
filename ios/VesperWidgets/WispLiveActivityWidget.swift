import ActivityKit
import SwiftUI
import WidgetKit

struct WispLiveActivityWidget: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: WispActivityAttributes.self) { context in
            VStack(alignment: .leading, spacing: 5) {
                Label("Wisps", systemImage: "flame.fill").font(.headline)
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
                          systemImage: "flame.fill")
                }
            } compactLeading: {
                Image(systemName: "flame.fill").accessibilityLabel("Wisps")
            } compactTrailing: {
                if context.isStale {
                    Image(systemName: "arrow.clockwise").accessibilityLabel("Status needs refresh")
                } else if context.state.needsYou > 0 {
                    Text(context.state.needsYou.formatted()).accessibilityLabel(context.state.label)
                } else {
                    Image(systemName: "ellipsis").accessibilityLabel(context.state.label)
                }
            } minimal: {
                Image(systemName: "flame.fill").accessibilityLabel(context.isStale ? "Wisps" : context.state.label)
            }
            .widgetURL(WispActivityAttributes.url)
        }
    }
}

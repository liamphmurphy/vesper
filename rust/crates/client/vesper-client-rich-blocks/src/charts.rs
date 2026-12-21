//! Chart, stats, and map rich blocks: `chart` (bar, stacked-bar, line, area, stacked-area,
//! scatter, histogram, heatmap, calendar-heatmap, radar, sparkline, waterfall, sankey), `stats`
//! (KPI stat tiles), and `map` (inline MapKit cards and live MapCanvas overlay specs).

mod chart;
pub mod everyday;
mod json;
mod map;
mod stats;
mod timeline_axis;

pub use chart::{
    RbChartAxis, RbChartCalendarDay, RbChartHeatmapData, RbChartHistogramBin, RbChartPoint,
    RbChartSankeyData, RbChartSankeyLink, RbChartSankeyNode, RbChartSeries, RbChartSpec,
    RbChartTable, RbChartType, RbChartWaterfallItem, RbChartWaterfallKind, parse_rb_chart,
    rb_chart_format_value, rb_compact_number, rb_nice_ticks, rb_with_unit,
};
pub use map::{
    RbMapCanvasOverlayPin, RbMapCanvasOverlayRoute, RbMapCanvasOverlaySpec,
    RbMapCanvasOverlayWaypoint, RbMapCoord, RbMapPin, RbMapRoute, RbMapSpec, parse_rb_map,
    parse_rb_map_canvas_overlay,
};
pub use stats::{RbStatsSpec, RbStatsTile, parse_rb_stats};
pub use timeline_axis::RbTimelineTick;

//! `pie` diagram parser and SVG renderer.

use std::collections::HashSet;
use std::f64::consts::PI;
use std::sync::LazyLock;

use regex::Regex;

use super::scan::{EmMermaidSource, keyword};
use super::svg::{
    FONT_SIZE, SvgBuilder, collapse, line_height, lines_width, svg_num, text_width, wrap_lines,
};
use super::{
    EmMermaidDrawing, EmMermaidError, EmMermaidPoint, EmMermaidRect, EmMermaidSize, EmMermaidTheme,
    MAX_ROWS,
};

static NUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^-?[0-9]+(\.[0-9]+)?$").expect("valid num regex"));

#[derive(Debug, Clone)]
pub struct PieSlice {
    pub label: String,
    pub value: f64,
}

#[derive(Debug, Clone, Default)]
pub struct MermaidPie {
    pub slices: Vec<PieSlice>,
    pub show_data: bool,
    pub title: Option<String>,
}

impl MermaidPie {
    const RADIUS: f64 = 150.0;
    const LEGEND_GAP: f64 = 32.0;
    const LEGEND_SWATCH: f64 = 14.0;
    const LEGEND_ROW_GAP: f64 = 8.0;
    const LEGEND_MAX_WIDTH: f64 = 260.0;

    pub fn parse(doc: &EmMermaidSource) -> Result<Self, EmMermaidError> {
        let mut p = Self {
            title: doc.title.clone(),
            ..Default::default()
        };
        let mut header = doc.header_rest.clone();
        if let Some(rest) = keyword(&header, "showData") {
            p.show_data = true;
            header = rest;
        }
        if let Some(rest) = keyword(&header, "title") {
            if !rest.is_empty() {
                p.title = Some(rest);
            }
        } else if !header.is_empty() {
            return Err(EmMermaidError::Syntax {
                line: doc.header_line,
                message: "expected showData or title after pie".into(),
            });
        }

        let mut seen: HashSet<String> = HashSet::new();
        let mut skipping_block = false;
        for line in &doc.lines {
            let t = line.text.as_str();
            if skipping_block {
                if t.contains('}') {
                    skipping_block = false;
                }
                continue;
            }
            if t.starts_with("accTitle") || t.starts_with("accDescr") {
                if t.contains('{') && !t.contains('}') {
                    skipping_block = true;
                }
                continue;
            }
            if let Some(rest) = keyword(t, "title") {
                if !rest.is_empty() {
                    p.title = Some(rest);
                }
                continue;
            }
            if keyword(t, "showData").is_some() {
                p.show_data = true;
                continue;
            }
            let slice = Self::parse_slice(t, line.number)?;
            if !seen.insert(slice.label.clone()) {
                continue;
            }
            if slice.value > 0.0 {
                p.slices.push(slice);
            }
        }
        if p.slices.len() > MAX_ROWS {
            return Err(EmMermaidError::TooLarge);
        }
        if p.slices.is_empty() {
            return Err(EmMermaidError::Syntax {
                line: doc.header_line,
                message: "the pie has no slices with a value above zero".into(),
            });
        }
        let mut indexed: Vec<(usize, PieSlice)> = p.slices.into_iter().enumerate().collect();
        indexed.sort_by(|a, b| {
            if a.1.value != b.1.value {
                b.1.value
                    .partial_cmp(&a.1.value)
                    .unwrap_or(std::cmp::Ordering::Equal)
            } else {
                a.0.cmp(&b.0)
            }
        });
        p.slices = indexed.into_iter().map(|(_, s)| s).collect();
        Ok(p)
    }

    fn parse_slice(t: &str, line: i64) -> Result<PieSlice, EmMermaidError> {
        let expected = || EmMermaidError::Syntax {
            line,
            message: "expected a slice like \"Label\" : 42".into(),
        };
        let mut chars = t.chars();
        let quote = chars.next().ok_or_else(expected)?;
        if quote != '"' && quote != '\'' {
            return Err(expected());
        }
        let rest_after_open = &t[quote.len_utf8()..];
        let close = rest_after_open.find(quote).ok_or_else(expected)?;
        let label = rest_after_open[..close].to_string();
        let mut rest = rest_after_open[close + quote.len_utf8()..].trim();
        rest = rest.strip_prefix(':').ok_or_else(expected)?.trim();
        if !NUM_RE.is_match(rest) {
            return Err(expected());
        }
        let value: f64 = rest.parse().map_err(|_| expected())?;
        if value < 0.0 {
            return Err(EmMermaidError::Syntax {
                line,
                message: format!(
                    "\"{label}\" has a negative value; pie slices must be zero or more"
                ),
            });
        }
        Ok(PieSlice { label, value })
    }

    pub fn draw(&self, theme: &EmMermaidTheme) -> EmMermaidDrawing {
        let r = Self::RADIUS;
        let total: f64 = self.slices.iter().map(|s| s.value).sum();
        let lh = line_height(FONT_SIZE);

        let legend: Vec<Vec<String>> = self
            .slices
            .iter()
            .map(|s| {
                let text = if self.show_data {
                    format!("{} [{}]", s.label, Self::format_value(s.value))
                } else {
                    s.label.clone()
                };
                wrap_lines(&[collapse(&text)], Self::LEGEND_MAX_WIDTH, FONT_SIZE, false)
            })
            .collect();
        let row_heights: Vec<f64> = legend
            .iter()
            .map(|ls| Self::LEGEND_SWATCH.max(lh * ls.len() as f64))
            .collect();
        let legend_height: f64 = row_heights.iter().sum::<f64>()
            + Self::LEGEND_ROW_GAP * (legend.len().saturating_sub(1) as f64);
        let legend_width = Self::LEGEND_SWATCH
            + 8.0
            + legend
                .iter()
                .map(|ls| lines_width(ls, FONT_SIZE, false))
                .fold(0.0, f64::max);
        let height = (2.0 * r).max(legend_height);
        let center = EmMermaidPoint {
            x: r,
            y: height / 2.0,
        };

        let mut svg = SvgBuilder::new(theme.clone());
        let size = svg.begin_diagram(
            EmMermaidSize {
                width: 2.0 * r + Self::LEGEND_GAP + legend_width,
                height,
            },
            self.title.as_deref(),
            16.0,
        );

        let mut angle = -PI / 2.0;
        let mut labels: Vec<(String, EmMermaidPoint, String)> = Vec::new();
        for (i, s) in self.slices.iter().enumerate() {
            let span = s.value / total * 2.0 * PI;
            let fill = theme.series_color(i as isize).to_string();
            if self.slices.len() == 1 {
                svg.add(
                    "circle",
                    &[
                        ("cx", Some(svg_num(center.x))),
                        ("cy", Some(svg_num(center.y))),
                        ("r", Some(svg_num(r))),
                        ("fill", Some(fill.clone())),
                    ],
                );
            } else {
                let a = Self::point(center, r, angle);
                let b = Self::point(center, r, angle + span);
                let large = if span > PI { 1 } else { 0 };
                let d = format!(
                    "M{},{} L{},{} A{},{} 0 {} 1 {},{} Z",
                    svg_num(center.x),
                    svg_num(center.y),
                    svg_num(a.x),
                    svg_num(a.y),
                    svg_num(r),
                    svg_num(r),
                    large,
                    svg_num(b.x),
                    svg_num(b.y)
                );
                svg.path(
                    &d,
                    &fill,
                    Some(&theme.background),
                    Some(2.0),
                    None,
                    None,
                    None,
                );
            }

            let percent = format!("{}%", (s.value / total * 100.0).round() as i64);
            let label_radius = r * 0.68;
            let room = if span >= PI {
                f64::INFINITY
            } else {
                2.0 * label_radius * (span / 2.0).sin()
            };
            let tw = text_width(&percent, FONT_SIZE, true, false);
            if room >= tw + 10.0 && r - label_radius >= lh / 2.0 + 4.0 {
                let at = if self.slices.len() == 1 {
                    center
                } else {
                    Self::point(center, label_radius, angle + span / 2.0)
                };
                labels.push((percent, at, theme.ink_on(&fill)));
            }
            angle += span;
        }
        for (text, p, color) in labels {
            svg.text(
                &text,
                p.x,
                p.y,
                "middle",
                FONT_SIZE,
                true,
                false,
                false,
                Some(&color),
            );
        }

        let left = 2.0 * r + Self::LEGEND_GAP;
        let mut y = (height - legend_height) / 2.0;
        for (i, lines) in legend.iter().enumerate() {
            let row_mid = y + row_heights[i] / 2.0;
            let swatch_top = if lines.len() > 1 {
                y + (lh - Self::LEGEND_SWATCH) / 2.0
            } else {
                row_mid - Self::LEGEND_SWATCH / 2.0
            };
            let fill = theme.series_color(i as isize).to_string();
            svg.rect(
                EmMermaidRect {
                    x: left,
                    y: swatch_top,
                    width: Self::LEGEND_SWATCH,
                    height: Self::LEGEND_SWATCH,
                },
                2.0,
                &fill,
                None,
                None,
                None,
                None,
            );
            svg.lines(
                lines,
                left + Self::LEGEND_SWATCH + 8.0,
                row_mid - lh * lines.len() as f64 / 2.0,
                "start",
                FONT_SIZE,
                false,
                None,
            );
            y += row_heights[i] + Self::LEGEND_ROW_GAP;
        }
        svg.end_diagram();

        EmMermaidDrawing {
            svg: svg.document(size, self.title.as_deref()),
            node_frames: Vec::new(),
            texts: svg.texts,
        }
    }

    fn point(c: EmMermaidPoint, r: f64, angle: f64) -> EmMermaidPoint {
        EmMermaidPoint {
            x: c.x + r * angle.cos(),
            y: c.y + r * angle.sin(),
        }
    }

    fn format_value(v: f64) -> String {
        if v == v.round() && v.abs() < 1e15 {
            (v as i64).to_string()
        } else {
            v.to_string()
        }
    }
}

//! What the estimate card derives from a parsed block: footer totals, which columns have data,
//! the figures' text, and the plain-markdown fallback.

use super::estimate::{RbEstimate, RbEstimateItem, RbEstimateRange, RbEstimateRisk};
use crate::numbers::{currency, whole};

/// Which optional columns have data in at least one row; the others are hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct RbEstimateColumns {
    pub agent_time: bool,
    pub tokens: bool,
    pub cost: bool,
    pub risk: bool,
    pub review: bool,
}

/// The footer row: each figure summed over the items that give it, None when none do.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbEstimateTotals {
    pub agent_minutes: Option<RbEstimateRange>,
    pub review_minutes: Option<RbEstimateRange>,
    pub tokens: Option<f64>,
    pub cost_usd: Option<f64>,
    /// The highest risk any item carries.
    pub risk: Option<RbEstimateRisk>,
    /// The sums some rows left out of, so the footer can mark them "≥" rather than pass a partial
    /// sum off as the whole. Risk is a maximum, not a sum, so it's never partial.
    pub partial: RbEstimateColumns,
}

#[uniffi::export]
impl RbEstimate {
    pub fn totals(&self) -> RbEstimateTotals {
        let sum_range = |pick: fn(&RbEstimateItem) -> Option<&RbEstimateRange>| {
            let ranges: Vec<&RbEstimateRange> = self.items.iter().filter_map(pick).collect();
            (!ranges.is_empty()).then(|| RbEstimateRange {
                low: ranges.iter().map(|r| r.low).sum(),
                high: ranges.iter().map(|r| r.high).sum(),
            })
        };
        let sum = |pick: fn(&RbEstimateItem) -> Option<f64>| {
            let values: Vec<f64> = self.items.iter().filter_map(pick).collect();
            (!values.is_empty()).then(|| values.iter().sum())
        };
        let partial = |given: fn(&RbEstimateItem) -> bool| {
            self.items.iter().any(given) && !self.items.iter().all(given)
        };
        RbEstimateTotals {
            agent_minutes: sum_range(|i| i.agent_minutes.as_ref()),
            review_minutes: sum_range(|i| i.review_minutes.as_ref()),
            tokens: sum(|i| i.tokens),
            cost_usd: sum(|i| i.cost_usd),
            risk: self
                .items
                .iter()
                .filter_map(|i| i.risk)
                .max_by_key(|r| risk_rank(*r)),
            partial: RbEstimateColumns {
                agent_time: partial(|i| i.agent_minutes.is_some()),
                tokens: partial(|i| i.tokens.is_some()),
                cost: partial(|i| i.cost_usd.is_some()),
                risk: false,
                review: partial(|i| i.review_minutes.is_some()),
            },
        }
    }

    pub fn columns(&self) -> RbEstimateColumns {
        let any = |given: fn(&RbEstimateItem) -> bool| self.items.iter().any(given);
        RbEstimateColumns {
            agent_time: any(|i| i.agent_minutes.is_some()),
            tokens: any(|i| i.tokens.is_some()),
            cost: any(|i| i.cost_usd.is_some()),
            risk: any(|i| i.risk.is_some()),
            review: any(|i| i.review_minutes.is_some()),
        }
    }

    pub fn markdown_fallback(&self) -> String {
        let cols = self.columns();
        let mut header = vec!["Task"];
        if cols.agent_time {
            header.push("Agent time");
        }
        if cols.tokens {
            header.push("Tokens");
        }
        if cols.cost {
            header.push("Cost");
        }
        if cols.risk {
            header.push("Risk");
        }
        if cols.review {
            header.push("Your review");
        }

        let row = |task: String,
                   agent: Option<&RbEstimateRange>,
                   tokens: Option<f64>,
                   cost: Option<f64>,
                   risk: Option<RbEstimateRisk>,
                   review: Option<&RbEstimateRange>,
                   partial: Option<RbEstimateColumns>| {
            let cell = |figure: Option<String>, is_partial: Option<bool>| {
                rb_estimate_total_text(figure, is_partial.unwrap_or(false)).unwrap_or_default()
            };
            let mut cells = vec![task];
            if cols.agent_time {
                cells.push(cell(
                    agent.map(rb_estimate_format_minutes_range),
                    partial.map(|p| p.agent_time),
                ));
            }
            if cols.tokens {
                cells.push(cell(
                    tokens.map(rb_estimate_format_tokens),
                    partial.map(|p| p.tokens),
                ));
            }
            if cols.cost {
                cells.push(cell(
                    cost.map(rb_estimate_format_cost),
                    partial.map(|p| p.cost),
                ));
            }
            if cols.risk {
                cells.push(risk.map(risk_label).unwrap_or_default().to_string());
            }
            if cols.review {
                cells.push(cell(
                    review.map(rb_estimate_format_minutes_range),
                    partial.map(|p| p.review),
                ));
            }
            format!("| {} |", cells.join(" | "))
        };

        let mut lines: Vec<String> = Vec::new();
        if let Some(title) = &self.title {
            lines.extend([format!("**{title}**"), String::new()]);
        }
        lines.push(format!("| {} |", header.join(" | ")));
        lines.push(format!("|{}", " --- |".repeat(header.len())));
        for item in &self.items {
            let mut task = table_cell(&item.task);
            if let Some(note) = &item.note {
                task.push_str(&format!(" _({})_", table_cell(note)));
            }
            lines.push(row(
                task,
                item.agent_minutes.as_ref(),
                item.tokens,
                item.cost_usd,
                item.risk,
                item.review_minutes.as_ref(),
                None,
            ));
        }
        let t = self.totals();
        lines.push(row(
            "**Total**".into(),
            t.agent_minutes.as_ref(),
            t.tokens,
            t.cost_usd,
            t.risk,
            t.review_minutes.as_ref(),
            Some(t.partial),
        ));
        if let Some(notes) = &self.notes {
            lines.extend([String::new(), notes.clone()]);
        }
        lines.join("\n")
    }
}

fn risk_rank(risk: RbEstimateRisk) -> u8 {
    match risk {
        RbEstimateRisk::Low => 0,
        RbEstimateRisk::Medium => 1,
        RbEstimateRisk::High => 2,
    }
}

fn risk_label(risk: RbEstimateRisk) -> &'static str {
    match risk {
        RbEstimateRisk::Low => "Low",
        RbEstimateRisk::Medium => "Medium",
        RbEstimateRisk::High => "High",
    }
}

/// "Low", "Medium", "High".
#[uniffi::export]
pub fn rb_estimate_risk_label(risk: RbEstimateRisk) -> String {
    risk_label(risk).into()
}

/// The tone name the card's palette reads: green, amber, red.
#[uniffi::export]
pub fn rb_estimate_risk_tone(risk: RbEstimateRisk) -> String {
    match risk {
        RbEstimateRisk::Low => "positive",
        RbEstimateRisk::Medium => "warning",
        RbEstimateRisk::High => "negative",
    }
    .into()
}

/// A markdown table cell: pipes escaped and line breaks flattened so the row stays one line.
pub(super) fn table_cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

/// A total as the footer shows it: "≥ $4.50" when some rows gave no figure.
#[uniffi::export]
pub fn rb_estimate_total_text(figure: Option<String>, partial: bool) -> Option<String> {
    figure.map(|f| if partial { format!("≥ {f}") } else { f })
}

/// One decimal place, dropped when it's zero ("1.2", "150").
fn one_decimal(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    if rounded == rounded.round() {
        whole(rounded).to_string()
    } else {
        format!("{rounded:.1}")
    }
}

/// "8 min", "8–12 min", "1 h 20 min", "2 h", "1–2 h", "45 min–1 h 30 min".
#[uniffi::export]
pub fn rb_estimate_format_minutes_range(range: &RbEstimateRange) -> String {
    let low = range.low.round();
    let high = range.high.round();
    if low == high {
        return rb_estimate_format_minutes(range.low);
    }
    if high < 60.0 {
        return format!("{}–{} min", whole(low), whole(high));
    }
    if low >= 60.0 {
        return format!("{}–{} h", one_decimal(low / 60.0), one_decimal(high / 60.0));
    }
    format!(
        "{}–{}",
        rb_estimate_format_minutes(low),
        rb_estimate_format_minutes(high)
    )
}

/// "8 min", "1 h 20 min", "2 h"; under half a minute reads "<1 min".
#[uniffi::export]
pub fn rb_estimate_format_minutes(minutes: f64) -> String {
    if minutes > 0.0 && minutes < 0.5 {
        return "<1 min".into();
    }
    let total = whole(minutes);
    if total < 60 {
        return format!("{total} min");
    }
    match total % 60 {
        0 => format!("{} h", total / 60),
        rest => format!("{} h {rest} min", total / 60),
    }
}

/// "850", "1.5k", "150k", "1.2M".
#[uniffi::export]
pub fn rb_estimate_format_tokens(tokens: f64) -> String {
    let compact = |scaled: f64, suffix: &str| {
        let text = if scaled < 10.0 {
            one_decimal(scaled)
        } else {
            whole(scaled).to_string()
        };
        format!("{text}{suffix}")
    };
    if tokens >= 999_500.0 {
        compact(tokens / 1_000_000.0, "M")
    } else if tokens >= 1000.0 {
        compact(tokens / 1000.0, "k")
    } else {
        whole(tokens).to_string()
    }
}

/// "$4.50", "$1,234.00"; a fraction of a cent reads "<$0.01".
#[uniffi::export]
pub fn rb_estimate_format_cost(usd: f64) -> String {
    if usd > 0.0 && usd < 0.005 {
        return "<$0.01".into();
    }
    currency(usd, "USD", 2)
}

#[cfg(test)]
mod tests {
    use super::super::parse_rb_estimate;
    use super::*;

    #[test]
    fn formats_figures_like_the_card() {
        let r = |low, high| RbEstimateRange { low, high };
        assert_eq!(rb_estimate_format_minutes_range(&r(8.0, 8.0)), "8 min");
        assert_eq!(rb_estimate_format_minutes_range(&r(8.0, 12.0)), "8–12 min");
        assert_eq!(
            rb_estimate_format_minutes_range(&r(80.0, 80.0)),
            "1 h 20 min"
        );
        assert_eq!(rb_estimate_format_minutes_range(&r(60.0, 120.0)), "1–2 h");
        assert_eq!(
            rb_estimate_format_minutes_range(&r(45.0, 90.0)),
            "45 min–1 h 30 min"
        );
        assert_eq!(rb_estimate_format_minutes(0.2), "<1 min");
        assert_eq!(rb_estimate_format_tokens(850.0), "850");
        assert_eq!(rb_estimate_format_tokens(1500.0), "1.5k");
        assert_eq!(rb_estimate_format_tokens(150_000.0), "150k");
        assert_eq!(rb_estimate_format_tokens(1_200_000.0), "1.2M");
        assert_eq!(rb_estimate_format_cost(4.5), "$4.50");
        assert_eq!(rb_estimate_format_cost(1234.0), "$1,234.00");
        assert_eq!(rb_estimate_format_cost(0.001), "<$0.01");
    }

    #[test]
    fn totals_mark_partial_columns_and_take_the_highest_risk() {
        let spec = parse_rb_estimate(
            r#"{"title":"Plan","items":[{"task":"A|b","agentMinutes":10,"costUsd":1.5,"risk":"low","note":"n"},{"task":"B","agentMinutes":[20,30],"risk":"high"}],"notes":"Done"}"#
                .into(),
        )
        .unwrap();
        let t = spec.totals();
        assert_eq!(
            t.agent_minutes,
            Some(RbEstimateRange {
                low: 30.0,
                high: 40.0
            })
        );
        assert_eq!(t.risk, Some(RbEstimateRisk::High));
        assert!(t.partial.cost && !t.partial.agent_time && !t.partial.risk);
        assert_eq!(
            spec.markdown_fallback(),
            "**Plan**\n\n| Task | Agent time | Cost | Risk |\n| --- | --- | --- | --- |\n| A\\|b _(n)_ | 10 min | $1.50 | Low |\n| B | 20–30 min |  | High |\n| **Total** | 30–40 min | ≥ $1.50 | High |\n\nDone"
        );
    }
}

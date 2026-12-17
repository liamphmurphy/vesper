use super::*;
use crate::shell::style as hig;
use gpui_kit_assets::IconName as Glyph;
use std::{cell::Cell, rc::Rc};

#[derive(IntoElement)]
struct TurnDetails {
    id: usize,
    still: bool,
    rows: Vec<(&'static str, String, bool)>,
    summary: String,
}

impl RenderOnce for TurnDetails {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let y = w
            .use_keyed_state(format!("turn-details-y-{}", self.id), cx, |_, _| {
                Rc::new(Cell::new(px(0.)))
            })
            .read(cx)
            .clone();
        let above = y.get() > w.viewport_size().height * 0.5;
        let id = self.id;
        let rows = self.rows;
        let trigger = Button::new(("turn-info", id))
            .small()
            .ghost()
            .rounded(px(6.))
            .text_color(rgb(hig::SOFT))
            .icon(Glyph::Info)
            .label("Details")
            .tooltip("Turn details")
            .accessibility_label(format!("Turn details · {}", self.summary))
            .debug_selector(move || format!("turn-info-{id}"))
            .child(
                canvas(move |b, _, _| y.set(b.center().y), |_, _, _, _| {})
                    .absolute()
                    .inset_0()
                    .size_full(),
            );
        bubble::popup(
            format!("turn-details-{id}"),
            above,
            trigger,
            self.still,
            move |state, _, _| {
                let mut list = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_2()
                    .px_2()
                    .pb_1()
                    .border_t_1()
                    .border_color(rgb(hig::LINE));
                for (label, value, mono) in rows {
                    let mut val = div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.5))
                        .text_color(rgb(TEXT));
                    if mono {
                        val = val.font_family("Menlo").text_size(px(12.));
                    }
                    list = list.child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_3()
                            .py(px(2.))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(64.))
                                    .text_size(px(12.))
                                    .text_color(rgb(hig::SOFT))
                                    .child(label),
                            )
                            .child(val.child(value)),
                    );
                }
                div()
                    .debug_selector(move || format!("turn-details-popup-{id}"))
                    .w(px(320.))
                    .child(bubble::header("Turn details", state))
                    .child(list)
            },
        )
    }
}

fn compact_tokens(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    if n < 10_000 {
        let k = (n as f64 / 100.0).round() / 10.0;
        let s = format!("{k:.1}");
        return format!("{}k", s.strip_suffix(".0").unwrap_or(&s));
    }
    format!("{}k", (n + 500) / 1_000)
}

fn environment_of(meta: &Value) -> &str {
    [
        &meta["execution_backend"],
        &meta["execution"]["backend"],
        &meta["backend"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|s| !s.is_empty())
    .unwrap_or("not recorded")
}

fn harness_label(raw: &str) -> String {
    vesper_client_chat::companion::activity::cc_comp_activity_harness_label(raw.trim().to_owned())
}

fn turn_summary(meta: &Value) -> String {
    let environment = environment_of(meta);
    let cap = meta["effective_auto_rollover_tokens"]
        .as_u64()
        .or_else(|| meta["context_window_tokens"].as_u64())
        .filter(|n| *n > 0);
    let context = meta["context_tokens"]
        .as_u64()
        .filter(|n| *n > 0)
        .map_or_else(
            || "context not recorded".into(),
            |n| match cap {
                Some(limit) => format!("{} / {}", compact_tokens(n), compact_tokens(limit)),
                None => format!("{} context", compact_tokens(n)),
            },
        );
    format!("{environment} · {context}")
}

fn turn_detail_rows(meta: &Value) -> Vec<(&'static str, String, bool)> {
    let mut rows = Vec::new();
    let mut engine = Vec::new();
    if let Some(h) = meta["harness"].as_str().filter(|s| !s.trim().is_empty()) {
        engine.push(harness_label(h));
    }
    if let Some(m) = meta["model"].as_str().filter(|s| !s.trim().is_empty()) {
        let model = match meta["effort"].as_str().filter(|s| !s.trim().is_empty()) {
            Some(e) => format!("{m} ({e})"),
            None => m.to_owned(),
        };
        engine.push(model);
    } else if let Some(e) = meta["effort"].as_str().filter(|s| !s.trim().is_empty()) {
        engine.push(e.to_owned());
    }
    if !engine.is_empty() {
        rows.push(("Harness", engine.join(" · "), false));
    }
    let mut git = Vec::new();
    if let Some(b) = meta["git_branch"].as_str().filter(|s| !s.trim().is_empty()) {
        git.push(b.to_owned());
    }
    if let Some(sha) = meta["git_commit_sha"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        git.push(sha.chars().take(7).collect());
    }
    if !git.is_empty() {
        rows.push(("Branch", git.join(" · "), true));
    }
    let tokens = [
        ("input_tokens", "In"),
        ("output_tokens", "Out"),
        ("cached_input_tokens", "Cached"),
    ]
    .into_iter()
    .map(|(key, label)| {
        let val = meta[key]
            .as_u64()
            .map_or_else(|| "unknown".into(), compact_tokens);
        format!("{label} {val}")
    })
    .collect::<Vec<_>>()
    .join(" · ");
    rows.push(("Tokens", tokens, true));
    let mut cost_line = Vec::new();
    if let Some(cost) = meta["cost_usd"].as_f64() {
        cost_line.push(format!("${cost:.4}"));
    }
    let env = environment_of(meta);
    if env != "not recorded" {
        cost_line.push(env.to_owned());
    }
    if !cost_line.is_empty() {
        rows.push(("Run", cost_line.join(" · "), true));
    }
    rows
}

fn turn_details_summary(rows: &[(&'static str, String, bool)]) -> String {
    rows.iter()
        .map(|(k, v, _)| format!("{k} {v}"))
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
#[test]
fn reply_summary_requires_turn_specific_usage() {
    assert_eq!(
        turn_summary(&serde_json::json!({"execution_backend":"contained","context_tokens":1700})),
        "contained · 1.7k context"
    );
    assert_eq!(
        turn_summary(&serde_json::json!({
            "execution_backend": "contained",
            "context_tokens": 38_000,
            "effective_auto_rollover_tokens": 200_000
        })),
        "contained · 38k / 200k"
    );
    assert_eq!(
        turn_summary(&serde_json::json!({"input_tokens":3000})),
        "not recorded · context not recorded"
    );
}

#[cfg(test)]
#[test]
fn turn_detail_rows_normalize_every_harness_and_format_fields() {
    for (raw, expected) in [
        ("claude-code", "Claude Code"),
        ("codex", "Codex"),
        ("antigravity", "Antigravity"),
        ("local", "Local"),
    ] {
        let rows = turn_detail_rows(&serde_json::json!({
            "harness": raw,
            "model": "test-model",
            "effort": "high",
            "git_branch": "feat/turn-output",
            "git_commit_sha": "6040eaac123456",
            "input_tokens": 31_200,
            "output_tokens": 2_100,
            "cached_input_tokens": 24_800,
            "cost_usd": 0.0412,
            "execution_backend": "contained"
        }));
        assert_eq!(rows[0].0, "Harness");
        assert_eq!(rows[0].1, format!("{expected} · test-model (high)"));
        assert_eq!(
            rows[1],
            ("Branch", "feat/turn-output · 6040eaa".into(), true)
        );
        assert_eq!(
            rows[2],
            ("Tokens", "In 31k · Out 2.1k · Cached 25k".into(), true)
        );
        assert_eq!(rows[3], ("Run", "$0.0412 · contained".into(), true));
    }
}

pub(super) fn message(
    id: usize,
    author: &str,
    body: &str,
    live: Option<rich::Live>,
    meta: &Value,
    appearance: hub::Appearance,
    log: Div,
) -> impl IntoElement + use<> {
    let streaming = live.is_some();
    let still = appearance.still || live.as_ref().is_some_and(|v| v.still);
    let avatar = character::avatar(
        id,
        author,
        meta,
        live.as_ref().is_some_and(|v| v.writing && !v.still),
        appearance.diameter(),
    );
    let mut name = div()
        .font_weight(FontWeight::SEMIBOLD)
        .mb(px(7.))
        .flex()
        .items_center()
        .gap_2()
        .flex_wrap()
        .child(author.to_owned())
        .when_some(
            meta["created_at"]
                .as_str()
                .filter(|_| !streaming)
                .and_then(|t| t.parse::<jiff::Timestamp>().ok()),
            |v, t| {
                let local = t.to_zoned(jiff::tz::TimeZone::system());
                let fmt = if local.date() == jiff::Zoned::now().date() {
                    "%-I:%M %p"
                } else {
                    "%b %-d"
                };
                v.child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(rgb(hig::SOFT))
                        .child(format!("· {}", local.strftime(fmt))),
                )
            },
        );
    name = name
        .when(streaming && meta["execution_backend"].is_string(), |v| {
            v.child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(rgb(hig::SOFT))
                    .child(format!("· {}", turn_summary(meta))),
            )
        })
        .when(!streaming && meta["role"] == "assistant", |v| {
            let rows = turn_detail_rows(meta);
            let summary = turn_details_summary(&rows);
            v.child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(rgb(hig::SOFT))
                    .child(format!("· {}", turn_summary(meta))),
            )
            .child(div().ml_auto().child(TurnDetails {
                id,
                still,
                rows,
                summary,
            }))
        });
    let text = div()
        .debug_selector(|| format!("body-{id}"))
        .child(rich::message_body(id, body, live));
    let reading_scale = appearance.content_scale();
    let row = div()
        .flex()
        .gap(px(10.))
        .w_full()
        .max_w(px(appearance.column()))
        .text_size(px(reading_scale
            * match appearance.font {
                1 => 13.,
                2 => 17.,
                _ => 15.,
            }));
    let row = if author == "You" {
        row.justify_end().child(
            div()
                .min_w_0()
                .max_w(px(490.))
                .px_4()
                .py(px(9.))
                .rounded(px(16.))
                .rounded_br(px(4.))
                .bg(rgb(hig::SELECTED))
                .when(appearance.contrast, |v| {
                    v.border_1()
                        .border_color(rgb(hig::BLUE))
                        .font_weight(FontWeight::MEDIUM)
                })
                .child(text),
        )
    } else {
        row.child(avatar).child(
            div()
                .flex_1()
                .min_w_0()
                .child(name.text_size(px(14.)))
                .child(text)
                .child(log),
        )
    };
    div().w_full().mb_1().flex().justify_center().child(row)
}

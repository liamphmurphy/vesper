use super::*;
use crate::shell::style as hig;

pub(super) fn compact_tokens(n: u64) -> String {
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

pub(super) fn environment_of(meta: &Value) -> &str {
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

pub(super) fn turn_summary(meta: &Value) -> String {
    let environment = environment_of(meta);
    let context = meta["context_tokens"]
        .as_u64()
        .filter(|n| *n > 0)
        .map_or_else(|| "not recorded".into(), |n| format!("{n} tokens"));
    format!("Execution {environment} · Context {context}")
}

pub(super) fn turn_details(meta: &Value) -> String {
    let mut facts = Vec::new();
    for key in ["harness", "model", "effort", "git_branch", "git_commit_sha"] {
        if let Some(value) = meta[key].as_str().filter(|s| !s.is_empty()) {
            facts.push(value.to_owned());
        }
    }
    for (key, label) in [
        ("input_tokens", "Input"),
        ("output_tokens", "Output"),
        ("cached_input_tokens", "Cached"),
    ] {
        let value = meta[key]
            .as_u64()
            .map_or_else(|| "unknown".into(), |v| format!("{v} tokens"));
        facts.push(format!("{label} {value}"));
    }
    if let Some(cost) = meta["cost_usd"].as_f64() {
        facts.push(format!("${cost:.4}"));
    }
    facts.join(" · ")
}

/// Structured key-value rows for the assistant turn details card.
pub(super) fn turn_detail_rows(meta: &Value) -> Vec<(&'static str, String, bool)> {
    let mut rows = Vec::new();
    let mut engine = Vec::new();
    if let Some(h) = meta["harness"].as_str().filter(|s| !s.trim().is_empty()) {
        engine.push(
            vesper_client_chat::companion::activity::cc_comp_activity_harness_label(
                h.trim().to_owned(),
            ),
        );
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
    let cap = meta["effective_auto_rollover_tokens"]
        .as_u64()
        .or_else(|| meta["context_window_tokens"].as_u64())
        .filter(|n| *n > 0);
    let context = meta["context_tokens"]
        .as_u64()
        .filter(|n| *n > 0)
        .map_or_else(
            || "not recorded".into(),
            |n| match cap {
                Some(limit) => format!("{} / {}", compact_tokens(n), compact_tokens(limit)),
                None => format!("{} tokens", compact_tokens(n)),
            },
        );
    rows.push((
        "Context",
        format!("{} · {context}", environment_of(meta)),
        true,
    ));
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
    if let Some(cost) = meta["cost_usd"].as_f64() {
        rows.push(("Cost", format!("${cost:.4}"), true));
    }
    if let Some(time) = meta["created_at"]
        .as_str()
        .and_then(|s| s.parse::<jiff::Timestamp>().ok())
    {
        let local = time.to_zoned(jiff::tz::TimeZone::system());
        rows.push((
            "Time",
            local.strftime("%b %-d, %Y · %-I:%M %p").to_string(),
            false,
        ));
    }
    rows
}

#[cfg(test)]
#[test]
fn reply_summary_requires_turn_specific_usage() {
    assert_eq!(
        turn_summary(&serde_json::json!({"execution_backend":"contained","context_tokens":1700})),
        "Execution contained · Context 1700 tokens"
    );
    assert_eq!(
        turn_summary(&serde_json::json!({"input_tokens":3000})),
        "Execution not recorded · Context not recorded"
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
            "created_at": "2026-04-21T17:15:00Z",
            "model": "test-model",
            "effort": "high",
            "git_branch": "feat/turn-output",
            "git_commit_sha": "6040eaac123456",
            "context_tokens": 38_000,
            "effective_auto_rollover_tokens": 200_000,
            "input_tokens": 31_200,
            "output_tokens": 2_100,
            "cached_input_tokens": 24_800,
            "cost_usd": 0.0412,
            "execution_backend": "contained"
        }));
        assert_eq!(
            rows[0],
            ("Harness", format!("{expected} · test-model (high)"), false)
        );
        assert_eq!(
            rows[1],
            ("Branch", "feat/turn-output · 6040eaa".into(), true)
        );
        assert_eq!(rows[2], ("Context", "contained · 38k / 200k".into(), true));
        assert_eq!(
            rows[3],
            ("Tokens", "In 31k · Out 2.1k · Cached 25k".into(), true)
        );
        assert_eq!(rows[4], ("Cost", "$0.0412".into(), true));
        assert_eq!(rows[5].0, "Time");
        assert!(rows[5].1.contains("2026"));
    }
}

pub(super) struct MessageChrome {
    pub log: Div,
    pub details: Option<Button>,
    pub fade: bool,
    pub personal: bool,
    /// How far below the row top the live text sat, while its header settles.
    pub settling: Option<Pixels>,
}

/// How long a settled reply's header takes to shrink from the live header.
pub(super) const SETTLE: std::time::Duration = std::time::Duration::from_millis(220);

pub(super) fn message(
    id: usize,
    author: &str,
    body: &str,
    live: Option<rich::Live>,
    meta: &Value,
    appearance: hub::Appearance,
    MessageChrome {
        log,
        details,
        fade,
        personal,
        settling,
    }: MessageChrome,
) -> impl IntoElement + use<> {
    let streaming = live.is_some();
    let has_header = live.as_ref().is_some_and(|v| v.has_header);
    let probe = live
        .as_ref()
        .filter(|v| v.has_header)
        .and_then(|v| v.cards.clone());
    let diameter = if personal && appearance.avatar == 0 {
        24.
    } else {
        appearance.diameter()
    };
    let avatar = character::avatar(id, author, meta, diameter);
    let avatar = if fade {
        let color = character::orbit_color(&meta["persona"], appearance.contrast);
        div()
            .relative()
            .flex_none()
            .size(px(diameter))
            .child(avatar)
            .child(
                div()
                    .absolute()
                    .inset(px(-4.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(color))
                    .with_animation(
                        ("orbit-complete", id),
                        Animation::new(std::time::Duration::from_millis(380)),
                        |v, t| v.opacity(0.38 * (1. - t)),
                    ),
            )
            .into_any_element()
    } else {
        avatar
    };
    let mut avatar = Some(avatar);
    let name = div()
        .font_weight(FontWeight::SEMIBOLD)
        .mb(px(if personal { 14. } else { 7. }))
        .flex()
        .items_center()
        .gap_2()
        .flex_wrap()
        .when(personal, |v| v.child(avatar.take().unwrap()))
        .child(author.to_owned())
        .when_some(
            meta["created_at"]
                .as_str()
                .filter(|_| !streaming && !personal)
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
                        .child(local.strftime(fmt).to_string()),
                )
            },
        );
    let name = name.when_some(details, |v, b| {
        if personal {
            return v.child(reply_actions::reveal_action(b));
        }
        let environment = environment_of(meta);
        v.when(environment != "not recorded", |v| {
            v.child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::NORMAL)
                    .text_color(rgb(hig::SOFT))
                    .child(environment.to_owned()),
            )
        })
        .when_some(
            meta["context_tokens"].as_u64().filter(|n| *n > 0),
            |v, t| {
                v.child(
                    div()
                        .text_xs()
                        .text_color(rgb(hig::SOFT))
                        .font_weight(FontWeight::NORMAL)
                        .child(format!("{} tokens", compact_tokens(t))),
                )
            },
        )
        .child(b)
    });
    let text = div()
        .debug_selector(|| format!("body-{id}"))
        .relative()
        .child(rich::message_body(id, body, live))
        .children(probe.map(|cards| {
            canvas(
                move |bounds, _, cx| cards.read(cx).measure_header(None, Some(bounds.origin.y)),
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
        }));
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
                .max_w(px(if personal { 451. } else { 490. }))
                .px_4()
                .py(px(9.))
                .rounded(px(16.))
                .when(!personal, |v| v.rounded_br(px(4.)))
                .bg(rgb(if personal { hig::RAISED } else { hig::SELECTED }))
                .when(appearance.contrast, |v| {
                    v.border_1()
                        .border_color(rgb(hig::BLUE))
                        .font_weight(FontWeight::MEDIUM)
                })
                .child(text),
        )
    } else {
        row.when(!has_header, |v| v.children(avatar))
            // The live header replaces the avatar. Keep its column, so the
            // saved reply lands on the same lines instead of re-wrapping.
            .when(has_header, |v| {
                v.pt_3().when(!personal, |v| v.pl(px(diameter + 10.)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(!has_header, |v| {
                        let name = name.text_size(px(14.));
                        // The reply that just settled starts as far down as
                        // its live text did, then its header area shrinks.
                        v.child(match settling {
                            Some(inset) => div()
                                .min_h(inset)
                                .child(name)
                                .with_animation(
                                    ("settle-header", id),
                                    Animation::new(SETTLE).with_easing(ease_out_quint()),
                                    move |v, t| v.min_h(inset * (1. - t)),
                                )
                                .into_any_element(),
                            None => name.into_any_element(),
                        })
                    })
                    .child(text)
                    .child(log),
            )
    };
    div().w_full().mb_1().flex().justify_center().child(row)
}

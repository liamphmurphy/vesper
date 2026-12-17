use super::*;
use crate::shell::style as hig;

#[derive(IntoElement)]
struct TurnDetails(usize, String);
impl RenderOnce for TurnDetails {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let open = w.use_keyed_state(("turn-details", self.0), cx, |_, _| false);
        let shown = *open.read(cx);
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .items_start()
            .child(
                Button::new(("turn-info", self.0))
                    .ghost()
                    .small()
                    .label(if shown {
                        "Hide details"
                    } else {
                        "Turn details"
                    })
                    .accessibility_label(self.1.clone())
                    .on_click(move |_, w, cx| {
                        open.update(cx, |v, _| *v = !*v);
                        w.refresh();
                    }),
            )
            .when(shown, |v| {
                v.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .font_weight(FontWeight::NORMAL)
                        .child(self.1),
                )
            })
    }
}
fn turn_details(meta: &Value) -> String {
    let mut facts = Vec::new();
    for key in ["harness", "model", "effort", "git_branch", "git_commit_sha"] {
        if let Some(value) = meta[key].as_str().filter(|s| !s.is_empty()) {
            facts.push(value.to_owned());
        }
    }
    let backend = meta["execution"]["backend"]
        .as_str()
        .or_else(|| meta["backend"].as_str())
        .unwrap_or("unknown");
    facts.push(format!("Execution {backend}"));
    for (key, label) in [
        ("input_tokens", "Input"),
        ("output_tokens", "Output"),
        ("cached_input_tokens", "Cached"),
        ("context_tokens", "Context"),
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

pub(super) fn message(
    id: usize,
    author: &str,
    body: &str,
    streaming: bool,
    meta: &Value,
    appearance: hub::Appearance,
    log: Div,
) -> impl IntoElement + use<> {
    let avatar = character::avatar(
        id,
        author,
        meta,
        streaming && !appearance.still,
        appearance.diameter(),
    );
    let name = div()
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
                        .text_xs()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(rgb(style::SOFT))
                        .child(local.strftime(fmt).to_string()),
                )
            },
        );
    let name = name.when(!streaming && meta["role"] == "assistant", |v| {
        v.child(TurnDetails(id, turn_details(meta)))
    });
    let text = div()
        .debug_selector(|| format!("body-{id}"))
        .child(rich::body(id, body, streaming));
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

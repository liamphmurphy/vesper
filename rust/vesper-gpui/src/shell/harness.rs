use super::*;
mod character;

use gpui_base::Popover;
use std::time::Duration;
use vesper_client_chat::chat::composer_modes::{
    CcChatHarnessActivityInput as Activity, CcChatRailUsageRow as Row, CcChatUsageTone as Tone,
    cc_chat_harness_usage_compact_badge as compact_badge,
    cc_chat_harness_usage_rail_rows as usage_rows,
};
use vesper_transport::Method;

#[derive(Default)]
pub(super) struct Usage {
    activities: Vec<Activity>,
    pub(super) open: bool,
    expanded: Option<String>,
    loading: bool,
    refresh_pending: bool,
    failed: bool,
    poll: Option<Task<()>>,
}

impl Usage {
    fn active(&self, preferred: Option<&str>) -> Option<&Activity> {
        self.activities
            .iter()
            .find(|a| Some(a.harness.as_str()) == preferred)
            .or_else(|| self.activities.iter().find(|a| a.connected))
            .or_else(|| self.activities.first())
    }

    fn displayed(&self) -> impl Iterator<Item = &Activity> {
        let connected = self.activities.iter().any(|a| a.connected);
        self.activities
            .iter()
            .filter(move |a| !connected || a.connected)
    }

    fn initial_expansion(&self, preferred: Option<&str>) -> Option<String> {
        self.displayed()
            .find(|a| Some(a.harness.as_str()) == preferred)
            .or_else(|| self.displayed().next())
            .map(|a| a.harness.clone())
    }

    fn receive(&mut self, data: Result<Value, &'static str>) -> Duration {
        self.loading = false;
        #[derive(serde::Deserialize)]
        struct Dock {
            harnesses: Vec<Activity>,
        }
        let dock = data
            .ok()
            .and_then(|value| serde_json::from_value::<Dock>(value).ok());
        self.failed = dock.is_none();
        self.activities = dock.map(|d| d.harnesses).unwrap_or_default();
        // The dock read can queue an asynchronous probe. Pick up its result promptly.
        Duration::from_secs(if self.activities.iter().any(|a| a.usage_checking) {
            5
        } else if self.open || self.activities.iter().any(|a| a.running > 0) {
            10
        } else {
            30
        })
    }
}

impl Workspace {
    pub(super) fn harness_character(
        &self,
        slot: &'static str,
        harness: &str,
        size: f32,
        working: bool,
    ) -> impl IntoElement + use<> {
        character::Character {
            slot,
            harness: harness.into(),
            size,
            working: working
                || self
                    .usage
                    .activities
                    .iter()
                    .any(|a| a.harness == harness && a.running > 0),
            still: self.hub.appearance.still,
        }
    }

    pub(super) fn refresh_usage(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.desktop.expired || self.client.is_none() {
            return;
        }
        if self.usage.loading {
            // A turn can finish while a read of its running state is in flight.
            self.usage.refresh_pending = true;
            return;
        }
        self.usage.poll = None;
        self.usage.loading = true;
        self.request(
            Method::GET,
            "/api/v1/persona-dock".into(),
            None,
            w,
            cx,
            |s, data, w, cx| {
                let was_empty = s.usage.activities.is_empty();
                let delay = s.usage.receive(data);
                if s.usage.open
                    && (was_empty
                        || s.usage
                            .expanded
                            .as_ref()
                            .is_some_and(|id| !s.usage.displayed().any(|a| &a.harness == id)))
                {
                    s.usage.expanded = s.usage.initial_expansion(s.active_harness());
                }
                if std::mem::take(&mut s.usage.refresh_pending) {
                    s.refresh_usage(w, cx);
                    return;
                }
                s.usage.poll = Some(cx.spawn_in(w, async move |view, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = view.update_in(cx, |s, w, cx| s.refresh_usage(w, cx));
                }));
            },
        );
    }

    pub(super) fn usage_button(&self, viewport: Size<Pixels>, cx: &Context<Self>) -> Popover {
        let narrow = viewport.width < px(680.);
        let usage = &self.usage;
        let preferred = self.active_harness();
        let active = usage.active(preferred);
        let harness = active.map(|a| a.harness.as_str()).or(preferred);
        let busy = self.pages[self.composer_page()]
            .session
            .as_ref()
            .is_some_and(|s| s.busy);
        let badge = active
            .map(|a| compact_badge(a.clone()))
            .unwrap_or_else(|| "Usage".into());
        let title = match active {
            Some(a) => format!("Harness usage · {} · {badge}", a.label),
            None if usage.failed => "Harness usage unavailable".into(),
            None => "Harness usage".into(),
        };
        let atm = super::palette::atmosphere(self.hub.appearance.contrast);
        let trigger = bubble::pill("harness-usage")
            .debug_selector(|| "usage-trigger".into())
            .accessibility_label(title.clone())
            .tooltip(title)
            .h(px(28.))
            .rounded(px(8.))
            .bg(if usage.open {
                atm.frosted_pill()
            } else {
                atm.frosted_bg()
            })
            .border_1()
            .border_color(atm.frosted_border())
            .when_some(harness, |b, h| {
                b.child(self.harness_character("usage", h, 20., busy))
            })
            .when(harness.is_none() || !narrow, |b| {
                b.child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(gpui::rgb(if usage.open {
                            atm.frame_text
                        } else {
                            atm.frame_secondary
                        }))
                        .child(badge),
                )
            });
        let still = self.hub.appearance.still || cx.reduce_motion();
        let popup = |body: Div| {
            bubble::popup(
                "harness-popover",
                false,
                trigger,
                still,
                move |state, _, _| {
                    div()
                        .w(px(294.))
                        .child(bubble::header("Harness usage", state))
                        .child(
                            body.id("usage-details")
                                .max_h((viewport.height - px(136.)).clamp(px(120.), px(520.)))
                                .overflow_y_scroll(),
                        )
                },
            )
            .open(usage.open)
            .on_open_change(cx.listener(|s, open: &bool, w, cx| {
                s.usage.open = *open;
                if *open {
                    s.usage.expanded = s.usage.initial_expansion(s.active_harness());
                    s.refresh_usage(w, cx);
                }
                cx.notify();
            }))
        };
        if !usage.open {
            return popup(div());
        }
        let now = jiff::Timestamp::now().as_second() as f64;
        let mut body = div();
        if usage.activities.is_empty() {
            body = body.child(div().text_color(rgb(MUTED)).child(if usage.loading {
                "Checking usage…"
            } else if usage.failed {
                "Usage unavailable. Reopen to retry."
            } else {
                "No harness activity reported yet."
            }));
        }
        for (i, a) in usage.displayed().enumerate() {
            // The plan lives in the header, so rows only need reset information.
            let mut activity = a.clone();
            let plan = activity.plan.take().filter(|p| !p.is_empty()).map(|mut p| {
                if let Some(initial) = p.get_mut(..1) {
                    initial.make_ascii_uppercase();
                }
                p
            });
            let current = Some(a.harness.as_str()) == harness;
            let expanded = usage.expanded.as_ref() == Some(&a.harness);
            let id = a.harness.clone();
            let name = id.clone();
            let header = Button::new(("harness-detail", i))
                .small()
                .ghost()
                .rounded(px(8.))
                .w_full()
                .h(px(36.))
                .px_2()
                .justify_start()
                .debug_selector(move || format!("harness-row-{name}"))
                .accessibility_label(format!("{} usage · {}", a.label, compact_badge(a.clone())))
                .when(current, |b| {
                    b.border_l_2()
                        .border_color(rgb(style::BLUE))
                        .bg(rgb(style::HOVER))
                })
                .child(self.harness_character("details", &a.harness, 22., false))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .truncate()
                        .child(a.label.clone()),
                )
                .when_some(plan, |v, p| {
                    v.child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(rgb(style::SOFT))
                            .child(p),
                    )
                })
                .child(div().flex_1())
                .when(a.running > 0 && expanded, |b| {
                    b.child(style::status_dot_label(
                        style::GREEN,
                        format!("{} active", a.running),
                    ))
                })
                .when(!expanded, |b| {
                    b.child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(MUTED))
                            .child(compact_badge(a.clone())),
                    )
                })
                .child(style::icon(
                    if expanded {
                        gpui_kit_assets::IconName::ChevronUp
                    } else {
                        gpui_kit_assets::IconName::ChevronDown
                    },
                    style::SOFT,
                    13.,
                ))
                .on_click(cx.listener(move |ws, _, _, cx| {
                    ws.usage.expanded = (!expanded).then(|| id.clone());
                    cx.notify();
                }));
            let mut section = div()
                .flex()
                .flex_col()
                .when(i > 0, |v| {
                    v.pt_1().mt_1().border_t_1().border_color(rgb(style::LINE))
                })
                .child(header);
            if expanded {
                section = section.child(
                    div()
                        .flex()
                        .flex_col()
                        .px_2()
                        .pt_1()
                        .pb_2()
                        .gap(px(8.))
                        .children(
                            usage_rows(activity, now)
                                .into_iter()
                                .map(|row| usage_row(row, still)),
                        ),
                );
            }
            body = body.child(section);
        }
        popup(body)
    }
}

fn usage_row(row: Row, still: bool) -> Div {
    let tint = match row.tone {
        Tone::Normal => style::BLUE,
        Tone::Warn => style::ORANGE,
        Tone::Limited => style::RED,
    };
    let row_id = row.id.clone();
    let meta_id = row.id.clone();
    let value_id = row.id.clone();
    let track = div().h(px(3.5)).rounded_full().overflow_hidden();
    let track = match row.fraction {
        Some(f) => {
            let bar = div().h_full().rounded_full().bg(rgb(tint));
            let fill = if still {
                bar.w(relative(f as f32)).into_any_element()
            } else {
                bar.with_animation(
                    row.id,
                    Animation::new(Duration::from_millis(280)).with_easing(style::ease_out_cubic),
                    move |el, t| el.w(relative(f as f32 * t)),
                )
                .into_any_element()
            };
            track.bg(rgb(style::LINE)).child(fill)
        }
        None => track
            .flex()
            .gap(px(5.))
            .children((0..40).map(|_| div().flex_none().h_full().w(px(2.)).bg(rgb(style::SOFT)))),
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .text_xs()
        .debug_selector(move || format!("usage-row-{row_id}"))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(if row.unavailable {
                            "Status".into()
                        } else {
                            row.title
                        }),
                )
                .when_some(row.meta, |v, meta| {
                    v.child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .debug_selector(move || format!("usage-meta-{meta_id}"))
                            .text_color(rgb(MUTED))
                            .text_size(px(12.))
                            .children(meta),
                    )
                })
                .child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .debug_selector(move || format!("usage-value-{value_id}"))
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(row.tone != Tone::Normal, |v| v.text_color(rgb(tint)))
                        .child(row.value),
                ),
        )
        .child(track)
        .when_some(row.sub, |v, text| {
            v.child(div().text_color(rgb(MUTED)).child(text))
        })
}

#[cfg(test)]
mod tests;

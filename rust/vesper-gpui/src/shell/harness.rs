use super::*;
mod character;

use gpui_component::popover::Popover;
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
                let delay = s.usage.receive(data);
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
        let narrow = viewport.width < px(840.);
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
        let trigger = Button::new("harness-usage")
            .debug_selector(|| "usage-trigger".into())
            .small()
            .ghost()
            .h(px(32.))
            .rounded_full()
            .accessibility_label(title.clone())
            .tooltip(title)
            .when(usage.open, |b| b.bg(rgb(style::SELECTED)))
            .when_some(harness, |b, h| {
                b.child(self.harness_character("usage", h, 24., busy))
            })
            .when(harness.is_none() || !narrow, |b| {
                b.child(div().text_xs().text_color(rgb(MUTED)).child(badge))
            });
        let popup = Popover::new("harness-popover")
            .anchor(Anchor::TopRight)
            .bg(rgb(SURFACE))
            .rounded(px(14.))
            .border_color(rgb(BORDER))
            .trigger(trigger)
            .open(usage.open)
            .on_open_change(cx.listener(|s, open: &bool, w, cx| {
                s.usage.open = *open;
                if *open {
                    s.refresh_usage(w, cx);
                }
                cx.notify();
            }));
        if !usage.open {
            return popup;
        }
        let now = jiff::Timestamp::now().as_second() as f64;
        let mut body = div()
            .id("usage-details")
            .w(px(276.))
            .max_h((viewport.height - px(110.)).clamp(px(120.), px(560.)))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .p_2()
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Harness usage"),
            );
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
            let plan = activity.plan.take().filter(|p| !p.is_empty());
            let header = div()
                .flex()
                .items_center()
                .gap_2()
                .child(self.harness_character("details", &a.harness, 30., false))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(a.label.clone()),
                )
                .when(a.running > 0, |v| {
                    v.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{} active", a.running)),
                    )
                })
                .when_some(plan, |v, mut p| {
                    if let Some(initial) = p.get_mut(..1) {
                        initial.make_ascii_uppercase();
                    }
                    v.child(
                        div()
                            .text_xs()
                            .bg(rgb(BORDER))
                            .px_2()
                            .py_1()
                            .rounded_full()
                            .child(p),
                    )
                });
            body = body.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(i > 0, |v| v.pt_3().border_t_1().border_color(rgb(BORDER)))
                    .child(header)
                    .children(usage_rows(activity, now).into_iter().map(usage_row)),
            );
        }
        popup.child(body)
    }
}

fn usage_row(row: Row) -> Div {
    let tint = match row.tone {
        Tone::Normal => style::BLUE,
        Tone::Warn => style::ORANGE,
        Tone::Limited => style::RED,
    };
    let track = div().h(px(4.)).rounded_full().overflow_hidden();
    let track = match row.fraction {
        Some(f) => track.bg(rgb(BORDER)).child(
            div()
                .h_full()
                .w(relative(f as f32))
                .rounded_full()
                .bg(rgb(tint)),
        ),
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
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(if row.unavailable {
                    "Status".into()
                } else {
                    row.title
                })
                .child(
                    div()
                        .text_size(px(16.))
                        .when(row.tone != Tone::Normal, |v| v.text_color(rgb(tint)))
                        .child(row.value),
                ),
        )
        .child(track)
        .when_some(row.meta, |v, meta| {
            v.child(
                div()
                    .flex()
                    .justify_between()
                    .text_color(rgb(MUTED))
                    .children(meta),
            )
        })
        .when_some(row.sub, |v, text| {
            v.child(div().text_color(rgb(MUTED)).child(text))
        })
}

#[cfg(test)]
mod tests;

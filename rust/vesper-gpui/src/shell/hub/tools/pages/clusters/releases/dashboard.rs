use super::*;
use std::sync::{Arc, LazyLock};

fn illustration(r: Release) -> impl IntoElement {
    static IMAGES: LazyLock<[Arc<Image>; 2]> = LazyLock::new(|| {
        [
            include_bytes!("runner.svg").as_slice(),
            include_bytes!("control-plane.svg").as_slice(),
        ]
        .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Svg, bytes.to_vec())))
    });
    img(IMAGES[r as usize].clone()).size(px(60.)).flex_none()
}

fn metric(key: &'static str, value: String) -> Div {
    stack()
        .flex_1()
        .min_w(rems(5.3))
        .gap_1()
        .child(meta(key).text_color(rgb(hig::SOFT)))
        .child(
            div()
                .text_size(rems(0.9375))
                .font_weight(FontWeight::MEDIUM)
                .child(value),
        )
}

fn status_line(icon: Glyph, text: impl Into<SharedString>, color: u32) -> Div {
    row()
        .gap_1()
        .child(hig::icon(icon, color, 14.))
        .child(meta(text).text_color(rgb(color)))
}

fn outcome(stage: &str) -> Div {
    match stage {
        "succeeded" => status_line(Glyph::CircleCheck, "Succeeded", GREEN),
        "stale" => status_line(Glyph::Clock, "Expired", GOLD),
        "check_failed" => status_line(Glyph::CircleX, "Checks failed", RED),
        "policy_failed" => status_line(Glyph::CircleX, "Policy failed", RED),
        "upgrade_failed" => status_line(Glyph::CircleX, "Helm failed", RED),
        "verification_failed" | "reconnect_failed" => {
            status_line(Glyph::CircleAlert, "Unverified", GOLD)
        }
        s if deployment::active(s) => status_line(Glyph::Clock, "In progress", BLUE),
        _ => status_line(Glyph::CircleAlert, "Interrupted", GOLD),
    }
}
fn elapsed(op: &Value) -> String {
    let end = if deployment::active(field(op, "stage")) {
        now()
    } else {
        n(op, "updated_at")
    };
    let secs = (end - n(op, "started_at")).max(0);
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

impl Channel {
    // Journal timestamps describe Vesper actions only. Do not attribute a
    // deployment made outside Vesper to an older, similarly named revision.
    fn last_deployed(&self, installed: &Value) -> String {
        self.operations()
            .iter()
            .find(|op| {
                op["stage"] == "succeeded"
                    && op["version"] == installed["version"]
                    && n(op, "previous_revision") + 1 == n(installed, "revision")
            })
            .map_or_else(|| "—".into(), |op| age(n(op, "updated_at")))
    }
    fn previous(&self, op: &Value) -> Option<&str> {
        self.operations()
            .iter()
            .find(|old| {
                old["stage"] == "succeeded"
                    && n(old, "updated_at") <= n(op, "started_at")
                    && n(old, "previous_revision") + 1 == n(op, "previous_revision")
            })
            .map(|old| field(old, "version"))
    }
}

impl Workspace {
    pub(in crate::shell::hub::tools::pages::clusters) fn releases_view(
        &self,
        width: f32,
        cx: &Cx,
    ) -> Div {
        let history = self.section(Clusters) == HISTORY;
        let data = self.hub.data(KEY);
        let mut view = stack().gap_5().w_full().child(
            row()
                .justify_between()
                .flex_wrap()
                .child(self.cluster_title(cx))
                .child(
                    row()
                        .child(hig::icon(Glyph::Layers, MUTED, 15.))
                        .child(meta("Namespace"))
                        .child(
                            div()
                                .text_size(rems(0.8125))
                                .font_family("monospace")
                                .child("vesper"),
                        ),
                ),
        );
        if self.reviewed_target().is_none() {
            if self.hub.pending.contains_key(KEY) || self.hub.pending.contains_key("Clusters") {
                return view.child(meta("Loading releases…"));
            }
            let reason = if self.cluster_target().is_some_and(|t| t.matches(data))
                && !field(data, "reason").is_empty()
            {
                string(data, "reason")
            } else {
                "Could not load releases. Check the selected host, Kubernetes context and Helm access.".into()
            };
            return view.child(
                panel()
                    .gap_3()
                    .p_4()
                    .child(label("Releases unavailable"))
                    .child(meta(reason).whitespace_normal())
                    .child(
                        row()
                            .flex_wrap()
                            .child(link("reload", "Reload releases", cx, |s, w, cx| {
                                if s.cluster_target().is_some() {
                                    s.reload_cluster_releases(w, cx)
                                } else {
                                    s.refresh_hub(w, cx)
                                }
                            }))
                            .child(link("choose", "Choose host or cluster", cx, |s, _, cx| {
                                s.open_cluster_dialog(Dialog::Connection, cx)
                            })),
                    ),
            );
        }
        if !history {
            let cards = if width >= 840. {
                row().items_stretch()
            } else {
                stack()
            };
            view = view
                .child(
                    cards
                        .gap(px(18.))
                        .w_full()
                        .children(ALL.map(|r| self.release_card(r, cx))),
                )
                .child(
                    row()
                        .mt_3()
                        .justify_between()
                        .child(section_title("Recent deploys"))
                        .child(
                            link("view-all", "View all", cx, |s, w, cx| {
                                s.releases_mut().filter = None;
                                s.cluster_section(HISTORY, w, cx)
                            })
                            .text_color(rgb(BLUE))
                            .child(hig::icon(
                                Glyph::ArrowRight,
                                BLUE,
                                15.,
                            )),
                        ),
                );
        } else {
            let mut filters = row().flex_wrap();
            for (idx, filter) in [None, Some(Runner), Some(Control)].into_iter().enumerate() {
                filters = filters.child(
                    tab(
                        ("history-filter", idx),
                        filter.map_or("All releases", Release::title),
                        self.releases().filter == filter,
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.releases_mut().filter = filter;
                        cx.notify()
                    })),
                );
            }
            view = view.child(filters.child(div().flex_1()).child(link(
                "history-refresh",
                "Check history",
                cx,
                |s, w, cx| {
                    for r in ALL {
                        s.release_request(r, Action::History, w, cx)
                    }
                },
            )));
        }
        let mut ops = Vec::new();
        let mut loading = false;
        for r in ALL {
            if history && self.releases().filter.is_some_and(|f| f != r) {
                continue;
            }
            let ch = self.releases().channel(r);
            loading |= ch.pending;
            if let Some(reason) = &ch.error {
                view = view.child(
                    row()
                        .flex_wrap()
                        .child(
                            meta(format!("{} · {reason}", r.title()))
                                .text_color(rgb(GOLD))
                                .whitespace_normal(),
                        )
                        .child(link(
                            ("retry-history", r as usize),
                            "Retry history",
                            cx,
                            move |s, w, cx| s.release_request(r, Action::History, w, cx),
                        )),
                );
            }
            ops.extend(ch.operations().iter().map(|op| (r, op)));
        }
        ops.sort_by_key(|(_, op)| std::cmp::Reverse(n(op, "started_at")));
        if history && self.releases().oldest_first {
            ops.reverse()
        }
        if ops.is_empty() {
            let message = if loading {
                "Checking deployment history…"
            } else if ALL
                .iter()
                .any(|r| self.releases().filter.is_none_or(|f| f == *r) && self.can_change(*r))
            {
                "No deployments recorded on this host for this selection."
            } else {
                "Preview only. Deployment history requires a signed-in session and an enabled host."
            };
            return view.child(meta(message).whitespace_normal());
        }
        let compact = width < 680.;
        let show_time = width >= 540.;
        let mut table = panel().overflow_hidden().child(
            row()
                .w_full()
                .min_h(rems(2.5))
                .px_4()
                .bg(rgb(hig::CHROME))
                .child(meta("Release").flex_1())
                .child(meta("Chart version").flex_1())
                .child(meta("Status").flex_1())
                .when(!compact, |row| row.child(meta("Duration").flex_1()))
                .when(show_time, |header| {
                    header.child(
                        row().flex_1().child(
                            link("sort-history", "Started", cx, move |s, w, cx| {
                                s.releases_mut().oldest_first =
                                    !(history && s.releases().oldest_first);
                                if !history {
                                    s.cluster_section(HISTORY, w, cx)
                                }
                            })
                            .child(hig::icon(
                                if history && self.releases().oldest_first {
                                    Glyph::ArrowUp
                                } else {
                                    Glyph::ArrowDown
                                },
                                MUTED,
                                13.,
                            ))
                            .justify_start()
                            .px_0()
                            .text_color(rgb(MUTED)),
                        ),
                    )
                })
                .child(div().w(px(14.))),
        );
        for (index, (r, op)) in ops
            .into_iter()
            .take(if history { usize::MAX } else { 5 })
            .enumerate()
        {
            let id = string(op, "plan_id");
            let version = string(op, "version");
            let previous = self.releases().channel(r).previous(op);
            let time = age(n(op, "started_at"));
            let text = format!(
                "{} {} · {} · {}",
                r.title(),
                version,
                field(op, "stage"),
                time
            );
            let content = row()
                .w_full()
                .child(
                    row()
                        .flex_1()
                        .when(width > 540., |d| d.child(r.mark()))
                        .child(
                            stack()
                                .child(div().whitespace_normal().child(r.title()))
                                .when(!show_time, |d| d.child(meta(time.clone()))),
                        ),
                )
                .child(
                    row()
                        .flex_1()
                        .font_family("monospace")
                        .text_size(rems(0.8125))
                        .when_some(previous.filter(|_| width > 790.), |d, old| {
                            d.child(meta(old.to_owned())).child(hig::icon(
                                Glyph::ArrowRight,
                                MUTED,
                                13.,
                            ))
                        })
                        .child(div().min_w_0().truncate().child(version)),
                )
                .child(outcome(field(op, "stage")).flex_1())
                .when(!compact, |d| d.child(meta(elapsed(op)).flex_1()))
                .when(show_time, |d| d.child(meta(time).flex_1()))
                .child(hig::icon(Glyph::ChevronRight, MUTED, 14.));
            table = table.child(
                Button::new(("release-receipt", index))
                    .ghost()
                    .w_full()
                    .h_auto()
                    .rounded_none()
                    .py_2()
                    .min_h(rems(3.25))
                    .px_4()
                    .border_t_1()
                    .border_color(rgb(hig::LINE))
                    .accessibility_label(text.clone())
                    .tooltip(text)
                    .child(content)
                    .debug_selector(move || format!("release-receipt-{index}"))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.open_cluster_dialog(Dialog::Progress(r, id.clone()), cx)
                    })),
            );
        }
        view.child(table)
    }

    fn release_card(&self, r: Release, cx: &Cx) -> Div {
        let data = self.hub.data(KEY);
        let ch = self.releases().channel(r);
        let installed = r.installed(data).unwrap_or(&Value::Null);
        let version = field(installed, "version");
        let status = match field(installed, "status") {
            "deployed" => hig::badge("Deployed", GREEN, Glyph::CircleCheck),
            "" => hig::badge("Not installed", MUTED, Glyph::CircleDashed),
            other => hig::badge(other.to_owned(), GOLD, Glyph::CircleAlert),
        };
        let access = self.can_change(r);
        let line = if let Some(id) = ch.tracking.clone() {
            row()
                .flex_wrap()
                .justify_between()
                .child(status_line(Glyph::Clock, "Deployment pending", BLUE))
                .child(
                    link(
                        ("progress", r as usize),
                        "View progress",
                        cx,
                        move |s, _, cx| s.open_cluster_dialog(Dialog::Progress(r, id.clone()), cx),
                    )
                    .primary(),
                )
        } else if self.releases().busy() && access {
            row()
                .flex_wrap()
                .justify_between()
                .child(status_line(Glyph::Clock, "Host busy", MUTED))
                .child(link(
                    ("active-release", r as usize),
                    "View history",
                    cx,
                    |s, w, cx| {
                        s.releases_mut().filter = None;
                        s.cluster_section(HISTORY, w, cx)
                    },
                ))
        } else {
            let current = version_parts(version);
            let latest = ch.latest.as_deref();
            let checking = ch.pending && !access;
            let hint = if checking {
                meta("Checking host…")
            } else if data[r.capability()] != true || ch.error.is_some() {
                status_line(Glyph::Lock, "Preview only", MUTED)
            } else if ch.check_token.is_some() {
                meta("Checking for updates…")
            } else if let Some(v) = latest {
                match version_parts(v).zip(current) {
                    Some((new, old)) if new > old => {
                        status_line(Glyph::CircleArrowUp, format!("{v} available"), BLUE)
                    }
                    Some((new, old)) if new == old => {
                        status_line(Glyph::Check, "Up to date", MUTED)
                    }
                    _ => meta(format!("Latest stable · {v}")),
                }
            } else if version.is_empty() {
                meta(if r == Runner {
                    "First install"
                } else {
                    "No active release"
                })
            } else {
                meta("Latest version unknown")
            };
            let action = match (r, access) {
                (Runner, true) if version.is_empty() => "Install runner…",
                (Runner, true) => "Deploy runner…",
                (Control, true)
                    if current.is_some()
                        && latest
                            .and_then(version_parts)
                            .is_none_or(|v| Some(v) > current) =>
                {
                    "Upgrade control plane…"
                }
                (Control, true) => "Check readiness…",
                (Runner, false) => "Preview runner…",
                (Control, false) => "Preview control plane…",
            };
            row().flex_wrap().justify_between().child(hint).child(
                link(
                    ("start-release", r as usize),
                    action,
                    cx,
                    move |s, _, cx| s.open_cluster_dialog(Dialog::Version(r), cx),
                )
                .disabled(checking)
                .when(access && r == Runner, |b| {
                    b.primary().icon(Glyph::ArrowUpFromLine)
                })
                .when(!access || r == Control, |b| {
                    b.bg(rgb(hig::RAISED)).border_1().border_color(rgb(BORDER))
                })
                .min_h(rems(2.25))
                .px_3()
                .rounded(px(7.))
                .font_weight(FontWeight::SEMIBOLD)
                .debug_selector(move || format!("release-start-{}", r.name())),
            )
        };
        panel()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(
                stack()
                    .flex_grow(1.)
                    .gap_5()
                    .p_5()
                    .child(
                        row()
                            .flex_wrap()
                            .gap_3()
                            .child(illustration(r))
                            .child(
                                stack()
                                    .gap_1()
                                    .child(label(r.title()).text_size(rems(1.1)))
                                    .child(meta(r.name()).font_family("monospace")),
                            )
                            .child(div().flex_1())
                            .child(
                                if ch.tracking.is_some() {
                                    hig::badge("In progress", BLUE, Glyph::Clock)
                                } else {
                                    status
                                }
                                .rounded_full(),
                            ),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap_3()
                            .child(metric("Chart version", or_dash(version).to_owned()))
                            .child(metric(
                                "Revision",
                                installed["revision"]
                                    .as_i64()
                                    .map_or("—".into(), |n| n.to_string()),
                            ))
                            .child(metric("Last deployed", ch.last_deployed(installed))),
                    ),
            )
            .child(
                line.px_5()
                    .py_4()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(hig::CHROME)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_require_a_successful_matching_revision() {
        let mut ch = Channel::default();
        let installed = json!({"version":"0.7.4","revision":8});
        for (stage, revision, version) in [
            ("check_failed", 7, "0.7.4"),
            ("succeeded", 6, "0.7.4"),
            ("succeeded", 7, "0.7.3"),
            ("succeeded", 7, "0.7.4"),
        ] {
            ch.data = json!({"report":{"operations":[{
                "stage":stage,"previous_revision":revision,"version":version,"updated_at":now()
            }]}});
            assert_eq!(
                ch.last_deployed(&installed) == "just now",
                stage == "succeeded" && revision == 7 && version == "0.7.4"
            );
        }
    }
}

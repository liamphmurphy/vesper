use super::*;

fn schedule(start: &str, end: &str) -> (String, String) {
    let minutes = |time: &str| -> Option<u32> {
        if !sh_set_is_valid_clock_time(time.to_owned()) {
            return None;
        }
        let (h, m) = time.split_once(':')?;
        Some(h.parse::<u32>().ok()? * 60 + m.parse::<u32>().ok()?)
    };
    let (Some(a), Some(b)) = (minutes(start), minutes(end)) else {
        return ("Choose start and end times.".into(), String::new());
    };
    if a == b {
        return (
            "Choose different times to pause notifications.".into(),
            "No quiet hours".into(),
        );
    }
    let duration = (1440 + b - a) % 1440;
    let hours = duration / 60;
    let mins = duration % 60;
    let length = match (hours, mins) {
        (0, m) => format!("{m} min"),
        (1, 0) => "1 hour".into(),
        (h, 0) => format!("{h} hours"),
        (h, m) => format!("{h} h {m} min"),
    };
    let clock = |mins: u32| {
        let h = mins / 60;
        format!(
            "{}:{:02} {}",
            (h + 11) % 12 + 1,
            mins % 60,
            if h >= 12 { "PM" } else { "AM" }
        )
    };
    let start = clock(a);
    let end = clock(b);
    if b < a {
        (
            format!("{start} until {end} the next day   ·   Local time"),
            format!("{length}   ·   Every night"),
        )
    } else {
        (
            format!("{start} until {end}   ·   Local time"),
            format!("{length}   ·   Every day"),
        )
    }
}

impl Workspace {
    pub(super) fn notifications_pane(&self, cx: &Cx) -> Div {
        let d = pref_body().child(self.pref_tabs(&["Delivery", "Notify when", "Badges"], cx));
        match self.pref_tab() {
            1 => {
                let labels = sh_set_notif_kind_labels();
                let kinds = notification_preference_kinds().map(|key| {
                    let name = match key {
                        "run_failed" => "A run stops with a failure".into(),
                        "run_completed" => "A run finishes without opening a pull request".into(),
                        "plan_failed" => "A plan fails".into(),
                        "plan_finished" => "A plan finishes".into(),
                        "wiki" => "A wiki suggestion waits for review".into(),
                        _ => labels
                            .get(key)
                            .cloned()
                            .unwrap_or_else(|| key.replace('_', " ")),
                    };
                    self.mac_flag(format!("notifications.kinds.{key}"), &name, None, "", cx)
                });
                d.child(section(
                    "Notify when",
                    group(
                        std::iter::once(self.mac_flag(
                            "notifications.runFinished",
                            "A workflow or scheduled run finishes",
                            None,
                            "",
                            cx,
                        ))
                        .chain(kinds),
                    ),
                ))
            }
            2 => d.child(section(
                "Badges",
                group([
                    option(
                        None,
                        "Needs You badge",
                        "Display the unread count in the window toolbar.",
                    )
                    .child(
                        pref_switch(
                            "needs-you",
                            "Needs You badge",
                            !self.hub.appearance.hide_badge,
                        )
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.hub.appearance.hide_badge ^= true;
                            s.update_badge();
                            cx.notify()
                        })),
                    ),
                    pref_row().child(link("mission", "Open Mission Control", cx, |s, w, cx| {
                        s.show_route(Route::Mission, w, cx)
                    })),
                ]),
            )),
            _ => {
                let quiet = &self.desktop.preferences["notifications"]["quietHours"];
                let (summary, duration) = schedule(field(quiet, "start"), field(quiet, "end"));
                d.child(section(
                    "Desktop notifications",
                    self.flags(
                        &[
                            ("notifications.enabled", "Show desktop notifications"),
                            ("notifications.actions", "Show action buttons"),
                            ("notifications.groupByWork", "Group notifications by work"),
                            ("notifications.sound", "Play a sound"),
                        ],
                        cx,
                    ),
                ))
                .child(section(
                    "Quiet hours",
                    group([
                        self.mac_flag(
                            "notifications.quietHours.enabled",
                            "Pause sounds and popups",
                            Some(Glyph::Moon),
                            &summary,
                            cx,
                        ),
                        pref_row()
                            .gap_5()
                            .py_5()
                            .child(row().child(label("Starts")).child(self.field_button(
                                "notifications.quietHours.start",
                                "Starts",
                                "  ◷",
                                cx,
                            )))
                            .child(row().child(label("Ends")).child(self.field_button(
                                "notifications.quietHours.end",
                                "Ends",
                                "  ◷",
                                cx,
                            )))
                            .child(meta(duration)),
                    ]),
                ))
            }
        }
    }
    pub(super) fn general_pane(&self, cx: &Cx) -> Div {
        let d = pref_body().child(self.pref_tabs(
            &[
                "Windows & tabs",
                "Server profiles",
                "Menu bar & Dock",
                "Login",
                "Chat",
            ],
            cx,
        ));
        let tray = &self.desktop.preferences["tray"];
        match self.pref_tab() {
            1 => d.child(self.server_profiles_section(cx)),
            2 => d
                .child(section(
                    "Menu bar",
                    group([
                        self.mac_flag("tray.enabled", "Show Vesper in the menu bar", None, "", cx),
                        self.mac_flag(
                            "tray.showCount",
                            "Show attention dot when something needs you",
                            None,
                            "Requires the menu bar icon.",
                            cx,
                        ),
                    ]),
                ))
                .child(section(
                    "Dock",
                    self.flags(
                        &[
                            ("dock.menu", "Dock menu"),
                            ("dock.progress", "Show download progress on the Dock icon"),
                        ],
                        cx,
                    ),
                )),
            3 => d.child(section(
                "Login",
                group([
                    self.mac_flag("login.openAtLogin", "Open Vesper at login", None, "", cx),
                    self.mac_flag(
                        "login.startHidden",
                        "Start hidden",
                        None,
                        "Requires Open Vesper at login.",
                        cx,
                    ),
                ]),
            )),
            4 => d.child(section(
                "Chat",
                group([
                    self.mac_flag(
                        "chat.suggest",
                        "Suggest follow-up prompts after replies",
                        None,
                        "",
                        cx,
                    ),
                    option(
                        None,
                        "Clicking a suggested prompt",
                        "Option-click a suggestion to do the opposite.",
                    )
                    .child(self.segments(
                        "chat.action",
                        &[
                            ("send", "Send immediately"),
                            ("prefill", "Stage in composer"),
                        ],
                        cx,
                    )),
                ]),
            )),
            _ => {
                let mut widths = row().items_stretch().flex_wrap().gap_4();
                for (compact, key, title) in [
                    (false, "separate", "Standard"),
                    (true, "compact", "Compact"),
                ] {
                    let active = self.compact == compact;
                    let preview = row()
                        .bg(rgb(hig::SUNKEN))
                        .p_3()
                        .rounded_lg()
                        .overflow_hidden()
                        .child(
                            row()
                                .w(px(if compact { 180. } else { 284. }))
                                .min_w_0()
                                .rounded_md()
                                .p_2()
                                .bg(rgb(hig::SELECTED))
                                .border_b_2()
                                .border_color(rgb(BLUE))
                                .child(hig::icon(Glyph::MessageSquare, BLUE, 16.))
                                .child(
                                    meta("Release readiness and rollback")
                                        .text_color(rgb(TEXT))
                                        .flex_1()
                                        .min_w_0()
                                        .truncate(),
                                )
                                .child(hig::icon(Glyph::X, MUTED, 13.)),
                        )
                        .child(hig::icon(Glyph::Plus, MUTED, 16.));
                    widths = widths.child(
                        pref_group()
                            .id(key)
                            .cursor_pointer()
                            .flex_1()
                            .min_w(rems(14.))
                            .max_w_full()
                            .gap_4()
                            .p_4()
                            .when(active, |g| g.border_2().border_color(rgb(BLUE)))
                            .child(
                                row()
                                    .child(hig::icon(
                                        if active {
                                            Glyph::CircleCheck
                                        } else {
                                            Glyph::Circle
                                        },
                                        if active { BLUE } else { MUTED },
                                        16.,
                                    ))
                                    .child(label(title)),
                            )
                            .child(preview)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.preferences_request(json!({"patch":{"tabs":{"layout":key}}}), cx)
                            })),
                    );
                }
                let mut actions = vec![
                    ("dock".into(), "Stay in Dock".into()),
                    ("quit".into(), "Quit".into()),
                ];
                if tray["enabled"] == true {
                    actions.insert(1, ("menuBar".into(), "Menu bar only".into()));
                }
                let selected = if tray["enabled"] != true && tray["onLastWindowClose"] == "menuBar"
                {
                    "dock"
                } else {
                    field(tray, "onLastWindowClose")
                };
                d.child(section("Tab width", widths)).child(section(
                    "Window layout",
                    group([
                        option(
                            Some(Glyph::PanelLeft),
                            "Show sidebar",
                            "Keep destinations beside the current page.",
                        )
                        .child(
                            pref_switch("sidebar", "Show sidebar", self.sidebar_open).on_click(
                                cx.listener(|s, _, _, cx| {
                                    s.sidebar_open ^= true;
                                    cx.notify()
                                }),
                            ),
                        ),
                        option(
                            Some(Glyph::PanelRight),
                            "Show inspector",
                            "Keep conversation details open in Chat.",
                        )
                        .child(
                            pref_switch("inspector", "Show inspector", self.inspector).on_click(
                                cx.listener(|s, _, _, cx| {
                                    s.inspector ^= true;
                                    cx.notify()
                                }),
                            ),
                        ),
                        option(
                            Some(Glyph::AppWindow),
                            "When the last window closes",
                            "Menu bar only requires the menu bar icon to be enabled.",
                        )
                        .child(models::picker(
                            "close-window".into(),
                            "When the last window closes".into(),
                            selected,
                            actions,
                            false,
                            cx,
                            |s, key, _, cx| {
                                s.preferences_request(
                                    json!({"patch":{"tray":{"onLastWindowClose":key}}}),
                                    cx,
                                )
                            },
                        )),
                    ]),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quiet_hours_distinguish_overnight_and_inactive() {
        assert_eq!(schedule("22:00", "07:00").1, "9 hours   ·   Every night");
        assert_eq!(schedule("07:45", "08:00").1, "15 min   ·   Every day");
        assert_eq!(schedule("22:00", "22:00").1, "No quiet hours");
    }
}
